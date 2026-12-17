#![windows_subsystem = "windows"]

mod app;
mod audio;
mod control_center;
mod desktop_host;
mod devices;
mod grid;
mod ini;
mod media;
mod metrics;
mod renderer;
mod skin;
mod updater;
mod wallpaper;
mod win32;

use app::AppState;
use skin::ensure_default_skins;
use std::path::PathBuf;
use std::ptr;
use win32::*;

const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn AttachConsole(dwProcessId: u32) -> BOOL;
    fn GetStdHandle(nStdHandle: DWORD) -> isize;
    fn WriteFile(
        hFile: isize,
        lpBuffer: *const u8,
        nNumberOfBytesToWrite: DWORD,
        lpNumberOfBytesWritten: *mut DWORD,
        lpOverlapped: *mut std::ffi::c_void,
    ) -> BOOL;
    fn CreateMutexW(
        lpMutexAttributes: *const std::ffi::c_void,
        bInitialOwner: BOOL,
        lpName: *const u16,
    ) -> isize;
    fn CloseHandle(hObject: isize) -> BOOL;
}

const ERROR_ALREADY_EXISTS: DWORD = 183;

fn enable_per_monitor_v2_dpi() {
    type SetDpiCtxFn = unsafe extern "system" fn(isize) -> BOOL;
    let mod_name = to_wide("user32.dll");
    let hmod = unsafe { GetModuleHandleW(mod_name.as_ptr()) };
    if hmod != 0 {
        let proc = unsafe {
            GetProcAddress(
                hmod,
                c"SetProcessDpiAwarenessContext".as_ptr(),
            )
        };
        if !proc.is_null() {
            let f: SetDpiCtxFn = unsafe { std::mem::transmute(proc) };
            unsafe {
                f(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            }
        }
    }
}

fn write_console(msg: &str) {
    unsafe {
        let mut handle = GetStdHandle(STD_OUTPUT_HANDLE);
        if handle == 0 || handle == -1 {
            AttachConsole(ATTACH_PARENT_PROCESS);
            handle = GetStdHandle(STD_OUTPUT_HANDLE);
        }
        if handle != 0 && handle != -1 {
            let mut written = 0u32;
            WriteFile(
                handle,
                msg.as_ptr(),
                msg.len() as DWORD,
                &mut written,
                ptr::null_mut(),
            );
        }
    }
}

fn default_skins_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("skins");
        }
    }
    PathBuf::from("skins")
}

fn default_wallpapers_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.join("wallpapers");
        }
    }
    PathBuf::from("wallpapers")
}

fn main() {
    let boot_start = qpc_now();
    let freq = qpc_freq();

    // Enable Per-Monitor V2 DPI scaling dynamically (never fails import on older builds).
    enable_per_monitor_v2_dpi();

    let mut bench_mode = false;
    let mut probe_mode = false;
    let mut probe_desktop = false;
    let mut allow_multi = false;
    let mut show_help = false;
    let mut show_version = false;
    let mut check_update = false;
    let mut enable_startup = false;
    let mut disable_startup = false;
    let mut enable_task = false;
    let mut disable_task = false;
    let mut startup_status = false;
    let mut no_wallpaper = false;
    let mut open_settings = false;
    let mut wallpaper_pick: Option<String> = None;
    let mut skins_dir: Option<PathBuf> = None;
    let mut wallpapers_dir: Option<PathBuf> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--bench" => bench_mode = true,
            "--probe" => probe_mode = true,
            "--probe-desktop" => probe_desktop = true,
            "--multi" => allow_multi = true,
            "--help" | "-h" => show_help = true,
            "--version" | "-v" => show_version = true,
            "--check-update" => check_update = true,
            "--enable-startup" => enable_startup = true,
            "--disable-startup" => disable_startup = true,
            "--enable-logon-task" => enable_task = true,
            "--disable-logon-task" => disable_task = true,
            "--startup-status" => startup_status = true,
            "--no-wallpaper" => no_wallpaper = true,
            "--settings" | "--ui" => open_settings = true,
            "--wallpaper" => {
                let Some(w) = args.next() else {
                    write_console("Missing file argument after --wallpaper\r\n");
                    std::process::exit(1);
                };
                wallpaper_pick = Some(w);
            }
            "--skins" => {
                let Some(p) = args.next() else {
                    write_console("Missing directory argument after --skins\r\n");
                    std::process::exit(1);
                };
                skins_dir = Some(PathBuf::from(p));
            }
            "--wallpapers" => {
                let Some(p) = args.next() else {
                    write_console("Missing directory argument after --wallpapers\r\n");
                    std::process::exit(1);
                };
                wallpapers_dir = Some(PathBuf::from(p));
            }
            other if other.starts_with('-') => {
                write_console(&format!("Unknown option: {other}\r\nRun with --help for usage.\r\n"));
                std::process::exit(1);
            }
            _ => {}
        }
    }

    if show_help {
        write_console(
            "FastMeter - Ultra-fast, lightweight desktop widget & live wallpaper engine\r\n\
             Usage: fastmeter.exe [options]\r\n\
               --skins <dir>          Load .ini skins from a custom directory\r\n\
               --wallpapers <dir>     Load shaders/videos from a custom directory\r\n\
               --wallpaper <file>     Activate a wallpaper file (.hlsl/.mp4/.gif) on startup\r\n\
               --no-wallpaper         Disable live wallpaper\r\n\
               --settings, --ui       Open the FastMeter Control Center window\r\n\
               --bench                Boot, render first frame, print startup latency & RAM, then exit\r\n\
               --probe                Print live network, media, and device battery readings\r\n\
               --probe-desktop        Inspect Windows desktop host layer & wallpaper list\r\n\
               --enable-startup       Register FastMeter to start with Windows (HKCU Run)\r\n\
               --disable-startup      Remove FastMeter from Windows startup (HKCU Run)\r\n\
               --enable-logon-task    Create an ONLOGON Scheduled Task (bypasses Explorer startup delay)\r\n\
               --disable-logon-task   Remove the ONLOGON Scheduled Task\r\n\
               --startup-status       Show current Windows startup status\r\n\
               --check-update         Check configured UpdateUrl for a newer version\r\n\
               --version, -v          Print FastMeter version\r\n\
               --multi                Allow multiple instances\r\n",
        );
        return;
    }

    if show_version {
        write_console(&format!("FastMeter v{}\r\n", updater::APP_VERSION));
        return;
    }

    if check_update {
        let app_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        match updater::load_update_url(&app_dir) {
            None => write_console(&format!(
                "FastMeter v{}: no UpdateUrl configured (set UpdateUrl= in update.ini).\r\n",
                updater::APP_VERSION
            )),
            Some(url) => match updater::check_manifest_sync(&url) {
                Ok(Some(m)) => write_console(&format!(
                    "Update available: v{} (current v{}) -> {}\r\n",
                    m.version,
                    updater::APP_VERSION,
                    m.url
                )),
                Ok(None) => write_console(&format!(
                    "FastMeter v{} is up to date.\r\n",
                    updater::APP_VERSION
                )),
                Err(e) => write_console(&format!("Update check failed: {e}\r\n")),
            },
        }
        return;
    }

    if enable_startup || disable_startup || enable_task || disable_task || startup_status {
        let mut msg = String::new();
        if enable_startup {
            let ok = app::enable_registry_startup();
            msg.push_str(if ok {
                "Enabled Windows startup (HKCU Run).\r\n"
            } else {
                "Failed to enable Windows startup (HKCU Run).\r\n"
            });
        }
        if disable_startup {
            let ok = app::disable_registry_startup();
            msg.push_str(if ok {
                "Disabled Windows startup (HKCU Run).\r\n"
            } else {
                "Windows startup (HKCU Run) was not set.\r\n"
            });
        }
        if enable_task {
            match app::enable_logon_task() {
                Ok(()) => msg.push_str("Enabled ONLOGON Scheduled Task (FastMeter).\r\n"),
                Err(e) => msg.push_str(&format!("Failed to enable ONLOGON task: {e}\r\n")),
            }
        }
        if disable_task {
            match app::disable_logon_task() {
                Ok(()) => msg.push_str("Removed ONLOGON Scheduled Task (FastMeter).\r\n"),
                Err(e) => msg.push_str(&format!("Failed to remove ONLOGON task: {e}\r\n")),
            }
        }
        if startup_status {
            msg.push_str(&format!(
                "Startup status:\r\n  HKCU Run: {}\r\n  ONLOGON Task: {}\r\n",
                if app::is_autostart_enabled() { "enabled" } else { "disabled" },
                if app::is_logon_task_enabled() { "enabled" } else { "disabled" }
            ));
        }
        write_console(&msg);
        return;
    }

    if probe_mode {
        let t0 = qpc_now();
        let mut sampler = metrics::SystemSampler::new(0.0);
        sampler.ensure_net_baseline();
        sampler.refresh_devices_sync();
        sampler.media = media::query_media_once();
        let elapsed_ms = qpc_elapsed_ms(t0, qpc_now(), freq);
        let mut out = format!(
            "FastMeter Live Probe ({:.2} ms)\r\nNetwork: {} | {}\r\nMedia: {} - {} ({})\r\nConnected Devices ({}):\r\n",
            elapsed_ms,
            sampler.net_type,
            sampler.net_name,
            sampler.media.title,
            sampler.media.artist,
            if sampler.media.is_playing { "Playing" } else if sampler.media.has_session { "Paused" } else { "Idle" },
            sampler.devices.len()
        );
        for d in &sampler.devices {
            let bat = match d.battery {
                Some(p) => format!("{p}%{}", if d.charging { " (charging)" } else { "" }),
                None => "connected (no battery svc)".to_string(),
            };
            out.push_str(&format!("  - {} [{:?}]: {}\r\n", d.name, d.icon, bat));
        }
        write_console(&out);
        return;
    }

    if probe_desktop {
        let wp_path = wallpapers_dir.clone().unwrap_or_else(default_wallpapers_dir);
        let host = desktop_host::probe_desktop_host_readonly();
        let list = wallpaper::list_wallpapers(&wp_path);
        let cfg = wallpaper::load_wallpaper_config(&wp_path.join("wallpaper.ini"));
        let report = format!(
            "FastMeter Desktop Probe\r\n\
             - Host Mode: {:?}\r\n\
             - Resolution: {}x{}\r\n\
             - Progman: 0x{:X} | DefView: 0x{:X} | WorkerW: 0x{:X}\r\n\
             - Active Wallpaper: {} (enabled={})\r\n\
             - Available Wallpapers ({}): {}\r\n",
            host.mode,
            host.width,
            host.height,
            host.progman,
            host.def_view,
            host.worker_w,
            cfg.active,
            cfg.enabled,
            list.len(),
            list.join(", ")
        );
        write_console(&report);
        return;
    }

    let mut mutex_handle = 0isize;
    if !bench_mode && !allow_multi {
        let mtx_name = to_wide("Local\\FastMeterSingleInstance");
        mutex_handle = unsafe { CreateMutexW(ptr::null(), 1, mtx_name.as_ptr()) };
        if mutex_handle != 0 && unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let cls = to_wide(app::TRAY_CLASS);
                let mut tray_hwnd = 0;
                for _ in 0..5 {
                    tray_hwnd = FindWindowW(cls.as_ptr(), ptr::null());
                    if tray_hwnd != 0 {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                if tray_hwnd != 0 {
                    PostMessageW(tray_hwnd, WM_OPEN_CONTROL_CENTER, 0, 0);
                }
                CloseHandle(mutex_handle);
            }
            return;
        }
    }

    let _gdiplus = match GdiplusGuard::new() {
        Ok(g) => g,
        Err(_) => {
            if mutex_handle != 0 {
                unsafe { CloseHandle(mutex_handle) };
            }
            return;
        }
    };
    let t_gdiplus_ms = qpc_elapsed_ms(boot_start, qpc_now(), freq);

    let skins_path = skins_dir.unwrap_or_else(default_skins_dir);
    let _ = ensure_default_skins(&skins_path);
    let wp_path = wallpapers_dir.unwrap_or_else(default_wallpapers_dir);
    let _ = wallpaper::ensure_default_wallpapers(&wp_path);

    let hinstance = unsafe { GetModuleHandleW(ptr::null()) };
    let mut app = Box::new(AppState::new(hinstance, skins_path, wp_path, boot_start, freq));
    app.wp_no_wallpaper = no_wallpaper;
    app.wp_override = wallpaper_pick;
    app.register_classes();
    app.reload_skins(true);
    let t_first_paint_ms = qpc_elapsed_ms(boot_start, qpc_now(), freq);

    if bench_mode {
        let mut snap = metrics::SnapshotContext::capture();
        let mem_mb = snap.get_app_mem_mb();
        let report = format!(
            "FastMeter Boot Benchmark\r\n\
             - Skins loaded: {}\r\n\
             - Active widgets: {}\r\n\
             - GDI+ init: {:.2} ms\r\n\
             - Parse skins: {:.2} ms\r\n\
             - Create windows & DIBs: {:.2} ms\r\n\
             - Measure: {:.2} ms | Render: {:.2} ms | Present+Show: {:.2} ms\r\n\
             - Total to first painted frame: {:.2} ms\r\n\
             - Working set RAM: {:.2} MB\r\n",
            app.all_skins.len(),
            app.widgets.len(),
            t_gdiplus_ms,
            app.timings.parse_ms,
            app.timings.windows_ms,
            app.timings.measure_ms,
            app.timings.render_ms,
            app.timings.present_ms,
            t_first_paint_ms,
            mem_mb
        );
        write_console(&report);
        if mutex_handle != 0 {
            unsafe { CloseHandle(mutex_handle) };
        }
        return;
    }

    app.create_tray_window();
    app.post_boot_init();
    app.add_tray_icon();
    unsafe { RegisterApplicationRestart(ptr::null(), 0) };
    if open_settings {
        app.open_control_center();
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    app.remove_tray_icon();
    if mutex_handle != 0 {
        unsafe { CloseHandle(mutex_handle) };
    }
}
