//! Hardware-accelerated Live Wallpaper engine using D3D11, DirectComposition, HLSL shaders,
//! and Windows Media Foundation video decoding.

use crate::desktop_host::{
    PauseReason, attach_wallpaper_window, check_pause_reason, probe_desktop_host,
    restore_desktop_wallpaper,
};
use crate::win32::*;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct WallpaperConfig {
    pub enabled: bool,
    pub active: String,
    pub pause_on_fullscreen: bool,
    pub throttle_on_battery: bool,
    pub pause_on_battery: bool,
    pub target_fps: u32,
    pub mute: bool,
}

impl Default for WallpaperConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            active: String::from("Aurora.hlsl"),
            pause_on_fullscreen: true,
            throttle_on_battery: true,
            pause_on_battery: false,
            target_fps: 0, // 0 = Auto (native display VSync)
            mute: true,
        }
    }
}

pub fn ensure_default_wallpapers(dir: &Path) -> std::io::Result<()> {
    if !dir.exists() {
        std::fs::create_dir_all(dir)?;
    }
    let builtins = [
        ("Aurora.hlsl", SHADER_AURORA),
        ("Nebula.hlsl", SHADER_NEBULA),
        ("Starfield.hlsl", SHADER_STARFIELD),
        ("CyberGrid.hlsl", SHADER_CYBERGRID),
    ];
    for (name, src) in builtins {
        let p = dir.join(name);
        if !p.exists() {
            std::fs::write(p, src)?;
        } else if let Ok(existing) = std::fs::read_to_string(&p) {
            // Upgrade v1 built-in shaders that had `uTime * (` phase jitter
            if !existing.contains("// fastmeter-shader-v2") && existing.contains("uTime * (") {
                std::fs::write(p, src)?;
            }
        }
    }
    let ini = dir.join("wallpaper.ini");
    if !ini.exists() {
        save_wallpaper_config(&ini, &WallpaperConfig::default())?;
    }
    Ok(())
}

pub fn load_wallpaper_config(ini_path: &Path) -> WallpaperConfig {
    let mut cfg = WallpaperConfig::default();
    let Ok(content) = crate::ini::read_text_with_bom(ini_path) else {
        return cfg;
    };
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('[') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let k = k.trim().to_ascii_lowercase();
            let v = v.trim();
            match k.as_str() {
                "enabled" => cfg.enabled = matches!(v, "1" | "true" | "yes"),
                "active" => {
                    if !v.is_empty() {
                        cfg.active = v.to_string();
                    }
                }
                "pauseonfullscreen" => cfg.pause_on_fullscreen = matches!(v, "1" | "true" | "yes"),
                "throttleonbattery" => cfg.throttle_on_battery = matches!(v, "1" | "true" | "yes"),
                "pauseonbattery" => cfg.pause_on_battery = matches!(v, "1" | "true" | "yes"),
                "targetfps" => {
                    if let Ok(fps) = v.parse::<u32>() {
                        cfg.target_fps = if fps == 0 { 0 } else { fps.clamp(10, 240) };
                    }
                }
                "mute" => cfg.mute = matches!(v, "1" | "true" | "yes"),
                _ => {}
            }
        }
    }
    cfg
}

pub fn save_wallpaper_config(ini_path: &Path, cfg: &WallpaperConfig) -> std::io::Result<()> {
    let text = format!(
        "[Wallpaper]\r\nEnabled={}\r\nActive={}\r\nPauseOnFullscreen={}\r\nThrottleOnBattery={}\r\nPauseOnBattery={}\r\nTargetFps={}\r\nMute={}\r\n",
        if cfg.enabled { 1 } else { 0 },
        cfg.active,
        if cfg.pause_on_fullscreen { 1 } else { 0 },
        if cfg.throttle_on_battery { 1 } else { 0 },
        if cfg.pause_on_battery { 1 } else { 0 },
        cfg.target_fps,
        if cfg.mute { 1 } else { 0 },
    );
    crate::ini::write_text_atomic(ini_path, &text)
}

pub fn list_wallpapers(dir: &Path) -> Vec<String> {
    let mut items = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return items;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(ext) = p.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let ext_l = ext.to_ascii_lowercase();
        if matches!(
            ext_l.as_str(),
            "hlsl" | "mp4" | "mkv" | "webm" | "mov" | "avi" | "wmv" | "gif"
        ) {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                items.push(name.to_string());
            }
        }
    }
    items.sort();
    items
}

#[derive(Clone, Default)]
pub struct SharedTelemetryForWallpaper {
    pub cpu_norm: f32,
    pub is_playing: bool,
}

pub struct WallpaperManager {
    pub wallpapers_dir: PathBuf,
    pub config: WallpaperConfig,
    pub user_paused: bool,
    shared_cfg: Arc<Mutex<(WallpaperConfig, bool, u64)>>,
    shared_telemetry: Arc<Mutex<SharedTelemetryForWallpaper>>,
    last_pause_reason: Arc<AtomicU32>,
    last_error: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl WallpaperManager {
    pub fn start_with_override(
        wallpapers_dir: PathBuf,
        hinstance: HINSTANCE,
        no_wallpaper: bool,
        wallpaper_pick: Option<String>,
    ) -> Self {
        let _ = ensure_default_wallpapers(&wallpapers_dir);
        let mut config = load_wallpaper_config(&wallpapers_dir.join("wallpaper.ini"));
        if no_wallpaper {
            config.enabled = false;
        } else if let Some(pick) = wallpaper_pick {
            config.active = pick;
            config.enabled = true;
        }
        let shared_cfg = Arc::new(Mutex::new((config.clone(), false, 1u64)));
        let shared_telemetry = Arc::new(Mutex::new(SharedTelemetryForWallpaper::default()));
        let last_pause_reason = Arc::new(AtomicU32::new(0));
        let last_error = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));

        let sc = Arc::clone(&shared_cfg);
        let st = Arc::clone(&shared_telemetry);
        let pr = Arc::clone(&last_pause_reason);
        let er = Arc::clone(&last_error);
        let sp = Arc::clone(&stop);
        let dir = wallpapers_dir.clone();

        let handle = std::thread::Builder::new()
            .name("FastMeterWallpaper".to_string())
            .spawn(move || {
                wallpaper_thread_main(hinstance, dir, sc, st, pr, er, sp);
            })
            .ok();

        Self {
            wallpapers_dir,
            config,
            user_paused: false,
            shared_cfg,
            shared_telemetry,
            last_pause_reason,
            last_error,
            stop,
            handle,
        }
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }

    pub fn update_telemetry(&self, cpu_pct: f64, is_playing: bool) {
        if let Ok(mut g) = self.shared_telemetry.lock() {
            g.cpu_norm = (cpu_pct / 100.0).clamp(0.0, 1.0) as f32;
            g.is_playing = is_playing;
        }
    }

    /// Saves and publishes the config. Media reloads only if `enabled` or `active`
    /// changed; the worker picks up every other setting live.
    pub fn sync_config(&mut self) {
        self.publish_config(false);
    }

    fn publish_config(&mut self, force_reload: bool) {
        let _ = save_wallpaper_config(&self.wallpapers_dir.join("wallpaper.ini"), &self.config);
        if let Ok(mut g) = self.shared_cfg.lock() {
            let reload = force_reload
                || g.0.enabled != self.config.enabled
                || g.0.active != self.config.active;
            g.0 = self.config.clone();
            g.1 = self.user_paused;
            if reload {
                g.2 = g.2.wrapping_add(1);
            }
        }
    }

    pub fn set_active(&mut self, name: &str) {
        self.config.active = name.to_string();
        self.config.enabled = true;
        self.user_paused = false;
        // Picking a wallpaper always reloads it, even if it is already the active one.
        self.publish_config(true);
    }

    pub fn toggle_enabled(&mut self) {
        self.config.enabled = !self.config.enabled;
        self.sync_config();
    }

    pub fn toggle_pause(&mut self) {
        self.user_paused = !self.user_paused;
        // Publish only the pause flag. Leaving the generation alone keeps the decoder,
        // video surface and playback position alive.
        if let Ok(mut g) = self.shared_cfg.lock() {
            g.1 = self.user_paused;
        }
    }

    pub fn current_pause_reason(&self) -> PauseReason {
        match self.last_pause_reason.load(Ordering::Relaxed) {
            1 => PauseReason::UserPaused,
            2 => PauseReason::FullscreenApp,
            3 => PauseReason::OnBattery,
            _ => PauseReason::None,
        }
    }
}

impl Drop for WallpaperManager {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

// --- COM / D3D11 / DXGI / DComp / MF Helpers ---

const D3D_DRIVER_TYPE_HARDWARE: i32 = 1;
const D3D11_SDK_VERSION: UINT = 7;
const D3D11_CREATE_DEVICE_BGRA_SUPPORT: UINT = 0x20;
const DXGI_FORMAT_R8G8_UNORM: UINT = 49;
const DXGI_FORMAT_R8_UNORM: UINT = 61;
const DXGI_FORMAT_B8G8R8A8_UNORM: UINT = 87;
const DXGI_FORMAT_B8G8R8X8_UNORM: UINT = 88;
const DXGI_FORMAT_NV12: UINT = 103;
const DXGI_USAGE_RENDER_TARGET_OUTPUT: UINT = 0x20;
const DXGI_SCALING_STRETCH: i32 = 0;
const DXGI_SWAP_EFFECT_FLIP_DISCARD: i32 = 4;
const DXGI_ALPHA_MODE_IGNORE: i32 = 3;
const D3D11_USAGE_DEFAULT: i32 = 0;
const D3D11_USAGE_DYNAMIC: i32 = 2;
const D3D11_USAGE_STAGING: i32 = 3;
const D3D11_BIND_SHADER_RESOURCE: UINT = 0x8;
const D3D11_BIND_CONSTANT_BUFFER: UINT = 0x4;
const D3D11_CPU_ACCESS_WRITE: UINT = 0x10000;
const D3D11_MAP_WRITE: i32 = 2;
const D3D11_MAP_WRITE_DISCARD: i32 = 4;
const D3D11_SRV_DIMENSION_TEXTURE2D: i32 = 4;
const D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST: i32 = 4;
const D3D11_FILTER_MIN_MAG_MIP_LINEAR: i32 = 0x15;
const D3D11_TEXTURE_ADDRESS_CLAMP: i32 = 3;
const D3D11_COMPARISON_NEVER: i32 = 1;
const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: DWORD = 0x0000_0002;
const TIMER_ALL_ACCESS: DWORD = 0x001F_0003;
const QS_ALLINPUT: DWORD = 0x04FF;
const MWMO_INPUTAVAILABLE: DWORD = 0x0004;

const MF_VERSION: DWORD = 0x0002_0070;
const MF_SOURCE_READER_FIRST_VIDEO_STREAM: DWORD = 0xFFFF_FFFC;
const MF_SOURCE_READER_ALL_STREAMS: DWORD = 0xFFFF_FFFE;
const MF_SOURCE_READERF_ENDOFSTREAM: DWORD = 0x0000_0002;

const IID_IDXGI_DEVICE: GUID = GUID {
    data1: 0x54EC_77FA,
    data2: 0x1377,
    data3: 0x44E6,
    data4: [0x8C, 0x32, 0x88, 0xFD, 0x5F, 0x44, 0xC8, 0x4C],
};
const IID_IDXGI_DEVICE1: GUID = GUID {
    data1: 0x77DB_970F,
    data2: 0x6276,
    data3: 0x48BA,
    data4: [0xBA, 0x28, 0x07, 0x01, 0x43, 0xB4, 0x39, 0x2C],
};
const IID_IDXGI_FACTORY2: GUID = GUID {
    data1: 0x50C8_3A1C,
    data2: 0xE072,
    data3: 0x4C48,
    data4: [0x87, 0xB0, 0x36, 0x30, 0xFA, 0x36, 0xA6, 0xD0],
};
const IID_ID3D11_TEXTURE2D: GUID = GUID {
    data1: 0x6F15_AAF2,
    data2: 0xD208,
    data3: 0x4E89,
    data4: [0x9A, 0xB4, 0x48, 0x95, 0x35, 0xD3, 0x4F, 0x9C],
};
const IID_IDCOMP_DEVICE: GUID = GUID {
    data1: 0xC37E_A93A,
    data2: 0xE7AA,
    data3: 0x450D,
    data4: [0xB1, 0x6F, 0x97, 0x46, 0xCB, 0x04, 0x07, 0xF3],
};
const IID_ID3D10_MULTITHREAD: GUID = GUID {
    data1: 0x9B7E_4E00,
    data2: 0x342C,
    data3: 0x4106,
    data4: [0xA1, 0x9F, 0x4F, 0x27, 0x04, 0xF6, 0x89, 0xF0],
};
const IID_IMFDXGI_BUFFER: GUID = GUID {
    data1: 0xE717_4CFA,
    data2: 0x1C9E,
    data3: 0x48B1,
    data4: [0x88, 0x66, 0x62, 0x62, 0x26, 0xBF, 0xC2, 0x58],
};
const MF_SOURCE_READER_D3D_MANAGER: GUID = GUID {
    data1: 0xEC82_2DA2,
    data2: 0xE1E9,
    data3: 0x4B29,
    data4: [0xA0, 0xD8, 0x56, 0x3C, 0x71, 0x9F, 0x52, 0x69],
};
const MF_VIDEO_FORMAT_NV12: GUID = GUID {
    data1: 0x3231_564E,
    data2: 0x0000,
    data3: 0x0010,
    data4: [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
};

const MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS: GUID = GUID {
    data1: 0xA634_A91C,
    data2: 0x822B,
    data3: 0x41B9,
    data4: [0xA4, 0x94, 0x4D, 0xE4, 0x64, 0x36, 0x12, 0xB0],
};
const MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING: GUID = GUID {
    data1: 0xFB39_4F3D,
    data2: 0xCCF1,
    data3: 0x42EE,
    data4: [0xBB, 0xB3, 0xF9, 0xB8, 0x45, 0xD5, 0x68, 0x1D],
};
const MF_MT_MAJOR_TYPE: GUID = GUID {
    data1: 0x48EB_A18E,
    data2: 0xF8C9,
    data3: 0x4687,
    data4: [0xBF, 0x11, 0x0A, 0x74, 0xC9, 0xF9, 0x6A, 0x8F],
};
const MF_MT_SUBTYPE: GUID = GUID {
    data1: 0xF7E3_4C9A,
    data2: 0x42E8,
    data3: 0x4714,
    data4: [0xB7, 0x4B, 0xCB, 0x29, 0xD7, 0x2C, 0x35, 0xE5],
};
const MF_MT_FRAME_SIZE: GUID = GUID {
    data1: 0x1652_C33D,
    data2: 0xD6B2,
    data3: 0x4012,
    data4: [0xB8, 0x34, 0x72, 0x03, 0x08, 0x49, 0xA3, 0x7D],
};
const MF_MEDIA_TYPE_VIDEO: GUID = GUID {
    data1: 0x7364_6976,
    data2: 0x0000,
    data3: 0x0010,
    data4: [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
};
const MF_VIDEO_FORMAT_RGB32: GUID = GUID {
    data1: 0x0000_0016,
    data2: 0x0000,
    data3: 0x0010,
    data4: [0x80, 0x00, 0x00, 0xAA, 0x00, 0x38, 0x9B, 0x71],
};
const GUID_NULL: GUID = GUID {
    data1: 0,
    data2: 0,
    data3: 0,
    data4: [0; 8],
};

struct ComPtr(*mut *const *const c_void);

impl ComPtr {
    #[inline]
    unsafe fn vfn(&self, idx: usize) -> *const c_void {
        unsafe { *((*self.0).add(idx)) }
    }

    #[inline]
    fn raw(&self) -> *mut c_void {
        self.0 as *mut c_void
    }

    unsafe fn qi(&self, iid: &GUID) -> Option<ComPtr> {
        type Fn = unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;
        let f: Fn = unsafe { std::mem::transmute(self.vfn(0)) };
        let mut out = ptr::null_mut();
        if unsafe { f(self.raw(), iid, &mut out) } == 0 && !out.is_null() {
            Some(ComPtr(out as *mut _))
        } else {
            None
        }
    }
}

impl Drop for ComPtr {
    fn drop(&mut self) {
        type Rel = unsafe extern "system" fn(*mut c_void) -> u32;
        unsafe {
            let f: Rel = std::mem::transmute(self.vfn(2));
            f(self.raw());
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ShaderParams {
    res_x: f32,
    res_y: f32,
    mouse_x: f32,
    mouse_y: f32,
    time: f32,
    cpu: f32,
    playing: f32,
    aspect: f32,
    vid_w: f32,
    vid_h: f32,
    _pad0: f32,
    _pad1: f32,
}

enum VideoSurface {
    Nv12 {
        tex: ComPtr,
        staging: Option<ComPtr>,
        srv_y: ComPtr,
        srv_uv: ComPtr,
        width: u32,
        height: u32,
    },
    Rgba {
        tex: ComPtr,
        srv: ComPtr,
    },
}

fn pump_wallpaper_messages() {
    let mut msg = MSG::default();
    unsafe {
        while PeekMessageW(&mut msg, 0, 0, 0, 1 /* PM_REMOVE */) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

struct HighResTimer(isize);

impl HighResTimer {
    fn new() -> Self {
        let h = unsafe {
            CreateWaitableTimerExW(
                ptr::null(),
                ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        };
        Self(h)
    }

    /// Wait up to `dur` while pumping Win32 messages immediately via `MsgWaitForMultipleObjectsEx`
    /// so desktop child windows parented under Explorer (`Progman`) never stall shell broadcasts.
    fn sleep_pumping(&self, dur: Duration) {
        if dur.is_zero() {
            return;
        }
        let deadline = Instant::now() + dur;
        if self.0 != 0 {
            let ticks_100ns = -((dur.as_nanos() / 100).clamp(1, i64::MAX as u128) as i64);
            unsafe {
                SetWaitableTimer(self.0, &ticks_100ns, 0, ptr::null(), ptr::null_mut(), FALSE);
            }
            loop {
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                let rem_ms = (rem.as_millis() as DWORD).clamp(1, 200);
                let res = unsafe {
                    MsgWaitForMultipleObjectsEx(
                        1,
                        &self.0,
                        rem_ms,
                        QS_ALLINPUT,
                        MWMO_INPUTAVAILABLE,
                    )
                };
                if res == 1 {
                    pump_wallpaper_messages();
                } else {
                    break;
                }
            }
            return;
        }
        while Instant::now() < deadline {
            pump_wallpaper_messages();
            let rem = deadline.saturating_duration_since(Instant::now());
            std::thread::sleep(rem.min(Duration::from_millis(8)));
        }
    }
}

impl Drop for HighResTimer {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe { CloseHandle(self.0) };
        }
    }
}

struct D3DRenderer {
    device: ComPtr,
    context: ComPtr,
    dxgi_mgr: Option<ComPtr>,
    swapchain: ComPtr,
    rtv: ComPtr,
    _dcomp_dev: ComPtr,
    _dcomp_target: ComPtr,
    _dcomp_visual: ComPtr,
    vs: ComPtr,
    cbuffer: ComPtr,
    sampler: ComPtr,
    video_ps: ComPtr,
    video_nv12_ps: ComPtr,
    active_ps: Option<ComPtr>,
    width: u32,
    height: u32,
}

impl D3DRenderer {
    fn new(hwnd: HWND, width: u32, height: u32) -> Option<Self> {
        let mut dev_raw = ptr::null_mut();
        let mut ctx_raw = ptr::null_mut();
        let hr = unsafe {
            D3D11CreateDevice(
                ptr::null_mut(),
                D3D_DRIVER_TYPE_HARDWARE,
                0,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                ptr::null(),
                0,
                D3D11_SDK_VERSION,
                &mut dev_raw,
                ptr::null_mut(),
                &mut ctx_raw,
            )
        };
        if hr != 0 || dev_raw.is_null() || ctx_raw.is_null() {
            return None;
        }
        let device = ComPtr(dev_raw as *mut _);
        let context = ComPtr(ctx_raw as *mut _);

        // Protect immediate context for shared MF DXVA decoding.
        if let Some(mt) = unsafe { device.qi(&IID_ID3D10_MULTITHREAD) } {
            unsafe {
                type SetMtFn = unsafe extern "system" fn(*mut c_void, BOOL) -> BOOL;
                let f: SetMtFn = std::mem::transmute(mt.vfn(5));
                f(mt.raw(), TRUE);
            }
        }
        let mut reset_token = 0u32;
        let mut mgr_raw = ptr::null_mut();
        let dxgi_mgr = if unsafe { MFCreateDXGIDeviceManager(&mut reset_token, &mut mgr_raw) } == 0
            && !mgr_raw.is_null()
        {
            let mgr = ComPtr(mgr_raw as *mut _);
            unsafe {
                type ResetDevFn = unsafe extern "system" fn(*mut c_void, *mut c_void, UINT) -> i32;
                let f: ResetDevFn = std::mem::transmute(mgr.vfn(7));
                if f(mgr.raw(), device.raw(), reset_token) == 0 {
                    Some(mgr)
                } else {
                    None
                }
            }
        } else {
            None
        };

        let dxgi_dev = unsafe { device.qi(&IID_IDXGI_DEVICE) }?;
        if let Some(dxgi_dev1) = unsafe { device.qi(&IID_IDXGI_DEVICE1) } {
            unsafe {
                type SetMaxLatFn = unsafe extern "system" fn(*mut c_void, UINT) -> i32;
                let f: SetMaxLatFn = std::mem::transmute(dxgi_dev1.vfn(12));
                f(dxgi_dev1.raw(), 1);
            }
        }
        let mut adapter_raw = ptr::null_mut();
        unsafe {
            type GetAdapterFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
            let f: GetAdapterFn = std::mem::transmute(dxgi_dev.vfn(7));
            if f(dxgi_dev.raw(), &mut adapter_raw) != 0 || adapter_raw.is_null() {
                return None;
            }
        }
        let adapter = ComPtr(adapter_raw as *mut _);

        let mut factory_raw = ptr::null_mut();
        unsafe {
            type GetParentFn =
                unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32;
            let f: GetParentFn = std::mem::transmute(adapter.vfn(6));
            if f(adapter.raw(), &IID_IDXGI_FACTORY2, &mut factory_raw) != 0 || factory_raw.is_null()
            {
                return None;
            }
        }
        let factory = ComPtr(factory_raw as *mut _);

        let sc_desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: FALSE,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            AlphaMode: DXGI_ALPHA_MODE_IGNORE,
            Flags: 0,
        };

        let mut sc_raw = ptr::null_mut();
        unsafe {
            type CreateScCompFn = unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                *const DXGI_SWAP_CHAIN_DESC1,
                *mut c_void,
                *mut *mut c_void,
            ) -> i32;
            let f: CreateScCompFn = std::mem::transmute(factory.vfn(24));
            if f(
                factory.raw(),
                device.raw(),
                &sc_desc,
                ptr::null_mut(),
                &mut sc_raw,
            ) != 0
                || sc_raw.is_null()
            {
                return None;
            }
        }
        let swapchain = ComPtr(sc_raw as *mut _);

        // DirectComposition binding
        let mut dcomp_raw = ptr::null_mut();
        if unsafe { DCompositionCreateDevice(dxgi_dev.raw(), &IID_IDCOMP_DEVICE, &mut dcomp_raw) }
            != 0
            || dcomp_raw.is_null()
        {
            return None;
        }
        let dcomp_dev = ComPtr(dcomp_raw as *mut _);

        let mut target_raw = ptr::null_mut();
        unsafe {
            type CreateTargetFn =
                unsafe extern "system" fn(*mut c_void, HWND, BOOL, *mut *mut c_void) -> i32;
            let f: CreateTargetFn = std::mem::transmute(dcomp_dev.vfn(6));
            if f(dcomp_dev.raw(), hwnd, FALSE, &mut target_raw) != 0 || target_raw.is_null() {
                return None;
            }
        }
        let dcomp_target = ComPtr(target_raw as *mut _);

        let mut visual_raw = ptr::null_mut();
        unsafe {
            type CreateVisualFn = unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
            let f: CreateVisualFn = std::mem::transmute(dcomp_dev.vfn(7));
            if f(dcomp_dev.raw(), &mut visual_raw) != 0 || visual_raw.is_null() {
                return None;
            }
        }
        let dcomp_visual = ComPtr(visual_raw as *mut _);

        unsafe {
            type SetContentFn = unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32;
            let sc_fn: SetContentFn = std::mem::transmute(dcomp_visual.vfn(15));
            sc_fn(dcomp_visual.raw(), swapchain.raw());

            type SetRootFn = unsafe extern "system" fn(*mut c_void, *mut c_void) -> i32;
            let sr_fn: SetRootFn = std::mem::transmute(dcomp_target.vfn(3));
            sr_fn(dcomp_target.raw(), dcomp_visual.raw());

            type CommitFn = unsafe extern "system" fn(*mut c_void) -> i32;
            let cm_fn: CommitFn = std::mem::transmute(dcomp_dev.vfn(3));
            cm_fn(dcomp_dev.raw());
        }

        // Backbuffer RTV
        let mut backbuf_raw = ptr::null_mut();
        unsafe {
            type GetBufFn =
                unsafe extern "system" fn(*mut c_void, UINT, *const GUID, *mut *mut c_void) -> i32;
            let f: GetBufFn = std::mem::transmute(swapchain.vfn(9));
            if f(swapchain.raw(), 0, &IID_ID3D11_TEXTURE2D, &mut backbuf_raw) != 0
                || backbuf_raw.is_null()
            {
                return None;
            }
        }
        let backbuf = ComPtr(backbuf_raw as *mut _);

        let mut rtv_raw = ptr::null_mut();
        unsafe {
            type CreateRtvFn = unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                *const c_void,
                *mut *mut c_void,
            ) -> i32;
            let f: CreateRtvFn = std::mem::transmute(device.vfn(9));
            if f(device.raw(), backbuf.raw(), ptr::null(), &mut rtv_raw) != 0 || rtv_raw.is_null() {
                return None;
            }
        }
        let rtv = ComPtr(rtv_raw as *mut _);

        // Compile fullscreen VS + Video PS (RGBA fallback & GPU NV12)
        let vs_blob = compile_hlsl(FULLSCREEN_VS, "vs_5_0").ok()?;
        let vs = create_vertex_shader(&device, &vs_blob)?;
        let vid_ps_blob = compile_hlsl(VIDEO_COVER_PS, "ps_5_0").ok()?;
        let video_ps = create_pixel_shader(&device, &vid_ps_blob)?;
        let nv12_ps_blob = compile_hlsl(VIDEO_NV12_PS, "ps_5_0").ok()?;
        let video_nv12_ps = create_pixel_shader(&device, &nv12_ps_blob)?;

        // Constant buffer
        let cb_desc = D3D11_BUFFER_DESC {
            ByteWidth: std::mem::size_of::<ShaderParams>() as UINT,
            Usage: D3D11_USAGE_DYNAMIC,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut cb_raw = ptr::null_mut();
        unsafe {
            type CreateBufFn = unsafe extern "system" fn(
                *mut c_void,
                *const D3D11_BUFFER_DESC,
                *const c_void,
                *mut *mut c_void,
            ) -> i32;
            let f: CreateBufFn = std::mem::transmute(device.vfn(3));
            if f(device.raw(), &cb_desc, ptr::null(), &mut cb_raw) != 0 || cb_raw.is_null() {
                return None;
            }
        }
        let cbuffer = ComPtr(cb_raw as *mut _);

        // Sampler
        let samp_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D11_COMPARISON_NEVER,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };
        let mut samp_raw = ptr::null_mut();
        unsafe {
            type CreateSampFn = unsafe extern "system" fn(
                *mut c_void,
                *const D3D11_SAMPLER_DESC,
                *mut *mut c_void,
            ) -> i32;
            let f: CreateSampFn = std::mem::transmute(device.vfn(23));
            if f(device.raw(), &samp_desc, &mut samp_raw) != 0 || samp_raw.is_null() {
                return None;
            }
        }
        let sampler = ComPtr(samp_raw as *mut _);

        Some(Self {
            device,
            context,
            dxgi_mgr,
            swapchain,
            rtv,
            _dcomp_dev: dcomp_dev,
            _dcomp_target: dcomp_target,
            _dcomp_visual: dcomp_visual,
            vs,
            cbuffer,
            sampler,
            video_ps,
            video_nv12_ps,
            active_ps: None,
            width,
            height,
        })
    }

    fn load_shader_source(&mut self, source: &str) -> Result<(), String> {
        let blob = compile_hlsl(source, "ps_5_0")?;
        let ps = create_pixel_shader(&self.device, &blob)
            .ok_or_else(|| "CreatePixelShader failed".to_string())?;
        self.active_ps = Some(ps);
        Ok(())
    }

    fn create_video_texture(&self, w: u32, h: u32) -> Option<(ComPtr, ComPtr)> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8X8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex_raw = ptr::null_mut();
        unsafe {
            type CreateTexFn = unsafe extern "system" fn(
                *mut c_void,
                *const D3D11_TEXTURE2D_DESC,
                *const c_void,
                *mut *mut c_void,
            ) -> i32;
            let f: CreateTexFn = std::mem::transmute(self.device.vfn(5));
            if f(self.device.raw(), &desc, ptr::null(), &mut tex_raw) != 0 || tex_raw.is_null() {
                return None;
            }
        }
        let tex = ComPtr(tex_raw as *mut _);

        let mut srv_raw = ptr::null_mut();
        unsafe {
            type CreateSrvFn = unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                *const c_void,
                *mut *mut c_void,
            ) -> i32;
            let f: CreateSrvFn = std::mem::transmute(self.device.vfn(7));
            if f(self.device.raw(), tex.raw(), ptr::null(), &mut srv_raw) != 0 || srv_raw.is_null()
            {
                return None;
            }
        }
        Some((tex, ComPtr(srv_raw as *mut _)))
    }

    fn create_video_surface(&self, w: u32, h: u32, nv12: bool) -> Option<VideoSurface> {
        if nv12 {
            if let Some(surface) = self.create_nv12_video_surface(w, h) {
                return Some(surface);
            }
        }
        self.create_video_texture(w, h)
            .map(|(tex, srv)| VideoSurface::Rgba { tex, srv })
    }

    fn create_nv12_video_surface(&self, w: u32, h: u32) -> Option<VideoSurface> {
        let ew = (w.max(2) + 1) & !1;
        let eh = (h.max(2) + 1) & !1;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: ew,
            Height: eh,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex_raw = ptr::null_mut();
        unsafe {
            type CreateTexFn = unsafe extern "system" fn(
                *mut c_void,
                *const D3D11_TEXTURE2D_DESC,
                *const c_void,
                *mut *mut c_void,
            ) -> i32;
            let f: CreateTexFn = std::mem::transmute(self.device.vfn(5));
            if f(self.device.raw(), &desc, ptr::null(), &mut tex_raw) != 0 || tex_raw.is_null() {
                return None;
            }
        }
        let tex = ComPtr(tex_raw as *mut _);

        let create_plane_srv = |fmt: UINT| -> Option<ComPtr> {
            let srv_desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
                Format: fmt,
                ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
                MostDetailedMip: 0,
                MipLevels: 1,
                _pad: [0; 2],
            };
            let mut srv_raw = ptr::null_mut();
            unsafe {
                type CreateSrvFn = unsafe extern "system" fn(
                    *mut c_void,
                    *mut c_void,
                    *const D3D11_SHADER_RESOURCE_VIEW_DESC,
                    *mut *mut c_void,
                ) -> i32;
                let f: CreateSrvFn = std::mem::transmute(self.device.vfn(7));
                if f(self.device.raw(), tex.raw(), &srv_desc, &mut srv_raw) == 0
                    && !srv_raw.is_null()
                {
                    Some(ComPtr(srv_raw as *mut _))
                } else {
                    None
                }
            }
        };

        let srv_y = create_plane_srv(DXGI_FORMAT_R8_UNORM)?;
        let srv_uv = create_plane_srv(DXGI_FORMAT_R8G8_UNORM)?;
        Some(VideoSurface::Nv12 {
            tex,
            staging: None,
            srv_y,
            srv_uv,
            width: ew,
            height: eh,
        })
    }

    fn copy_dxgi_video_frame(
        &self,
        dst_tex: &ComPtr,
        dst_w: u32,
        dst_h: u32,
        src_tex_raw: *mut c_void,
        src_subres: UINT,
    ) {
        unsafe {
            type GetDescFn = unsafe extern "system" fn(*mut c_void, *mut D3D11_TEXTURE2D_DESC);
            let src_vptr = *(src_tex_raw as *mut *const *const c_void);
            let get_desc: GetDescFn = std::mem::transmute(*src_vptr.add(10));
            let mut src_desc = D3D11_TEXTURE2D_DESC {
                Width: 0,
                Height: 0,
                MipLevels: 0,
                ArraySize: 0,
                Format: 0,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 0,
                    Quality: 0,
                },
                Usage: 0,
                BindFlags: 0,
                CPUAccessFlags: 0,
                MiscFlags: 0,
            };
            get_desc(src_tex_raw, &mut src_desc);

            let copy_w = (dst_w.min(src_desc.Width)) & !1;
            let copy_h = (dst_h.min(src_desc.Height)) & !1;
            if copy_w == 0 || copy_h == 0 {
                return;
            }
            let src_box = D3D11_BOX {
                left: 0,
                top: 0,
                front: 0,
                right: copy_w,
                bottom: copy_h,
                back: 1,
            };
            type CopySubFn = unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                UINT,
                UINT,
                UINT,
                UINT,
                *mut c_void,
                UINT,
                *const D3D11_BOX,
            );
            let f: CopySubFn = std::mem::transmute(self.context.vfn(46));
            f(
                self.context.raw(),
                dst_tex.raw(),
                0,
                0,
                0,
                0,
                src_tex_raw,
                src_subres,
                &src_box,
            );
        }
    }

    fn upload_nv12_cpu_frame(
        &self,
        surface: &mut VideoSurface,
        data: *const u8,
        cur_len: u32,
        src_stride: u32,
    ) {
        let VideoSurface::Nv12 {
            tex,
            staging,
            width,
            height,
            ..
        } = surface
        else {
            return;
        };
        let ew = *width;
        let eh = *height;
        if cur_len < ew.saturating_mul(eh) * 3 / 2 {
            return;
        }
        if staging.is_none() {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: ew,
                Height: eh,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_WRITE,
                MiscFlags: 0,
            };
            let mut stg_raw = ptr::null_mut();
            unsafe {
                type CreateTexFn = unsafe extern "system" fn(
                    *mut c_void,
                    *const D3D11_TEXTURE2D_DESC,
                    *const c_void,
                    *mut *mut c_void,
                ) -> i32;
                let f: CreateTexFn = std::mem::transmute(self.device.vfn(5));
                if f(self.device.raw(), &desc, ptr::null(), &mut stg_raw) == 0 && !stg_raw.is_null()
                {
                    *staging = Some(ComPtr(stg_raw as *mut _));
                }
            }
        }
        let Some(stg) = staging.as_ref() else {
            return;
        };
        unsafe {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE {
                pData: ptr::null_mut(),
                RowPitch: 0,
                DepthPitch: 0,
            };
            type MapFn = unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                UINT,
                i32,
                UINT,
                *mut D3D11_MAPPED_SUBRESOURCE,
            ) -> i32;
            let map_fn: MapFn = std::mem::transmute(self.context.vfn(14));
            if map_fn(
                self.context.raw(),
                stg.raw(),
                0,
                D3D11_MAP_WRITE,
                0,
                &mut mapped,
            ) != 0
                || mapped.pData.is_null()
            {
                return;
            }
            let total_rows = (eh + eh / 2) as usize;
            let src_pitch = src_stride.max(ew) as usize;
            let dst_pitch = mapped.RowPitch as usize;
            let copy_bytes = ew as usize;
            if (cur_len as usize) >= total_rows * src_pitch && dst_pitch >= copy_bytes {
                let dst_base = mapped.pData as *mut u8;
                for row in 0..total_rows {
                    ptr::copy_nonoverlapping(
                        data.add(row * src_pitch),
                        dst_base.add(row * dst_pitch),
                        copy_bytes,
                    );
                }
            }
            type UnmapFn = unsafe extern "system" fn(*mut c_void, *mut c_void, UINT);
            let unmap_fn: UnmapFn = std::mem::transmute(self.context.vfn(15));
            unmap_fn(self.context.raw(), stg.raw(), 0);

            type CopyResFn = unsafe extern "system" fn(*mut c_void, *mut c_void, *mut c_void);
            let copy_fn: CopyResFn = std::mem::transmute(self.context.vfn(47));
            copy_fn(self.context.raw(), tex.raw(), stg.raw());
        }
    }

    fn upload_video_frame(&self, tex: &ComPtr, data: *const u8, stride: u32) {
        unsafe {
            type UpdateFn = unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                UINT,
                *const c_void,
                *const c_void,
                UINT,
                UINT,
            );
            let f: UpdateFn = std::mem::transmute(self.context.vfn(48));
            f(
                self.context.raw(),
                tex.raw(),
                0,
                ptr::null(),
                data as *const c_void,
                stride,
                0,
            );
        }
    }

    fn render_frame(
        &self,
        params: &ShaderParams,
        video: Option<&VideoSurface>,
        sync_interval: UINT,
    ) {
        unsafe {
            // Update cbuffer
            let mut mapped = D3D11_MAPPED_SUBRESOURCE {
                pData: ptr::null_mut(),
                RowPitch: 0,
                DepthPitch: 0,
            };
            type MapFn = unsafe extern "system" fn(
                *mut c_void,
                *mut c_void,
                UINT,
                i32,
                UINT,
                *mut D3D11_MAPPED_SUBRESOURCE,
            ) -> i32;
            let map_fn: MapFn = std::mem::transmute(self.context.vfn(14));
            if map_fn(
                self.context.raw(),
                self.cbuffer.raw(),
                0,
                D3D11_MAP_WRITE_DISCARD,
                0,
                &mut mapped,
            ) == 0
                && !mapped.pData.is_null()
            {
                ptr::copy_nonoverlapping(params, mapped.pData as *mut ShaderParams, 1);
                type UnmapFn = unsafe extern "system" fn(*mut c_void, *mut c_void, UINT);
                let unmap_fn: UnmapFn = std::mem::transmute(self.context.vfn(15));
                unmap_fn(self.context.raw(), self.cbuffer.raw(), 0);
            }

            let rtv_ptr = self.rtv.raw();
            type OmSetRtvFn =
                unsafe extern "system" fn(*mut c_void, UINT, *const *mut c_void, *mut c_void);
            let om_fn: OmSetRtvFn = std::mem::transmute(self.context.vfn(33));
            om_fn(self.context.raw(), 1, &rtv_ptr, ptr::null_mut());

            let vp = D3D11_VIEWPORT {
                TopLeftX: 0.0,
                TopLeftY: 0.0,
                Width: self.width as f32,
                Height: self.height as f32,
                MinDepth: 0.0,
                MaxDepth: 1.0,
            };
            type RsSetVpFn = unsafe extern "system" fn(*mut c_void, UINT, *const D3D11_VIEWPORT);
            let vp_fn: RsSetVpFn = std::mem::transmute(self.context.vfn(44));
            vp_fn(self.context.raw(), 1, &vp);

            type IaTopoFn = unsafe extern "system" fn(*mut c_void, i32);
            let topo_fn: IaTopoFn = std::mem::transmute(self.context.vfn(24));
            topo_fn(self.context.raw(), D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);

            type SetVsFn =
                unsafe extern "system" fn(*mut c_void, *mut c_void, *const *mut c_void, UINT);
            let vs_fn: SetVsFn = std::mem::transmute(self.context.vfn(11));
            vs_fn(self.context.raw(), self.vs.raw(), ptr::null(), 0);

            let ps_ptr = match video {
                Some(VideoSurface::Nv12 { .. }) => self.video_nv12_ps.raw(),
                Some(VideoSurface::Rgba { .. }) => self.video_ps.raw(),
                None => match self.active_ps {
                    Some(ref ps) => ps.raw(),
                    None => return,
                },
            };

            type SetPsFn =
                unsafe extern "system" fn(*mut c_void, *mut c_void, *const *mut c_void, UINT);
            let ps_fn: SetPsFn = std::mem::transmute(self.context.vfn(9));
            ps_fn(self.context.raw(), ps_ptr, ptr::null(), 0);

            let cb_ptr = self.cbuffer.raw();
            type PsSetCbFn = unsafe extern "system" fn(*mut c_void, UINT, UINT, *const *mut c_void);
            let cb_fn: PsSetCbFn = std::mem::transmute(self.context.vfn(16));
            cb_fn(self.context.raw(), 0, 1, &cb_ptr);

            if let Some(surface) = video {
                type PsSetSrvFn =
                    unsafe extern "system" fn(*mut c_void, UINT, UINT, *const *mut c_void);
                let srv_fn: PsSetSrvFn = std::mem::transmute(self.context.vfn(8));
                match surface {
                    VideoSurface::Nv12 { srv_y, srv_uv, .. } => {
                        let srvs = [srv_y.raw(), srv_uv.raw()];
                        srv_fn(self.context.raw(), 0, 2, srvs.as_ptr());
                    }
                    VideoSurface::Rgba { srv, .. } => {
                        let srv_ptr = srv.raw();
                        srv_fn(self.context.raw(), 0, 1, &srv_ptr);
                    }
                }

                let samp_ptr = self.sampler.raw();
                type PsSetSampFn =
                    unsafe extern "system" fn(*mut c_void, UINT, UINT, *const *mut c_void);
                let samp_fn: PsSetSampFn = std::mem::transmute(self.context.vfn(10));
                samp_fn(self.context.raw(), 0, 1, &samp_ptr);
            }

            type DrawFn = unsafe extern "system" fn(*mut c_void, UINT, UINT);
            let draw_fn: DrawFn = std::mem::transmute(self.context.vfn(13));
            draw_fn(self.context.raw(), 3, 0);

            type PresentFn = unsafe extern "system" fn(*mut c_void, UINT, UINT) -> i32;
            let pres_fn: PresentFn = std::mem::transmute(self.swapchain.vfn(8));
            pres_fn(self.swapchain.raw(), sync_interval, 0);
        }
    }
}

fn compile_hlsl(source: &str, target: &str) -> Result<ComPtr, String> {
    let mut target_z = target.as_bytes().to_vec();
    target_z.push(0);
    let mut code_raw = ptr::null_mut();
    let mut err_raw = ptr::null_mut();
    let hr = unsafe {
        D3DCompile(
            source.as_ptr(),
            source.len(),
            c"wallpaper.hlsl".as_ptr() as *const u8,
            ptr::null(),
            ptr::null(),
            c"main".as_ptr() as *const u8,
            target_z.as_ptr(),
            1 << 15, // D3DCOMPILE_OPTIMIZATION_LEVEL3
            0,
            &mut code_raw,
            &mut err_raw,
        )
    };
    if hr == 0 && !code_raw.is_null() {
        if !err_raw.is_null() {
            drop(ComPtr(err_raw as *mut _));
        }
        Ok(ComPtr(code_raw as *mut _))
    } else {
        let mut msg = format!("D3DCompile failed (0x{:08X})", hr as u32);
        if !err_raw.is_null() {
            let err_blob = ComPtr(err_raw as *mut _);
            unsafe {
                type PtrFn = unsafe extern "system" fn(*mut c_void) -> *const u8;
                type SizeFn = unsafe extern "system" fn(*mut c_void) -> usize;
                let pf: PtrFn = std::mem::transmute(err_blob.vfn(3));
                let sf: SizeFn = std::mem::transmute(err_blob.vfn(4));
                let p = pf(err_blob.raw());
                let sz = sf(err_blob.raw());
                if !p.is_null() && sz > 0 {
                    let s = std::slice::from_raw_parts(p, sz);
                    msg = String::from_utf8_lossy(s).to_string();
                }
            }
        }
        Err(msg)
    }
}

fn create_vertex_shader(device: &ComPtr, blob: &ComPtr) -> Option<ComPtr> {
    unsafe {
        type PtrFn = unsafe extern "system" fn(*mut c_void) -> *const c_void;
        type SizeFn = unsafe extern "system" fn(*mut c_void) -> usize;
        let pf: PtrFn = std::mem::transmute(blob.vfn(3));
        let sf: SizeFn = std::mem::transmute(blob.vfn(4));
        let mut vs_raw = ptr::null_mut();
        type CreateVsFn = unsafe extern "system" fn(
            *mut c_void,
            *const c_void,
            usize,
            *mut c_void,
            *mut *mut c_void,
        ) -> i32;
        let cv: CreateVsFn = std::mem::transmute(device.vfn(12));
        if cv(
            device.raw(),
            pf(blob.raw()),
            sf(blob.raw()),
            ptr::null_mut(),
            &mut vs_raw,
        ) == 0
            && !vs_raw.is_null()
        {
            Some(ComPtr(vs_raw as *mut _))
        } else {
            None
        }
    }
}

fn create_pixel_shader(device: &ComPtr, blob: &ComPtr) -> Option<ComPtr> {
    unsafe {
        type PtrFn = unsafe extern "system" fn(*mut c_void) -> *const c_void;
        type SizeFn = unsafe extern "system" fn(*mut c_void) -> usize;
        let pf: PtrFn = std::mem::transmute(blob.vfn(3));
        let sf: SizeFn = std::mem::transmute(blob.vfn(4));
        let mut ps_raw = ptr::null_mut();
        type CreatePsFn = unsafe extern "system" fn(
            *mut c_void,
            *const c_void,
            usize,
            *mut c_void,
            *mut *mut c_void,
        ) -> i32;
        let cp: CreatePsFn = std::mem::transmute(device.vfn(15));
        if cp(
            device.raw(),
            pf(blob.raw()),
            sf(blob.raw()),
            ptr::null_mut(),
            &mut ps_raw,
        ) == 0
            && !ps_raw.is_null()
        {
            Some(ComPtr(ps_raw as *mut _))
        } else {
            None
        }
    }
}

// --- Media Foundation Video Decoder ---

struct VideoDecoder {
    reader: ComPtr,
    pub width: u32,
    pub height: u32,
    pub is_nv12: bool,
    pub start_wall: Instant,
    pub first_pts_100ns: Option<i64>,
}

impl VideoDecoder {
    fn open(path: &Path, dxgi_mgr: Option<&ComPtr>) -> Option<Self> {
        Self::open_with_mgr(path, dxgi_mgr)
            .or_else(|| dxgi_mgr.and_then(|_| Self::open_with_mgr(path, None)))
    }

    fn open_with_mgr(path: &Path, dxgi_mgr: Option<&ComPtr>) -> Option<Self> {
        let mut attrs_raw = ptr::null_mut();
        let attr_cap = if dxgi_mgr.is_some() { 3 } else { 2 };
        if unsafe { MFCreateAttributes(&mut attrs_raw, attr_cap) } != 0 || attrs_raw.is_null() {
            return None;
        }
        let attrs = ComPtr(attrs_raw as *mut _);
        unsafe {
            // IMFAttributes::SetUINT32 is slot 21
            type SetU32Fn = unsafe extern "system" fn(*mut c_void, *const GUID, u32) -> i32;
            let set_u32: SetU32Fn = std::mem::transmute(attrs.vfn(21));
            set_u32(attrs.raw(), &MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);

            if let Some(mgr) = dxgi_mgr {
                // IMFAttributes::SetUnknown is slot 27 (cannot be combined with MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING)
                type SetUnkFn =
                    unsafe extern "system" fn(*mut c_void, *const GUID, *mut c_void) -> i32;
                let set_unk: SetUnkFn = std::mem::transmute(attrs.vfn(27));
                set_unk(attrs.raw(), &MF_SOURCE_READER_D3D_MANAGER, mgr.raw());
            } else {
                set_u32(attrs.raw(), &MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
            }
        }

        let wide_url = to_wide(&path.to_string_lossy());
        let mut reader_raw = ptr::null_mut();
        if unsafe { MFCreateSourceReaderFromURL(wide_url.as_ptr(), attrs.raw(), &mut reader_raw) }
            != 0
            || reader_raw.is_null()
        {
            return None;
        }
        let reader = ComPtr(reader_raw as *mut _);

        // Deselect all streams, then select first video stream
        unsafe {
            type SetSelFn = unsafe extern "system" fn(*mut c_void, DWORD, BOOL) -> i32;
            let sel: SetSelFn = std::mem::transmute(reader.vfn(4));
            sel(reader.raw(), MF_SOURCE_READER_ALL_STREAMS, FALSE);
            if sel(reader.raw(), MF_SOURCE_READER_FIRST_VIDEO_STREAM, TRUE) != 0 {
                return None;
            }
        }

        // Prefer GPU NV12 output (zero-copy DXVA path), fall back to RGB32 if unsupported.
        let mut mt_raw = ptr::null_mut();
        if unsafe { MFCreateMediaType(&mut mt_raw) } != 0 || mt_raw.is_null() {
            return None;
        }
        let mt = ComPtr(mt_raw as *mut _);
        let is_nv12 = unsafe {
            type SetGuidFn =
                unsafe extern "system" fn(*mut c_void, *const GUID, *const GUID) -> i32;
            let set_guid: SetGuidFn = std::mem::transmute(mt.vfn(24));
            set_guid(mt.raw(), &MF_MT_MAJOR_TYPE, &MF_MEDIA_TYPE_VIDEO);
            set_guid(mt.raw(), &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_NV12);

            type SetMtFn =
                unsafe extern "system" fn(*mut c_void, DWORD, *mut DWORD, *mut c_void) -> i32;
            let set_mt: SetMtFn = std::mem::transmute(reader.vfn(7));
            if set_mt(
                reader.raw(),
                MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                ptr::null_mut(),
                mt.raw(),
            ) == 0
            {
                true
            } else {
                set_guid(mt.raw(), &MF_MT_SUBTYPE, &MF_VIDEO_FORMAT_RGB32);
                if set_mt(
                    reader.raw(),
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                    ptr::null_mut(),
                    mt.raw(),
                ) != 0
                {
                    return None;
                }
                false
            }
        };

        // Read resolved frame dimensions
        let mut cur_mt_raw = ptr::null_mut();
        unsafe {
            // IMFSourceReader::GetCurrentMediaType is slot 6
            type GetMtFn = unsafe extern "system" fn(*mut c_void, DWORD, *mut *mut c_void) -> i32;
            let get_mt: GetMtFn = std::mem::transmute(reader.vfn(6));
            if get_mt(
                reader.raw(),
                MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                &mut cur_mt_raw,
            ) != 0
                || cur_mt_raw.is_null()
            {
                return None;
            }
        }
        let cur_mt = ComPtr(cur_mt_raw as *mut _);
        let mut frame_size = 0u64;
        unsafe {
            // IMFAttributes::GetUINT64 is slot 8
            type GetU64Fn = unsafe extern "system" fn(*mut c_void, *const GUID, *mut u64) -> i32;
            let get_u64: GetU64Fn = std::mem::transmute(cur_mt.vfn(8));
            if get_u64(cur_mt.raw(), &MF_MT_FRAME_SIZE, &mut frame_size) != 0 {
                return None;
            }
        }
        let width = (frame_size >> 32) as u32;
        let height = (frame_size & 0xFFFF_FFFF) as u32;
        if width == 0 || height == 0 {
            return None;
        }

        Some(Self {
            reader,
            width,
            height,
            is_nv12,
            start_wall: Instant::now(),
            first_pts_100ns: None,
        })
    }

    fn read_next_frame(
        &mut self,
        renderer: &D3DRenderer,
        surface: &mut VideoSurface,
        skip_upload: bool,
    ) -> Option<i64> {
        unsafe {
            type ReadSampleFn = unsafe extern "system" fn(
                *mut c_void,
                DWORD,
                DWORD,
                *mut DWORD,
                *mut DWORD,
                *mut i64,
                *mut *mut c_void,
            ) -> i32;
            let read_fn: ReadSampleFn = std::mem::transmute(self.reader.vfn(9));

            for _ in 0..4 {
                let mut stream_idx = 0u32;
                let mut flags = 0u32;
                let mut ts = 0i64;
                let mut sample_raw = ptr::null_mut();

                if read_fn(
                    self.reader.raw(),
                    MF_SOURCE_READER_FIRST_VIDEO_STREAM,
                    0,
                    &mut stream_idx,
                    &mut flags,
                    &mut ts,
                    &mut sample_raw,
                ) != 0
                {
                    return None;
                }

                if (flags & MF_SOURCE_READERF_ENDOFSTREAM) != 0 {
                    // Loop back to 0
                    type SetPosFn = unsafe extern "system" fn(
                        *mut c_void,
                        *const GUID,
                        *const PROPVARIANT_I64,
                    ) -> i32;
                    let pos_fn: SetPosFn = std::mem::transmute(self.reader.vfn(8));
                    let pv = PROPVARIANT_I64 {
                        vt: 20, // VT_I8
                        wReserved1: 0,
                        wReserved2: 0,
                        wReserved3: 0,
                        hVal: 0,
                        _pad: [0; 8],
                    };
                    pos_fn(self.reader.raw(), &GUID_NULL, &pv);
                    self.first_pts_100ns = None;
                    self.start_wall = Instant::now();
                    if !sample_raw.is_null() {
                        drop(ComPtr(sample_raw as *mut _));
                    }
                    continue;
                }

                if sample_raw.is_null() {
                    continue;
                }
                let sample = ComPtr(sample_raw as *mut _);

                if !skip_upload {
                    match surface {
                        VideoSurface::Nv12 {
                            tex,
                            width: surf_w,
                            height: surf_h,
                            ..
                        } => {
                            // Try zero-copy DXVA IMFDXGIBuffer first via GetBufferByIndex(0) (slot 40).
                            type GetBufFn = unsafe extern "system" fn(
                                *mut c_void,
                                DWORD,
                                *mut *mut c_void,
                            )
                                -> i32;
                            let get_buf: GetBufFn = std::mem::transmute(sample.vfn(40));
                            let mut idx_buf_raw = ptr::null_mut();
                            let mut copied_dxgi = false;
                            if get_buf(sample.raw(), 0, &mut idx_buf_raw) == 0
                                && !idx_buf_raw.is_null()
                            {
                                let idx_buf = ComPtr(idx_buf_raw as *mut _);
                                if let Some(dxgi_buf) = idx_buf.qi(&IID_IMFDXGI_BUFFER) {
                                    type GetResFn = unsafe extern "system" fn(
                                        *mut c_void,
                                        *const GUID,
                                        *mut *mut c_void,
                                    )
                                        -> i32;
                                    type GetSubIdxFn =
                                        unsafe extern "system" fn(*mut c_void, *mut UINT) -> i32;
                                    let get_res: GetResFn = std::mem::transmute(dxgi_buf.vfn(3));
                                    let get_sub: GetSubIdxFn = std::mem::transmute(dxgi_buf.vfn(4));
                                    let mut src_tex_raw = ptr::null_mut();
                                    let mut sub_idx = 0u32;
                                    if get_res(
                                        dxgi_buf.raw(),
                                        &IID_ID3D11_TEXTURE2D,
                                        &mut src_tex_raw,
                                    ) == 0
                                        && !src_tex_raw.is_null()
                                        && get_sub(dxgi_buf.raw(), &mut sub_idx) == 0
                                    {
                                        let src_tex = ComPtr(src_tex_raw as *mut _);
                                        renderer.copy_dxgi_video_frame(
                                            tex,
                                            *surf_w,
                                            *surf_h,
                                            src_tex.raw(),
                                            sub_idx,
                                        );
                                        copied_dxgi = true;
                                    }
                                }
                            }
                            if !copied_dxgi {
                                type ConvBufFn =
                                    unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
                                let conv_fn: ConvBufFn = std::mem::transmute(sample.vfn(41));
                                let mut buf_raw = ptr::null_mut();
                                if conv_fn(sample.raw(), &mut buf_raw) == 0 && !buf_raw.is_null() {
                                    let buf = ComPtr(buf_raw as *mut _);
                                    type LockFn = unsafe extern "system" fn(
                                        *mut c_void,
                                        *mut *mut u8,
                                        *mut DWORD,
                                        *mut DWORD,
                                    )
                                        -> i32;
                                    type UnlockFn = unsafe extern "system" fn(*mut c_void) -> i32;
                                    let lock_fn: LockFn = std::mem::transmute(buf.vfn(3));
                                    let unlock_fn: UnlockFn = std::mem::transmute(buf.vfn(4));
                                    let mut data_ptr = ptr::null_mut();
                                    let mut max_len = 0u32;
                                    let mut cur_len = 0u32;
                                    if lock_fn(buf.raw(), &mut data_ptr, &mut max_len, &mut cur_len)
                                        == 0
                                        && !data_ptr.is_null()
                                    {
                                        let w = self.width;
                                        let h = self.height;
                                        let stride = if h > 0 {
                                            let rows = (h + h / 2).max(1);
                                            if cur_len.is_multiple_of(rows) {
                                                (cur_len / rows).max(w)
                                            } else {
                                                w
                                            }
                                        } else {
                                            w
                                        };
                                        renderer.upload_nv12_cpu_frame(
                                            surface, data_ptr, cur_len, stride,
                                        );
                                        unlock_fn(buf.raw());
                                    }
                                }
                            }
                        }
                        VideoSurface::Rgba { tex, .. } => {
                            type ConvBufFn =
                                unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32;
                            let conv_fn: ConvBufFn = std::mem::transmute(sample.vfn(41));
                            let mut buf_raw = ptr::null_mut();
                            if conv_fn(sample.raw(), &mut buf_raw) != 0 || buf_raw.is_null() {
                                return None;
                            }
                            let buf = ComPtr(buf_raw as *mut _);

                            type LockFn = unsafe extern "system" fn(
                                *mut c_void,
                                *mut *mut u8,
                                *mut DWORD,
                                *mut DWORD,
                            )
                                -> i32;
                            type UnlockFn = unsafe extern "system" fn(*mut c_void) -> i32;
                            let lock_fn: LockFn = std::mem::transmute(buf.vfn(3));
                            let unlock_fn: UnlockFn = std::mem::transmute(buf.vfn(4));

                            let mut data_ptr = ptr::null_mut();
                            let mut max_len = 0u32;
                            let mut cur_len = 0u32;
                            if lock_fn(buf.raw(), &mut data_ptr, &mut max_len, &mut cur_len) == 0
                                && !data_ptr.is_null()
                            {
                                let expected = self.width * self.height * 4;
                                if cur_len >= expected && self.height > 0 {
                                    let row_stride = if cur_len.is_multiple_of(self.height) {
                                        cur_len / self.height
                                    } else {
                                        self.width * 4
                                    };
                                    renderer.upload_video_frame(tex, data_ptr, row_stride);
                                }
                                unlock_fn(buf.raw());
                            }
                        }
                    }
                }

                let first = *self.first_pts_100ns.get_or_insert(ts);
                return Some((ts - first).max(0));
            }
            None
        }
    }
}

// --- Wallpaper Worker Thread ---

const WALLPAPER_CLASS: &str = "FastMeterWallpaperClass";

fn wallpaper_thread_main(
    hinstance: HINSTANCE,
    dir: PathBuf,
    shared_cfg: Arc<Mutex<(WallpaperConfig, bool, u64)>>,
    shared_telemetry: Arc<Mutex<SharedTelemetryForWallpaper>>,
    last_pause_reason: Arc<AtomicU32>,
    last_error: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
) {
    let ro_hr = unsafe { RoInitialize(1) };
    let ro_ok = ro_hr == 0 || ro_hr == 1;
    let mf_ok = unsafe { MFStartup(MF_VERSION, 0) } == 0;

    let cls_wide = to_wide(WALLPAPER_CLASS);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as UINT,
        style: 0,
        lpfnWndProc: wallpaper_wnd_proc,
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinstance,
        hIcon: 0,
        hCursor: 0,
        hbrBackground: 0,
        lpszMenuName: ptr::null(),
        lpszClassName: cls_wide.as_ptr(),
        hIconSm: 0,
    };
    unsafe { RegisterClassExW(&wc) };

    let mut host = probe_desktop_host();
    let title = to_wide("FastMeter Live Wallpaper");
    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED
                | WS_EX_NOREDIRECTIONBITMAP
                | WS_EX_TRANSPARENT
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE,
            cls_wide.as_ptr(),
            title.as_ptr(),
            WS_POPUP,
            0,
            0,
            host.width,
            host.height,
            0,
            0,
            hinstance,
            ptr::null(),
        )
    };

    if hwnd == 0 {
        if mf_ok {
            unsafe { MFShutdown() };
        }
        if ro_ok {
            unsafe { RoUninitialize() };
        }
        return;
    }

    let Some(mut renderer) = D3DRenderer::new(hwnd, host.width as u32, host.height as u32) else {
        if let Ok(mut g) = last_error.lock() {
            *g = Some(String::from("D3D11 / DirectComposition init failed"));
        }
        unsafe { DestroyWindow(hwnd) };
        if mf_ok {
            unsafe { MFShutdown() };
        }
        if ro_ok {
            unsafe { RoUninitialize() };
        }
        return;
    };

    attach_wallpaper_window(hwnd, &host);

    let mut seen_gen = 0u64;
    let mut cfg = WallpaperConfig::default();
    let mut user_paused = false;
    let mut active_video: Option<(VideoDecoder, VideoSurface)> = None;
    let mut is_shader = false;
    let mut visible = true;
    let refresh_hz = query_display_refresh_hz();
    let mut shader_time = 0.0f64;
    let mut last_frame_instant = Instant::now();
    let mut cpu_smooth = 0.0f32;
    let mut playing_smooth = 0.0f32;
    let mut smooth_mx = 0.5f32;
    let mut smooth_my = 0.5f32;
    let mut on_battery = false;
    let wait_timer = HighResTimer::new();
    let mut was_paused = false;
    let mut last_video_pts_100ns: Option<i64> = None;
    let mut last_video_render = Instant::now() - Duration::from_secs(1);
    let mut last_pause_check = Instant::now() - Duration::from_secs(1);
    let mut pause_reason = PauseReason::None;

    while !stop.load(Ordering::Relaxed) {
        pump_wallpaper_messages();

        // Read pause and settings every pass, but reload only on a new generation.
        // The lock is released before any slow work.
        let mut reload = false;
        if let Ok(g) = shared_cfg.lock() {
            if g.1 != user_paused || g.0 != cfg {
                user_paused = g.1;
                if g.0 != cfg {
                    cfg = g.0.clone();
                }
                // Apply now instead of waiting for the next 400 ms pause check.
                last_pause_check = Instant::now() - Duration::from_secs(1);
            }
            if g.2 != seen_gen {
                seen_gen = g.2;
                reload = true;
            }
        }
        if reload {
            active_video = None;
            is_shader = false;
            last_video_pts_100ns = None;

            if !cfg.enabled {
                if visible {
                    unsafe { ShowWindow(hwnd, SW_HIDE) };
                    restore_desktop_wallpaper();
                    visible = false;
                }
            } else {
                if !visible {
                    host = probe_desktop_host();
                    attach_wallpaper_window(hwnd, &host);
                    unsafe { ShowWindow(hwnd, SW_SHOWNA) };
                    visible = true;
                }
                let path = dir.join(&cfg.active);
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if ext == "hlsl" {
                    match std::fs::read_to_string(&path) {
                        Ok(src) => match renderer.load_shader_source(&src) {
                            Ok(()) => {
                                is_shader = true;
                                if let Ok(mut g) = last_error.lock() {
                                    *g = None;
                                }
                            }
                            Err(e) => {
                                if let Ok(mut g) = last_error.lock() {
                                    *g =
                                        Some(format!("Shader compile error ({}): {e}", cfg.active));
                                }
                            }
                        },
                        Err(e) => {
                            if let Ok(mut g) = last_error.lock() {
                                *g = Some(format!("Missing shader {}: {e}", cfg.active));
                            }
                        }
                    }
                } else if let Some(dec) = VideoDecoder::open(&path, renderer.dxgi_mgr.as_ref()) {
                    if let Some(surface) =
                        renderer.create_video_surface(dec.width, dec.height, dec.is_nv12)
                    {
                        active_video = Some((dec, surface));
                        if let Ok(mut g) = last_error.lock() {
                            *g = None;
                        }
                    } else if let Ok(mut g) = last_error.lock() {
                        *g = Some(format!("GPU texture allocation failed for {}", cfg.active));
                    }
                } else if let Ok(mut g) = last_error.lock() {
                    *g = Some(format!("Could not open video {}", cfg.active));
                }
            }
            last_frame_instant = Instant::now();
        }

        if !cfg.enabled {
            last_pause_reason.store(1, Ordering::Relaxed);
            wait_timer.sleep_pumping(Duration::from_millis(180));
            continue;
        }

        if last_pause_check.elapsed() >= Duration::from_millis(400) {
            pause_reason =
                check_pause_reason(user_paused, cfg.pause_on_fullscreen, cfg.pause_on_battery);
            let mut pwr = SYSTEM_POWER_STATUS::default();
            on_battery = unsafe { GetSystemPowerStatus(&mut pwr) } != 0
                && (pwr.BatteryFlag & 128) == 0
                && pwr.ACLineStatus == 0;
            last_pause_check = Instant::now();
            let code = match pause_reason {
                PauseReason::None => 0,
                PauseReason::UserPaused => 1,
                PauseReason::FullscreenApp => 2,
                PauseReason::OnBattery => 3,
            };
            last_pause_reason.store(code, Ordering::Relaxed);
        }

        if pause_reason != PauseReason::None {
            was_paused = true;
            wait_timer.sleep_pumping(Duration::from_millis(180));
            last_frame_instant = Instant::now();
            continue;
        }
        if was_paused {
            was_paused = false;
            if let (Some((dec, _)), Some(last_pts)) = (&mut active_video, last_video_pts_100ns) {
                dec.start_wall = Instant::now() - Duration::from_nanos((last_pts as u64) * 100);
            }
        }

        let now_inst = Instant::now();
        let dt = now_inst
            .duration_since(last_frame_instant)
            .as_secs_f64()
            .clamp(0.0, 0.05);
        last_frame_instant = now_inst;

        // Gather mouse + smoothed telemetry
        let mut cursor = POINT::default();
        unsafe { GetCursorPos(&mut cursor) };
        let target_mx = (cursor.x as f32 / (host.width as f32)).clamp(0.0, 1.0);
        let target_my = (cursor.y as f32 / (host.height as f32)).clamp(0.0, 1.0);
        let lerp_f = (dt as f32 * 10.0).clamp(0.02, 0.35);
        smooth_mx += (target_mx - smooth_mx) * lerp_f;
        smooth_my += (target_my - smooth_my) * lerp_f;

        let (cpu_norm, is_playing) = shared_telemetry
            .lock()
            .map(|t| (t.cpu_norm, t.is_playing))
            .unwrap_or((0.0, false));
        cpu_smooth += (cpu_norm - cpu_smooth) * 0.08;
        let play_target = if is_playing { 1.0f32 } else { 0.0f32 };
        playing_smooth += (play_target - playing_smooth) * 0.08;

        // Monotonic phase integration — never jumps backward when CPU/media changes!
        shader_time += dt * (1.0 + (cpu_smooth as f64) * 0.25 + (playing_smooth as f64) * 0.22);

        if let Some((ref mut dec, ref mut surface)) = active_video {
            let eff_cap_fps: Option<u32> = if on_battery && cfg.throttle_on_battery {
                Some(15)
            } else if cfg.target_fps > 0 && cfg.target_fps < refresh_hz {
                Some(cfg.target_fps)
            } else {
                None
            };
            let min_render_gap = eff_cap_fps
                .map(|fps| Duration::from_nanos(1_000_000_000 / u64::from(fps.max(1))))
                .unwrap_or(Duration::ZERO);
            let skip_render = !min_render_gap.is_zero()
                && last_video_pts_100ns.is_some()
                && last_video_render.elapsed() + Duration::from_millis(2) < min_render_gap;

            let pts_100ns = dec.read_next_frame(&renderer, surface, skip_render);
            if let Some(pts) = pts_100ns {
                last_video_pts_100ns = Some(pts);
                if !skip_render {
                    let params = ShaderParams {
                        res_x: host.width as f32,
                        res_y: host.height as f32,
                        mouse_x: smooth_mx,
                        mouse_y: smooth_my,
                        time: shader_time as f32,
                        cpu: cpu_smooth,
                        playing: playing_smooth,
                        aspect: (host.width as f32) / (host.height as f32).max(1.0),
                        vid_w: dec.width as f32,
                        vid_h: dec.height as f32,
                        _pad0: 0.0,
                        _pad1: 0.0,
                    };
                    // DirectComposition is always composited on DWM VSync; PTS sleep paces frames cleanly.
                    renderer.render_frame(&params, Some(surface), 0);
                    last_video_render = Instant::now();
                }

                let target_elapsed = Duration::from_nanos((pts as u64) * 100);
                let wall_elapsed = dec.start_wall.elapsed();
                if target_elapsed > wall_elapsed + Duration::from_millis(1) {
                    let wait = (target_elapsed - wall_elapsed).min(Duration::from_millis(100));
                    wait_timer.sleep_pumping(wait);
                } else if wall_elapsed > target_elapsed + Duration::from_millis(80) {
                    // Re-anchor instead of running a zero-sleep catch-up loop after stalls/sleep.
                    dec.start_wall = Instant::now() - target_elapsed;
                    wait_timer.sleep_pumping(Duration::from_millis(4));
                }
            } else {
                wait_timer.sleep_pumping(Duration::from_millis(16));
            }
        } else if is_shader {
            let sync_interval: UINT = if on_battery && cfg.throttle_on_battery {
                (refresh_hz / 28).clamp(2, 4)
            } else if cfg.target_fps == 0 || cfg.target_fps >= refresh_hz {
                1
            } else {
                (refresh_hz / cfg.target_fps).clamp(1, 4)
            };

            let params = ShaderParams {
                res_x: host.width as f32,
                res_y: host.height as f32,
                mouse_x: smooth_mx,
                mouse_y: smooth_my,
                time: shader_time as f32,
                cpu: cpu_smooth,
                playing: playing_smooth,
                aspect: (host.width as f32) / (host.height as f32).max(1.0),
                vid_w: 0.0,
                vid_h: 0.0,
                _pad0: 0.0,
                _pad1: 0.0,
            };
            // Pure DXGI VSync pacing — zero sleep() jitter!
            renderer.render_frame(&params, None, sync_interval);
        } else {
            wait_timer.sleep_pumping(Duration::from_millis(180));
        }
    }

    drop(wait_timer);
    drop(active_video);
    drop(renderer);
    unsafe {
        DestroyWindow(hwnd);
        if mf_ok {
            MFShutdown();
        }
        if ro_ok {
            RoUninitialize();
        }
    }
    if cfg.enabled {
        restore_desktop_wallpaper();
    }
}

fn query_display_refresh_hz() -> UINT {
    let mut dm = DEVMODEW::default();
    if unsafe { EnumDisplaySettingsW(ptr::null(), u32::MAX, &mut dm) } != 0
        && dm.dmDisplayFrequency >= 30
        && dm.dmDisplayFrequency <= 500
    {
        dm.dmDisplayFrequency
    } else {
        60
    }
}

unsafe extern "system" fn wallpaper_wnd_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

// --- Built-in HLSL Shaders ---

const FULLSCREEN_VS: &str = r#"
struct VSOut {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};
VSOut main(uint id : SV_VertexID) {
    VSOut o;
    float2 uv = float2((id << 1) & 2, id & 2);
    o.uv = uv;
    o.pos = float4(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
    return o;
}
"#;

const VIDEO_COVER_PS: &str = r#"
cbuffer Params : register(b0) {
    float2 uResolution;
    float2 uMouse;
    float uTime;
    float uCpu;
    float uPlaying;
    float uAspect;
    float uVidW;
    float uVidH;
    float2 _pad;
};
Texture2D uTex : register(t0);
SamplerState uSamp : register(s0);

float4 main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_TARGET {
    float vidAspect = max(uVidW, 1.0) / max(uVidH, 1.0);
    float2 suv = uv;
    if (uAspect > vidAspect) {
        float scale = vidAspect / uAspect;
        suv.y = (uv.y - 0.5) * scale + 0.5;
    } else {
        float scale = uAspect / vidAspect;
        suv.x = (uv.x - 0.5) * scale + 0.5;
    }
    return float4(uTex.Sample(uSamp, suv).rgb, 1.0);
}
"#;

const VIDEO_NV12_PS: &str = r#"
cbuffer Params : register(b0) {
    float2 uResolution;
    float2 uMouse;
    float uTime;
    float uCpu;
    float uPlaying;
    float uAspect;
    float uVidW;
    float uVidH;
    float2 _pad;
};
Texture2D<float> uTexY : register(t0);
Texture2D<float2> uTexUV : register(t1);
SamplerState uSamp : register(s0);

float4 main(float4 pos : SV_POSITION, float2 uv : TEXCOORD0) : SV_TARGET {
    float vidAspect = max(uVidW, 1.0) / max(uVidH, 1.0);
    float2 suv = uv;
    if (uAspect > vidAspect) {
        float scale = vidAspect / uAspect;
        suv.y = (uv.y - 0.5) * scale + 0.5;
    } else {
        float scale = uAspect / vidAspect;
        suv.x = (uv.x - 0.5) * scale + 0.5;
    }
    float y = (uTexY.Sample(uSamp, suv) - (16.0 / 255.0)) * (255.0 / 219.0);
    float2 uvCh = (uTexUV.Sample(uSamp, suv) - float2(128.0 / 255.0, 128.0 / 255.0)) * (255.0 / 224.0);
    float3 rgb = saturate(float3(
        y + 1.5748 * uvCh.y,
        y - 0.187324 * uvCh.x - 0.468124 * uvCh.y,
        y + 1.8556 * uvCh.x
    ));
    return float4(rgb, 1.0);
}
"#;

pub const SHADER_AURORA: &str = include_str!("../assets/wallpapers/Aurora.hlsl");
pub const SHADER_NEBULA: &str = include_str!("../assets/wallpapers/Nebula.hlsl");
pub const SHADER_STARFIELD: &str = include_str!("../assets/wallpapers/Starfield.hlsl");
pub const SHADER_CYBERGRID: &str = include_str!("../assets/wallpapers/CyberGrid.hlsl");

#[cfg(test)]
mod tests {
    use super::*;

    /// Manager with no worker thread, so only the shared state is exercised.
    fn test_manager(wallpapers_dir: PathBuf) -> WallpaperManager {
        WallpaperManager {
            wallpapers_dir,
            config: WallpaperConfig::default(),
            user_paused: false,
            shared_cfg: Arc::new(Mutex::new((WallpaperConfig::default(), false, 1))),
            shared_telemetry: Arc::default(),
            last_pause_reason: Arc::default(),
            last_error: Arc::default(),
            stop: Arc::default(),
            handle: None,
        }
    }

    #[test]
    fn only_media_changes_request_reload() {
        // sync_config writes wallpaper.ini, so keep it out of the repo.
        let dir = std::env::temp_dir().join(format!("fastmeter-wp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut mgr = test_manager(dir.clone());
        let generation = |m: &WallpaperManager| m.shared_cfg.lock().unwrap().2;

        mgr.config.pause_on_fullscreen = !mgr.config.pause_on_fullscreen;
        mgr.sync_config();
        mgr.config.throttle_on_battery = !mgr.config.throttle_on_battery;
        mgr.sync_config();
        mgr.config.pause_on_battery = !mgr.config.pause_on_battery;
        mgr.sync_config();
        assert_eq!(generation(&mgr), 1);
        assert_eq!(mgr.shared_cfg.lock().unwrap().0, mgr.config);

        mgr.toggle_enabled();
        assert_eq!(generation(&mgr), 2);
        let same = mgr.config.active.clone();
        mgr.set_active(&same);
        assert_eq!(generation(&mgr), 3);
        mgr.set_active("Nebula.hlsl");
        assert_eq!(generation(&mgr), 4);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn toggle_pause_does_not_request_reload() {
        let mut mgr = test_manager(PathBuf::new());
        for expected in [true, false] {
            mgr.toggle_pause();
            let g = mgr.shared_cfg.lock().unwrap();
            assert_eq!((g.1, g.2), (expected, 1));
        }
    }

    #[test]
    fn compile_all_builtin_shaders() {
        assert!(compile_hlsl(FULLSCREEN_VS, "vs_5_0").is_ok());
        assert!(compile_hlsl(VIDEO_COVER_PS, "ps_5_0").is_ok());
        assert!(compile_hlsl(VIDEO_NV12_PS, "ps_5_0").is_ok());
        assert_eq!(std::mem::size_of::<D3D11_SHADER_RESOURCE_VIEW_DESC>(), 24);
        assert_eq!(std::mem::size_of::<D3D11_BOX>(), 24);
        for (name, src) in [
            ("Aurora", SHADER_AURORA),
            ("Nebula", SHADER_NEBULA),
            ("Starfield", SHADER_STARFIELD),
            ("CyberGrid", SHADER_CYBERGRID),
        ] {
            let res = compile_hlsl(src, "ps_5_0");
            assert!(res.is_ok(), "{name} failed to compile: {:?}", res.err());
        }
    }

    #[test]
    fn wallpaper_ini_roundtrip() {
        let dir = std::env::temp_dir().join("fastmeter_wp_test");
        let _ = std::fs::create_dir_all(&dir);
        let ini = dir.join("wallpaper.ini");
        let cfg = WallpaperConfig {
            enabled: true,
            active: "Starfield.hlsl".to_string(),
            pause_on_fullscreen: true,
            throttle_on_battery: false,
            pause_on_battery: true,
            target_fps: 30,
            mute: false,
        };
        save_wallpaper_config(&ini, &cfg).unwrap();
        let loaded = load_wallpaper_config(&ini);
        assert_eq!(loaded.active, "Starfield.hlsl");
        assert!(loaded.enabled);
        assert!(loaded.pause_on_battery);
        assert!(!loaded.throttle_on_battery);
        assert_eq!(loaded.target_fps, 30);
        assert!(!loaded.mute);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "requires GPU/DirectComposition display session"]
    fn d3d11_and_dcomp_render_smoke() {
        let hinst = unsafe { GetModuleHandleW(ptr::null()) };
        let cls = to_wide("FastMeterTestD3DWnd");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as UINT,
            style: 0,
            lpfnWndProc: wallpaper_wnd_proc,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: 0,
            hCursor: 0,
            hbrBackground: 0,
            lpszMenuName: ptr::null(),
            lpszClassName: cls.as_ptr(),
            hIconSm: 0,
        };
        unsafe { RegisterClassExW(&wc) };
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                cls.as_ptr(),
                cls.as_ptr(),
                WS_POPUP,
                0,
                0,
                320,
                200,
                0,
                0,
                hinst,
                ptr::null(),
            )
        };
        assert_ne!(hwnd, 0);

        let mut renderer = D3DRenderer::new(hwnd, 320, 200)
            .expect("D3D11 + DXGI + DirectComposition initialization failed");
        renderer
            .load_shader_source(SHADER_AURORA)
            .expect("Aurora shader failed to load");
        let rgba_surf = renderer
            .create_video_surface(64, 64, false)
            .expect("RGBA video surface creation failed");
        if let VideoSurface::Rgba { ref tex, .. } = rgba_surf {
            let zeros = vec![0u8; 64 * 64 * 4];
            renderer.upload_video_frame(tex, zeros.as_ptr(), 64 * 4);
        }
        let mut nv12_surf = renderer
            .create_video_surface(64, 64, true)
            .expect("NV12 video surface creation failed");
        let nv12_zeros = vec![0u8; 64 * 64 * 3 / 2];
        renderer.upload_nv12_cpu_frame(
            &mut nv12_surf,
            nv12_zeros.as_ptr(),
            nv12_zeros.len() as u32,
            64,
        );

        let params = ShaderParams {
            res_x: 320.0,
            res_y: 200.0,
            mouse_x: 0.5,
            mouse_y: 0.5,
            time: 1.0,
            cpu: 0.25,
            playing: 1.0,
            aspect: 1.6,
            vid_w: 64.0,
            vid_h: 64.0,
            _pad0: 0.0,
            _pad1: 0.0,
        };
        renderer.render_frame(&params, None, 0);
        renderer.render_frame(&params, Some(&rgba_surf), 0);
        renderer.render_frame(&params, Some(&nv12_surf), 0);

        drop(rgba_surf);
        drop(nv12_surf);
        drop(renderer);
        unsafe { DestroyWindow(hwnd) };
    }
}
