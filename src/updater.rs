//! Zero-dependency native HTTPS self-updater (WinHTTP + pure-Rust SHA-256 verification).

use crate::win32::*;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Arc, Mutex};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_UPDATE_URL: &str =
    "https://github.com/fahadsy0d/fastmeter/releases/latest/download/version.json";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateManifest {
    pub version: String,
    pub url: String,
    pub sha256: String,
    pub notes: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateStatus {
    Idle,
    Unconfigured,
    Checking,
    UpToDate,
    Available(UpdateManifest),
    Downloading(String),
    Installing(String),
    Error(String),
}

pub struct UpdateController {
    status: Arc<Mutex<UpdateStatus>>,
}

impl UpdateController {
    pub fn new() -> Self {
        Self {
            status: Arc::new(Mutex::new(UpdateStatus::Idle)),
        }
    }

    pub fn snapshot(&self) -> UpdateStatus {
        self.status
            .lock()
            .map(|g| g.clone())
            .unwrap_or(UpdateStatus::Idle)
    }

    pub fn check_async(&self, app_dir: PathBuf, notify_hwnd: HWND) {
        {
            let Ok(mut g) = self.status.lock() else {
                return;
            };
            if matches!(*g, UpdateStatus::Checking | UpdateStatus::Downloading(_)) {
                return;
            }
            *g = UpdateStatus::Checking;
        }
        let st = Arc::clone(&self.status);
        std::thread::spawn(move || {
            let result = match load_update_url(&app_dir) {
                None => UpdateStatus::Unconfigured,
                Some(feed_url) => match check_manifest_sync(&feed_url) {
                    Ok(Some(m)) => UpdateStatus::Available(m),
                    Ok(None) => UpdateStatus::UpToDate,
                    Err(e) => UpdateStatus::Error(e),
                },
            };
            if let Ok(mut g) = st.lock() {
                *g = result;
            }
            if notify_hwnd != 0 {
                unsafe { PostMessageW(notify_hwnd, WM_UPDATE_NOTIFY, 0, 0) };
            }
        });
    }

    pub fn download_and_install_async(&self, manifest: UpdateManifest, notify_hwnd: HWND) {
        {
            let Ok(mut g) = self.status.lock() else {
                return;
            };
            if matches!(*g, UpdateStatus::Downloading(_) | UpdateStatus::Installing(_)) {
                return;
            }
            *g = UpdateStatus::Downloading(manifest.version.clone());
        }
        let st = Arc::clone(&self.status);
        std::thread::spawn(move || {
            let outcome = download_and_launch_installer(&manifest);
            match outcome {
                Ok(msg) => {
                    if let Ok(mut g) = st.lock() {
                        *g = UpdateStatus::Installing(msg);
                    }
                    if notify_hwnd != 0 {
                        // wparam=1 requests app shutdown so Inno Setup can replace exe cleanly.
                        unsafe { PostMessageW(notify_hwnd, WM_UPDATE_NOTIFY, 1, 0) };
                    }
                }
                Err(e) => {
                    if let Ok(mut g) = st.lock() {
                        *g = UpdateStatus::Error(e);
                    }
                    if notify_hwnd != 0 {
                        unsafe { PostMessageW(notify_hwnd, WM_UPDATE_NOTIFY, 0, 0) };
                    }
                }
            }
        });
    }
}

pub fn load_update_url(app_dir: &Path) -> Option<String> {
    let ini_path = app_dir.join("update.ini");
    if let Ok(txt) = std::fs::read_to_string(&ini_path) {
        for line in txt.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') || t.starts_with(';') {
                continue;
            }
            if let Some((k, v)) = t.split_once('=') {
                if k.trim().eq_ignore_ascii_case("UpdateUrl") {
                    let u = v.trim();
                    if u.starts_with("https://") || u.starts_with("http://") {
                        return Some(u.to_string());
                    }
                }
            }
        }
    }
    if let Some(baked) = option_env!("FASTMETER_UPDATE_URL") {
        let u = baked.trim();
        if u.starts_with("https://") || u.starts_with("http://") {
            return Some(u.to_string());
        }
    }
    Some(DEFAULT_UPDATE_URL.to_string())
}

pub fn check_manifest_sync(feed_url: &str) -> Result<Option<UpdateManifest>, String> {
    let raw = http_get_bytes(feed_url, 64 * 1024)?;
    let text = String::from_utf8(raw).map_err(|_| String::from("Invalid UTF-8 in version.json"))?;
    let manifest =
        parse_version_manifest(&text).ok_or_else(|| String::from("Invalid version.json format"))?;
    if is_newer_version(APP_VERSION, &manifest.version) {
        Ok(Some(manifest))
    } else {
        Ok(None)
    }
}

fn download_and_launch_installer(manifest: &UpdateManifest) -> Result<String, String> {
    if !(manifest.url.starts_with("https://") || manifest.url.starts_with("http://")) {
        return Err(String::from("Invalid update URL scheme"));
    }
    let bytes = http_get_bytes(&manifest.url, 48 * 1024 * 1024)?;
    if bytes.len() < 128 * 1024 || &bytes[0..2] != b"MZ" {
        return Err(String::from("Downloaded file is not a valid Windows installer"));
    }
    if !manifest.sha256.is_empty() {
        let actual = sha256_hex(&bytes);
        if !actual.eq_ignore_ascii_case(manifest.sha256.trim()) {
            return Err(String::from("Checksum mismatch — download aborted"));
        }
    }

    let clean_ver: String = manifest
        .version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-' || *c == '_')
        .collect();
    let setup_path = std::env::temp_dir().join(format!("FastMeter-Setup-{clean_ver}.exe"));
    std::fs::write(&setup_path, &bytes).map_err(|e| format!("Failed to save installer: {e}"))?;

    let op = to_wide("open");
    let file = to_wide(&setup_path.to_string_lossy());
    let params = to_wide("/SP- /SILENT /CLOSEAPPLICATIONS /RESTARTAPPLICATIONS");
    let dir = to_wide(&std::env::temp_dir().to_string_lossy());
    let inst = unsafe {
        ShellExecuteW(
            0,
            op.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            dir.as_ptr(),
            SW_SHOW,
        )
    };
    if inst <= 32 {
        return Err(String::from("Could not start the downloaded installer"));
    }
    Ok(format!("Installing v{}...", manifest.version))
}

#[inline]
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    let parse = |s: &str| -> (u32, u32, u32) {
        let trimmed = s.trim().trim_start_matches(['v', 'V']);
        let mut parts = trimmed.split('.');
        let a = parts.next().and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
        let b = parts.next().and_then(|p| p.parse::<u32>().ok()).unwrap_or(0);
        let c = parts
            .next()
            .and_then(|p| p.split(['-', '+']).next()?.parse::<u32>().ok())
            .unwrap_or(0);
        (a, b, c)
    };
    parse(candidate) > parse(current)
}

/// Parse flat `version.json` string fields without external JSON dependencies.
pub fn parse_version_manifest(json: &str) -> Option<UpdateManifest> {
    let version = extract_json_str(json, "version")?;
    let url = extract_json_str(json, "url")?;
    if version.is_empty() || url.is_empty() {
        return None;
    }
    Some(UpdateManifest {
        version,
        url,
        sha256: extract_json_str(json, "sha256").unwrap_or_default(),
        notes: extract_json_str(json, "notes").unwrap_or_default(),
    })
}

fn extract_json_str(json: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut pos = 0usize;
    while let Some(found) = json[pos..].find(&needle) {
        let after_key = pos + found + needle.len();
        let rest = json[after_key..].trim_start();
        if let Some(after_colon) = rest.strip_prefix(':') {
            let val_part = after_colon.trim_start();
            if let Some(inner) = val_part.strip_prefix('"') {
                let mut out = String::new();
                let mut chars = inner.chars();
                while let Some(c) = chars.next() {
                    if c == '"' {
                        return Some(out);
                    }
                    if c == '\\' {
                        match chars.next()? {
                            '"' => out.push('"'),
                            '\\' => out.push('\\'),
                            '/' => out.push('/'),
                            'n' => out.push('\n'),
                            'r' => {}
                            't' => out.push('\t'),
                            other => out.push(other),
                        }
                    } else {
                        out.push(c);
                    }
                }
            }
        }
        pos = after_key;
    }
    None
}

struct WinHttpGuard(isize);
impl Drop for WinHttpGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

fn http_get_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let wide_url = to_wide(url);
    let mut scheme_buf = [0u16; 32];
    let mut host_buf = [0u16; 256];
    let mut path_buf = [0u16; 2048];
    let mut extra_buf = [0u16; 1024];

    let mut uc = URL_COMPONENTSW {
        dwStructSize: std::mem::size_of::<URL_COMPONENTSW>() as DWORD,
        lpszScheme: scheme_buf.as_mut_ptr(),
        dwSchemeLength: scheme_buf.len() as DWORD,
        nScheme: 0,
        lpszHostName: host_buf.as_mut_ptr(),
        dwHostNameLength: host_buf.len() as DWORD,
        nPort: 0,
        lpszUserName: ptr::null_mut(),
        dwUserNameLength: 0,
        lpszPassword: ptr::null_mut(),
        dwPasswordLength: 0,
        lpszUrlPath: path_buf.as_mut_ptr(),
        dwUrlPathLength: path_buf.len() as DWORD,
        lpszExtraInfo: extra_buf.as_mut_ptr(),
        dwExtraInfoLength: extra_buf.len() as DWORD,
    };

    unsafe {
        if WinHttpCrackUrl(wide_url.as_ptr(), (wide_url.len() - 1) as DWORD, 0, &mut uc) == 0 {
            return Err(String::from("Invalid URL"));
        }
        let host_slice = std::slice::from_raw_parts(host_buf.as_ptr(), uc.dwHostNameLength as usize);
        let path_slice = std::slice::from_raw_parts(path_buf.as_ptr(), uc.dwUrlPathLength as usize);
        let extra_slice = std::slice::from_raw_parts(extra_buf.as_ptr(), uc.dwExtraInfoLength as usize);

        let mut host_w = host_slice.to_vec();
        host_w.push(0);
        let mut object_w = if path_slice.is_empty() {
            vec![b'/' as u16]
        } else {
            path_slice.to_vec()
        };
        object_w.extend_from_slice(extra_slice);
        object_w.push(0);

        let ua = to_wide(&format!("FastMeter/{APP_VERSION}"));
        let h_session = WinHttpOpen(
            ua.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        );
        if h_session == 0 {
            return Err(String::from("WinHttpOpen failed"));
        }
        let _g_sess = WinHttpGuard(h_session);
        WinHttpSetTimeouts(h_session, 5000, 8000, 10000, 20000);

        let h_conn = WinHttpConnect(h_session, host_w.as_ptr(), uc.nPort, 0);
        if h_conn == 0 {
            return Err(String::from("Connection failed"));
        }
        let _g_conn = WinHttpGuard(h_conn);

        let verb = to_wide("GET");
        let flags = if uc.nScheme == INTERNET_SCHEME_HTTPS {
            WINHTTP_FLAG_SECURE
        } else {
            0
        };
        let h_req = WinHttpOpenRequest(
            h_conn,
            verb.as_ptr(),
            object_w.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            flags,
        );
        if h_req == 0 {
            return Err(String::from("Failed to open HTTP request"));
        }
        let _g_req = WinHttpGuard(h_req);

        if WinHttpSendRequest(h_req, ptr::null(), 0, ptr::null_mut(), 0, 0, 0) == 0 {
            return Err(String::from("Network request failed"));
        }
        if WinHttpReceiveResponse(h_req, ptr::null_mut()) == 0 {
            return Err(String::from("No response from server"));
        }

        let mut status_code = 0u32;
        let mut status_len = std::mem::size_of::<u32>() as DWORD;
        if WinHttpQueryHeaders(
            h_req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            (&mut status_code as *mut u32).cast::<c_void>(),
            &mut status_len,
            ptr::null_mut(),
        ) == 0
        {
            return Err(String::from("Failed to read HTTP status"));
        }
        if status_code != 200 {
            return Err(format!("Server returned HTTP {status_code}"));
        }

        let mut out = Vec::new();
        loop {
            let mut avail = 0u32;
            if WinHttpQueryDataAvailable(h_req, &mut avail) == 0 {
                return Err(String::from("Download interrupted"));
            }
            if avail == 0 {
                break;
            }
            let chunk_cap = (avail as usize).min(64 * 1024);
            if out.len() + chunk_cap > max_bytes {
                return Err(String::from("Download exceeds safety limit"));
            }
            let mut buf = vec![0u8; chunk_cap];
            let mut read = 0u32;
            if WinHttpReadData(h_req, buf.as_mut_ptr().cast::<c_void>(), chunk_cap as DWORD, &mut read) == 0 {
                return Err(String::from("Failed reading response data"));
            }
            if read == 0 {
                break;
            }
            out.extend_from_slice(&buf[..read as usize]);
        }
        Ok(out)
    }
}

/// Pure-Rust SHA-256 returning lowercase 64-char hex digest.
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];

    let bit_len = (data.len() as u64) * 8;
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for block in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{word:08x}");
    }
    hex
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_semver_comparison() {
        assert!(is_newer_version("0.1.0", "0.1.1"));
        assert!(is_newer_version("0.1.0", "v0.2.0"));
        assert!(is_newer_version("0.1.9", "0.2.0"));
        assert!(is_newer_version("0.9.9", "1.0.0"));
        assert!(!is_newer_version("0.1.0", "0.1.0"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
    }

    #[test]
    fn test_parse_version_manifest() {
        let json = r#"{
  "version": "0.1.1",
  "url": "https://github.com/fahad/fastmeter/releases/download/v0.1.1/FastMeter-Setup-0.1.1.exe",
  "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
  "notes": "Fix friend screen clamping"
}"#;
        let m = parse_version_manifest(json).expect("manifest");
        assert_eq!(m.version, "0.1.1");
        assert!(m.url.ends_with("FastMeter-Setup-0.1.1.exe"));
        assert_eq!(m.notes, "Fix friend screen clamping");
    }

    #[test]
    fn test_sha256_nist_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
