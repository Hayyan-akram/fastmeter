//! Zero-dependency native HTTPS self-updater (WinHTTP + streaming SHA-256 verification).

use crate::win32::*;
use std::cmp::Ordering;
use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_UPDATE_URL: &str =
    "https://github.com/fahadsy0d/fastmeter/releases/latest/download/version.json";

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_MANIFEST_BYTES: usize = 64 * 1024;
const MAX_INSTALLER_BYTES: usize = 64 * 1024 * 1024;
const MIN_INSTALLER_BYTES: usize = 128 * 1024;

static DOWNLOAD_SEQ: AtomicU64 = AtomicU64::new(0);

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
    in_flight: Arc<AtomicBool>,
}

struct BusyReset(Arc<AtomicBool>);
impl Drop for BusyReset {
    fn drop(&mut self) {
        self.0.store(false, AtomicOrdering::Release);
    }
}

impl UpdateController {
    pub fn new() -> Self {
        Self {
            status: Arc::new(Mutex::new(UpdateStatus::Idle)),
            in_flight: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn snapshot(&self) -> UpdateStatus {
        self.status
            .lock()
            .map(|g| g.clone())
            .unwrap_or(UpdateStatus::Idle)
    }

    pub fn check_async(&self, app_dir: PathBuf, notify_hwnd: HWND) {
        if self
            .in_flight
            .compare_exchange(false, true, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
            .is_err()
        {
            return;
        }
        if let Ok(mut g) = self.status.lock() {
            *g = UpdateStatus::Checking;
        }
        let st = Arc::clone(&self.status);
        let flag = Arc::clone(&self.in_flight);
        std::thread::spawn(move || {
            let _guard = BusyReset(flag);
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
        if self
            .in_flight
            .compare_exchange(false, true, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
            .is_err()
        {
            return;
        }
        if let Ok(mut g) = self.status.lock() {
            *g = UpdateStatus::Downloading(manifest.version.clone());
        }
        let st = Arc::clone(&self.status);
        let flag = Arc::clone(&self.in_flight);
        std::thread::spawn(move || {
            let _guard = BusyReset(flag);
            let outcome = download_and_launch_installer(&manifest);
            match outcome {
                Ok(msg) => {
                    if let Ok(mut g) = st.lock() {
                        *g = UpdateStatus::Installing(msg);
                    }
                    if notify_hwnd != 0 {
                        // wparam=1 requests app shutdown so helper waits on exit & upgrades cleanly.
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
    if let Ok(txt) = fs::read_to_string(&ini_path) {
        let stripped = txt.strip_prefix('\u{feff}').unwrap_or(&txt);
        for line in stripped.lines() {
            let t = line.trim();
            if t.is_empty() || t.starts_with('#') || t.starts_with(';') {
                continue;
            }
            if let Some((k, v)) = t.split_once('=') {
                if k.trim().eq_ignore_ascii_case("UpdateUrl") {
                    let u = v.trim();
                    if is_valid_https_url(u) {
                        return Some(u.to_string());
                    }
                }
            }
        }
    }
    if let Some(baked) = option_env!("FASTMETER_UPDATE_URL") {
        let u = baked.trim();
        if is_valid_https_url(u) {
            return Some(u.to_string());
        }
    }
    Some(DEFAULT_UPDATE_URL.to_string())
}

#[inline]
pub fn is_valid_https_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    !host.is_empty() && !host.contains(char::is_whitespace)
}

#[inline]
pub fn is_valid_sha256_hex(hex: &str) -> bool {
    let t = hex.trim();
    t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn check_manifest_sync(feed_url: &str) -> Result<Option<UpdateManifest>, String> {
    if !is_valid_https_url(feed_url) {
        return Err(String::from("Update feed URL must use https://"));
    }
    let raw = http_get_bytes(feed_url, MAX_MANIFEST_BYTES)?;
    let text = String::from_utf8(raw).map_err(|_| String::from("Invalid UTF-8 in version.json"))?;
    let manifest =
        parse_version_manifest(&text).ok_or_else(|| String::from("Invalid version.json format"))?;
    if !is_valid_https_url(&manifest.url) {
        return Err(String::from("Update package URL must use https://"));
    }
    if !is_valid_sha256_hex(&manifest.sha256) {
        return Err(String::from("Update manifest missing valid SHA-256 digest"));
    }
    if is_newer_version(APP_VERSION, &manifest.version) {
        Ok(Some(manifest))
    } else {
        Ok(None)
    }
}

fn updates_staging_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("FastMeter").join("updates")
}

fn cleanup_stale_updates(dir: &Path) {
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                let _ = fs::remove_file(&p);
            }
        }
    }
}

struct PartFileCleanup(Option<PathBuf>);
impl Drop for PartFileCleanup {
    fn drop(&mut self) {
        if let Some(ref p) = self.0 {
            let _ = fs::remove_file(p);
        }
    }
}

fn create_unique_part_file(dir: &Path, clean_ver: &str) -> Result<(PathBuf, File), String> {
    fs::create_dir_all(dir).map_err(|e| format!("Failed to prepare updates folder: {e}"))?;
    cleanup_stale_updates(dir);
    let pid = std::process::id();
    for attempt in 0..8u32 {
        let seq = DOWNLOAD_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
        let name = format!("FastMeter-Setup-{clean_ver}-{pid}-{seq}-{attempt}.exe.part");
        let path = dir.join(name);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(f) => return Ok((path, f)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Failed to create staging installer file: {e}")),
        }
    }
    Err(String::from("Could not allocate unique temporary installer path"))
}

fn download_and_launch_installer(manifest: &UpdateManifest) -> Result<String, String> {
    if !is_valid_https_url(&manifest.url) {
        return Err(String::from("Installer URL must use https://"));
    }
    if !is_valid_sha256_hex(&manifest.sha256) {
        return Err(String::from("Installer manifest missing valid SHA-256 digest"));
    }

    let clean_ver: String = manifest
        .version
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-' || *c == '_')
        .collect();
    let ver_label = if clean_ver.is_empty() { "update" } else { &clean_ver };

    let dir = updates_staging_dir();
    let (part_path, mut part_file) = create_unique_part_file(&dir, ver_label)?;
    let mut part_guard = PartFileCleanup(Some(part_path.clone()));

    let mut hasher = Sha256::new();
    let mut total_len = 0usize;
    let mut header_ok = false;
    let mut first_two = [0u8; 2];
    let mut first_two_len = 0usize;

    http_stream_get(&manifest.url, MAX_INSTALLER_BYTES, |chunk| {
        if !header_ok {
            for &b in chunk {
                if first_two_len < 2 {
                    first_two[first_two_len] = b;
                    first_two_len += 1;
                } else {
                    break;
                }
            }
            if first_two_len == 2 {
                if &first_two != b"MZ" {
                    return Err(String::from("Downloaded file is not a valid Windows executable"));
                }
                header_ok = true;
            }
        }
        hasher.update(chunk);
        total_len += chunk.len();
        part_file
            .write_all(chunk)
            .map_err(|e| format!("Failed writing installer data: {e}"))
    })?;

    if !header_ok || total_len < MIN_INSTALLER_BYTES {
        return Err(String::from("Downloaded installer is incomplete or invalid"));
    }
    part_file
        .sync_all()
        .map_err(|e| format!("Failed flushing installer file: {e}"))?;
    drop(part_file);

    let actual_hash = hasher.finalize_hex();
    if !actual_hash.eq_ignore_ascii_case(manifest.sha256.trim()) {
        return Err(String::from("Checksum mismatch — download aborted"));
    }

    let final_path = dir.join(format!("FastMeter-Setup-{ver_label}.exe"));
    let _ = fs::remove_file(&final_path);
    fs::rename(&part_path, &final_path)
        .map_err(|e| format!("Failed to finalize verified installer: {e}"))?;
    part_guard.0 = None;

    spawn_silent_update_helper(&final_path)?;
    Ok(format!("Installing v{}...", manifest.version))
}

/// Wait for this process to exit cleanly (releasing single-instance mutex & file locks),
/// run Inno Setup silently, then relaunch FastMeter. Paths and PID pass strictly via env vars.
fn spawn_silent_update_helper(setup_path: &Path) -> Result<(), String> {
    let exe_path = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("fastmeter.exe"));
    let pid = std::process::id().to_string();
    let script = concat!(
        "$p=[int]$env:FM_PID; ",
        "for($i=0;$i -lt 120;$i++){if(-not (Get-Process -Id $p -ErrorAction SilentlyContinue)){break}; Start-Sleep -Milliseconds 150}; ",
        "$proc = Start-Process -FilePath $env:FM_SETUP -ArgumentList '/SP-','/SILENT','/CLOSEAPPLICATIONS' -Wait -PassThru; ",
        "if($proc.ExitCode -eq 0){ ",
        "$installed = Join-Path $env:LOCALAPPDATA 'Programs\\FastMeter\\fastmeter.exe'; ",
        "$target = if(Test-Path -LiteralPath $installed){$installed}else{$env:FM_EXE}; ",
        "if($target -and (Test-Path -LiteralPath $target)){Start-Process -FilePath $target} ",
        "}"
    );
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .env("FM_PID", &pid)
        .env("FM_SETUP", setup_path)
        .env("FM_EXE", &exe_path)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| format!("Could not launch silent update helper: {e}"))?;
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PreId {
    Num(u64),
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<PreId>,
}

fn parse_semver(s: &str) -> Option<SemVer> {
    let trimmed = s.trim().trim_start_matches(['v', 'V']);
    let without_build = trimmed.split('+').next()?;
    let (core_str, pre_str) = match without_build.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (without_build, None),
    };
    let mut parts = core_str.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = match parts.next() {
        Some(p) => p.parse::<u64>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    let pre = match pre_str {
        Some(p) if !p.is_empty() => p
            .split('.')
            .map(|seg| {
                if !seg.is_empty() && seg.bytes().all(|b| b.is_ascii_digit()) {
                    seg.parse::<u64>().map(PreId::Num).unwrap_or_else(|_| PreId::Text(seg.to_string()))
                } else {
                    PreId::Text(seg.to_string())
                }
            })
            .collect(),
        _ => Vec::new(),
    };
    Some(SemVer {
        major,
        minor,
        patch,
        pre,
    })
}

fn compare_semver(a: &SemVer, b: &SemVer) -> Ordering {
    (a.major, a.minor, a.patch)
        .cmp(&(b.major, b.minor, b.patch))
        .then_with(|| match (a.pre.is_empty(), b.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => {
                for (x, y) in a.pre.iter().zip(b.pre.iter()) {
                    let ord = match (x, y) {
                        (PreId::Num(nx), PreId::Num(ny)) => nx.cmp(ny),
                        (PreId::Num(_), PreId::Text(_)) => Ordering::Less,
                        (PreId::Text(_), PreId::Num(_)) => Ordering::Greater,
                        (PreId::Text(tx), PreId::Text(ty)) => tx.cmp(ty),
                    };
                    if ord != Ordering::Equal {
                        return ord;
                    }
                }
                a.pre.len().cmp(&b.pre.len())
            }
        })
}

#[inline]
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_semver(current), parse_semver(candidate)) {
        (Some(cur), Some(cand)) => compare_semver(&cand, &cur) == Ordering::Greater,
        _ => false,
    }
}

/// Parse flat JSON object top-level string fields without external JSON dependencies.
pub fn parse_version_manifest(json: &str) -> Option<UpdateManifest> {
    let fields = parse_top_level_json_strings(json)?;
    let get = |k: &str| {
        fields
            .iter()
            .find(|(fk, _)| fk == k)
            .map(|(_, fv)| fv.clone())
    };
    let version = get("version")?;
    let url = get("url")?;
    if version.is_empty() || url.is_empty() {
        return None;
    }
    Some(UpdateManifest {
        version,
        url,
        sha256: get("sha256").unwrap_or_default(),
        notes: get("notes").unwrap_or_default(),
    })
}

fn parse_top_level_json_strings(json: &str) -> Option<Vec<(String, String)>> {
    let s = json.strip_prefix('\u{feff}').unwrap_or(json).trim();
    let bytes = s.as_bytes();
    if bytes.first().copied() != Some(b'{') {
        return None;
    }
    let mut i = 1usize;
    let mut out = Vec::new();
    loop {
        i = skip_ws(bytes, i);
        if i >= bytes.len() {
            return None;
        }
        if bytes[i] == b'}' {
            return Some(out);
        }
        if bytes[i] != b'"' {
            return None;
        }
        let (key, next_i) = parse_json_string(s, i)?;
        i = skip_ws(bytes, next_i);
        if bytes.get(i).copied() != Some(b':') {
            return None;
        }
        i = skip_ws(bytes, i + 1);
        if bytes.get(i).copied() == Some(b'"') {
            let (val, val_end) = parse_json_string(s, i)?;
            out.push((key, val));
            i = val_end;
        } else {
            i = skip_json_value(s, i)?;
        }
        i = skip_ws(bytes, i);
        match bytes.get(i).copied() {
            Some(b',') => i += 1,
            Some(b'}') => return Some(out),
            _ => return None,
        }
    }
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t' | b'\r' | b'\n') {
        i += 1;
    }
    i
}

fn skip_json_value(s: &str, start: usize) -> Option<usize> {
    let bytes = s.as_bytes();
    if start >= bytes.len() {
        return None;
    }
    match bytes[start] {
        b'"' => parse_json_string(s, start).map(|(_, end)| end),
        b'{' | b'[' => {
            let mut i = start;
            let mut depth = 0i32;
            while i < bytes.len() {
                match bytes[i] {
                    b'"' => {
                        let (_, next_i) = parse_json_string(s, i)?;
                        i = next_i;
                        continue;
                    }
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(i + 1);
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            None
        }
        _ => {
            let mut i = start;
            while i < bytes.len() && !matches!(bytes[i], b',' | b'}' | b']' | b' ' | b'\t' | b'\r' | b'\n') {
                i += 1;
            }
            (i > start).then_some(i)
        }
    }
}

fn parse_json_string(s: &str, quote_byte_idx: usize) -> Option<(String, usize)> {
    let rest = s.get(quote_byte_idx..)?;
    let mut chars = rest.char_indices();
    let (_, first) = chars.next()?;
    if first != '"' {
        return None;
    }
    let mut out = String::new();
    while let Some((offset, c)) = chars.next() {
        if c == '"' {
            return Some((out, quote_byte_idx + offset + 1));
        }
        if c == '\\' {
            let (_, esc) = chars.next()?;
            match esc {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                '/' => out.push('/'),
                'b' => out.push('\u{0008}'),
                'f' => out.push('\u{000c}'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let mut hex4 = String::with_capacity(4);
                    for _ in 0..4 {
                        hex4.push(chars.next()?.1);
                    }
                    let u1 = u16::from_str_radix(&hex4, 16).ok()?;
                    if (0xD800..=0xDBFF).contains(&u1) {
                        // Surrogate pair requires trailing \uXXXX
                        let (_, bs) = chars.next()?;
                        let (_, u_ch) = chars.next()?;
                        if bs != '\\' || u_ch != 'u' {
                            return None;
                        }
                        let mut hex_low = String::with_capacity(4);
                        for _ in 0..4 {
                            hex_low.push(chars.next()?.1);
                        }
                        let u2 = u16::from_str_radix(&hex_low, 16).ok()?;
                        let decoded = char::decode_utf16([u1, u2]).next()?.ok()?;
                        out.push(decoded);
                    } else {
                        let decoded = char::from_u32(u1 as u32)?;
                        out.push(decoded);
                    }
                }
                _ => return None,
            }
        } else {
            out.push(c);
        }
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

struct CrackedUrl {
    scheme: i32,
    port: WORD,
    host_w: Vec<u16>,
    object_w: Vec<u16>,
}

fn crack_https_url(url: &str) -> Result<CrackedUrl, String> {
    let wide_url = to_wide(url);
    let url_len = (wide_url.len().saturating_sub(1)) as DWORD;

    for scale in [1usize, 4usize] {
        let mut scheme_buf = vec![0u16; 32 * scale];
        let mut host_buf = vec![0u16; 256 * scale];
        let mut path_buf = vec![0u16; 2048 * scale];
        let mut extra_buf = vec![0u16; 1024 * scale];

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

        let ok = unsafe { WinHttpCrackUrl(wide_url.as_ptr(), url_len, 0, &mut uc) };
        if ok == 0 {
            if unsafe { GetLastError() } == ERROR_INSUFFICIENT_BUFFER && scale == 1 {
                continue;
            }
            return Err(String::from("Invalid update URL"));
        }
        if uc.nScheme != INTERNET_SCHEME_HTTPS {
            return Err(String::from("Only https:// update URLs are allowed"));
        }
        let host_slice = &host_buf[..(uc.dwHostNameLength as usize).min(host_buf.len())];
        let path_slice = &path_buf[..(uc.dwUrlPathLength as usize).min(path_buf.len())];
        let extra_slice = &extra_buf[..(uc.dwExtraInfoLength as usize).min(extra_buf.len())];

        let mut host_w = host_slice.to_vec();
        host_w.push(0);
        let mut object_w = if path_slice.is_empty() {
            vec![b'/' as u16]
        } else {
            path_slice.to_vec()
        };
        object_w.extend_from_slice(extra_slice);
        object_w.push(0);

        return Ok(CrackedUrl {
            scheme: uc.nScheme,
            port: uc.nPort,
            host_w,
            object_w,
        });
    }
    Err(String::from("Update URL exceeds maximum supported length"))
}

fn http_get_bytes(url: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    http_stream_get(url, max_bytes, |chunk| {
        out.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(out)
}

fn http_stream_get<F>(url: &str, max_bytes: usize, mut on_chunk: F) -> Result<(), String>
where
    F: FnMut(&[u8]) -> Result<(), String>,
{
    let cracked = crack_https_url(url)?;
    if cracked.scheme != INTERNET_SCHEME_HTTPS {
        return Err(String::from("Insecure HTTP transport rejected"));
    }

    unsafe {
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
        WinHttpSetTimeouts(h_session, 5000, 8000, 10000, 30000);

        let h_conn = WinHttpConnect(h_session, cracked.host_w.as_ptr(), cracked.port, 0);
        if h_conn == 0 {
            return Err(String::from("Connection failed"));
        }
        let _g_conn = WinHttpGuard(h_conn);

        let verb = to_wide("GET");
        let h_req = WinHttpOpenRequest(
            h_conn,
            verb.as_ptr(),
            cracked.object_w.as_ptr(),
            ptr::null(),
            ptr::null(),
            ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if h_req == 0 {
            return Err(String::from("Failed to open HTTPS request"));
        }
        let _g_req = WinHttpGuard(h_req);

        let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        let _ = WinHttpSetOption(
            h_req,
            WINHTTP_OPTION_REDIRECT_POLICY,
            (&redirect_policy as *const DWORD).cast::<c_void>(),
            std::mem::size_of::<DWORD>() as DWORD,
        );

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

        let mut content_len = 0u32;
        let mut cl_size = std::mem::size_of::<u32>() as DWORD;
        if WinHttpQueryHeaders(
            h_req,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            (&mut content_len as *mut u32).cast::<c_void>(),
            &mut cl_size,
            ptr::null_mut(),
        ) != 0
            && (content_len as usize) > max_bytes
        {
            return Err(String::from("Download exceeds maximum allowed size"));
        }

        let mut total_read = 0usize;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let mut avail = 0u32;
            if WinHttpQueryDataAvailable(h_req, &mut avail) == 0 {
                return Err(String::from("Download interrupted"));
            }
            if avail == 0 {
                break;
            }
            let chunk_cap = (avail as usize).min(buf.len());
            let mut read = 0u32;
            if WinHttpReadData(
                h_req,
                buf.as_mut_ptr().cast::<c_void>(),
                chunk_cap as DWORD,
                &mut read,
            ) == 0
            {
                return Err(String::from("Failed reading response data"));
            }
            if read == 0 {
                break;
            }
            total_read += read as usize;
            if total_read > max_bytes {
                return Err(String::from("Download exceeds safety limit"));
            }
            on_chunk(&buf[..read as usize])?;
        }
        Ok(())
    }
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// Streaming SHA-256 implementation without external crates.
pub struct Sha256 {
    h: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_len: u64,
}

impl Sha256 {
    pub fn new() -> Self {
        Self {
            h: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c,
                0x1f83d9ab, 0x5be0cd19,
            ],
            block: [0; 64],
            block_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, data: &[u8]) {
        self.total_len += data.len() as u64;
        let mut offset = 0usize;
        while offset < data.len() {
            let take = (64 - self.block_len).min(data.len() - offset);
            self.block[self.block_len..self.block_len + take]
                .copy_from_slice(&data[offset..offset + take]);
            self.block_len += take;
            offset += take;
            if self.block_len == 64 {
                let blk = self.block;
                self.compress(&blk);
                self.block_len = 0;
            }
        }
    }

    pub fn finalize_hex(mut self) -> String {
        let bit_len = self.total_len * 8;
        self.block[self.block_len] = 0x80;
        self.block_len += 1;
        if self.block_len > 56 {
            self.block[self.block_len..].fill(0);
            let blk = self.block;
            self.compress(&blk);
            self.block_len = 0;
        }
        self.block[self.block_len..56].fill(0);
        self.block[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let blk = self.block;
        self.compress(&blk);

        let mut hex = String::with_capacity(64);
        for word in self.h {
            use std::fmt::Write;
            let _ = write!(&mut hex, "{word:08x}");
        }
        hex
    }

    fn compress(&mut self, block: &[u8; 64]) {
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
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = self.h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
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
        self.h[0] = self.h[0].wrapping_add(a);
        self.h[1] = self.h[1].wrapping_add(b);
        self.h[2] = self.h[2].wrapping_add(c);
        self.h[3] = self.h[3].wrapping_add(d);
        self.h[4] = self.h[4].wrapping_add(e);
        self.h[5] = self.h[5].wrapping_add(f);
        self.h[6] = self.h[6].wrapping_add(g);
        self.h[7] = self.h[7].wrapping_add(hh);
    }
}

/// Pure-Rust SHA-256 returning lowercase 64-char hex digest.
#[cfg(test)]
pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.finalize_hex()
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
        assert!(is_newer_version("0.2.0-rc.1", "0.2.0"));
        assert!(is_newer_version("0.2.0-rc.1", "0.2.0-rc.2"));
        assert!(is_newer_version("0.2.0-alpha.2", "0.2.0-beta.1"));
        assert!(!is_newer_version("0.2.0", "0.2.0-rc.1"));
        assert!(!is_newer_version("0.1.0", "0.1.0"));
        assert!(!is_newer_version("0.2.0", "0.1.9"));
        assert!(!is_newer_version("0.1.0", "invalid"));
    }

    #[test]
    fn test_parse_version_manifest_escapes_and_nesting() {
        let json = r#"{
  "notes": "Contains fake \"version\": \"9.9.9\" and emoji \uD83D\uDE80",
  "meta": { "version": "8.8.8", "url": "http://evil.example/setup.exe" },
  "version": "0.1.1",
  "url": "https://github.com/fahad/fastmeter/releases/download/v0.1.1/FastMeter-Setup-0.1.1.exe",
  "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
}"#;
        let m = parse_version_manifest(json).expect("manifest");
        assert_eq!(m.version, "0.1.1");
        assert!(m.url.ends_with("FastMeter-Setup-0.1.1.exe"));
        assert!(m.notes.contains('\u{1F680}'));
    }

    #[test]
    fn test_https_and_sha256_validation() {
        assert!(is_valid_https_url("https://github.com/org/repo/releases/latest"));
        assert!(!is_valid_https_url("http://github.com/org/repo"));
        assert!(!is_valid_https_url("https:///no-host"));
        assert!(!is_valid_sha256_hex(""));
        assert!(!is_valid_sha256_hex("abc"));
        assert!(is_valid_sha256_hex(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        ));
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
