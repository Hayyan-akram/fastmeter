//! Widget window manager, system tray, context menus, drag persistence, and autostart.

use crate::audio::{AudioBands, AudioWatcher};
use crate::control_center::{
    render_control_center, CcAction, CcTab, CcViewModel, ControlCenterWindow, CC_CLASS, CC_HEIGHT,
    CC_WIDTH,
};
use crate::devices::DeviceWatcher;
use crate::grid::{
    compute_auto_arrange, compute_snap, query_monitor_rects_for_point, query_work_area_for_hwnd,
    query_work_area_for_point, GridOverlay, SnapRect, GRID_OVERLAY_CLASS,
};
use crate::ini::{load_skins_from_dir, update_widget_keys_in_ini};
use crate::media::{send_media_action, MediaAction, MediaWatcher};
use crate::metrics::{evaluate_measures, MeasureSample, SnapshotContext, SystemSampler};
use crate::renderer::{render_skin, RenderCache};
use crate::skin::{ButtonAction, MeasureKind, MeterKind, PositionMode, SkinConfig};
use crate::updater::{UpdateController, UpdateStatus};
use crate::wallpaper::{list_wallpapers, WallpaperManager};
use crate::win32::*;
use std::collections::HashMap;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const TASK_NAME: &str = "FastMeter";

const WIDGET_CLASS: &str = "FastMeterWidgetClass";
pub const TRAY_CLASS: &str = "FastMeterTrayClass";
const TRAY_ICON_ID: UINT = 1;
const TIMER_WIDGET_UPDATE: usize = 1;
const TIMER_POST_BOOT_REFRESH: usize = 2;
const TIMER_MEDIA_NUDGE: usize = 3;
const TIMER_AUTO_UPDATE_INIT: usize = 4;
const TIMER_AUTO_UPDATE_PERIODIC: usize = 5;

const HOTKEY_PEEK: i32 = 1;
const HOTKEY_TOGGLE_HIDE: i32 = 2;
const HOTKEY_PEEK_ALT: i32 = 3;
const HOTKEY_WP_PAUSE: i32 = 4;
const HOTKEY_CONTROL_CENTER: i32 = 5;

// Menu command IDs
const CMD_RELOAD: usize = 1001;
const CMD_LOCK_ALL: usize = 1002;
const CMD_OPEN_SKINS: usize = 1003;
const CMD_AUTOSTART: usize = 1004;
const CMD_LOGON_TASK: usize = 1008;
const CMD_PEEK: usize = 1009;
const CMD_TOGGLE_HIDE: usize = 1010;
const CMD_SCALE_85: usize = 1011;
const CMD_SCALE_100: usize = 1012;
const CMD_SCALE_115: usize = 1013;
const CMD_SCALE_130: usize = 1014;
const CMD_WP_TOGGLE: usize = 1020;
const CMD_WP_PAUSE: usize = 1021;
const CMD_WP_FULLSCREEN: usize = 1022;
const CMD_WP_BATTERY_THROTTLE: usize = 1023;
const CMD_WP_BATTERY_PAUSE: usize = 1024;
const CMD_WP_OPEN_DIR: usize = 1025;
const CMD_CONTROL_CENTER: usize = 1026;
const CMD_INSTALL_UPDATE: usize = 1027;
const CMD_GRID_TOGGLE: usize = 1028;
const CMD_AUTO_ALIGN: usize = 1029;
const CMD_EXIT: usize = 1005;
const CMD_WIDGET_CLICKTHROUGH: usize = 1006;
const CMD_WIDGET_HIDE: usize = 1007;
const CMD_SKIN_BASE: usize = 2000;
const CMD_WP_ITEM_BASE: usize = 3000;

const RUN_REG_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE_NAME: &str = "FastMeter";

pub struct WidgetInstance {
    pub skin: SkinConfig,
    pub hwnd: HWND,
    pub surface: LayeredSurface,
    pub samples: HashMap<String, MeasureSample>,
    pub max_history: usize,
    pub dpi_scale: f32,
    pub render_scale: f32,
    pub screen_x: i32,
    pub screen_y: i32,
    pub dragging: bool,
    pub drag_offset: POINT,
    pub hovered_meter: Option<usize>,
    pub tracking_leave: bool,
    pub has_audio_bands: bool,
    pub active_timer_ms: u32,
}

#[derive(Clone, Copy, Default)]
pub struct BootTimings {
    pub parse_ms: f64,
    pub windows_ms: f64,
    pub measure_ms: f64,
    pub render_ms: f64,
    pub present_ms: f64,
}

pub struct AppState {
    pub hinstance: HINSTANCE,
    pub skins_dir: PathBuf,
    pub wallpapers_dir: PathBuf,
    pub all_skins: Vec<SkinConfig>,
    pub wallpaper_files: Vec<String>,
    pub widgets: Vec<Box<WidgetInstance>>,
    pub sampler: SystemSampler,
    pub need_cpu: bool,
    pub need_net: bool,
    pub need_devices: bool,
    pub need_media: bool,
    pub need_audio: bool,
    pub media_watcher: Option<MediaWatcher>,
    pub device_watcher: Option<DeviceWatcher>,
    pub audio_watcher: Option<AudioWatcher>,
    pub audio_bands: AudioBands,
    pub wp_no_wallpaper: bool,
    pub wp_override: Option<String>,
    pub wallpaper: Option<WallpaperManager>,
    pub control_center: Option<ControlCenterWindow>,
    pub updater: UpdateController,
    pub last_notified_update: Option<String>,
    pub cached_logon_task: bool,
    pub cached_reg_autostart: bool,
    pub grid_snap_px: u32,
    pub grid_overlay: Option<GridOverlay>,
    pub hotkey_failures: Vec<&'static str>,
    pub peeking: bool,
    pub panel_visible: bool,
    pub last_shared_tick_ms: u64,
    pub tray_hwnd: HWND,
    pub global_locked: bool,
    pub boot_start_qpc: i64,
    pub qpc_freq: i64,
    pub boot_ms: f64,
    pub timings: BootTimings,
    pub render_cache: RenderCache,
    pub widget_class_wide: Vec<u16>,
    pub tray_class_wide: Vec<u16>,
    pub cc_class_wide: Vec<u16>,
    pub grid_class_wide: Vec<u16>,
}

impl AppState {
    pub fn new(
        hinstance: HINSTANCE,
        skins_dir: PathBuf,
        wallpapers_dir: PathBuf,
        boot_start_qpc: i64,
        qpc_freq: i64,
    ) -> Self {
        let now_ms = unsafe { GetTickCount64() };
        Self {
            hinstance,
            skins_dir,
            wallpapers_dir,
            all_skins: Vec::new(),
            wallpaper_files: Vec::new(),
            widgets: Vec::new(),
            sampler: SystemSampler::new(0.0),
            need_cpu: false,
            need_net: false,
            need_devices: false,
            need_media: false,
            need_audio: false,
            media_watcher: None,
            device_watcher: None,
            audio_watcher: None,
            audio_bands: AudioBands::default(),
            wp_no_wallpaper: false,
            wp_override: None,
            wallpaper: None,
            control_center: None,
            updater: UpdateController::new(),
            last_notified_update: None,
            cached_logon_task: false,
            cached_reg_autostart: false,
            grid_snap_px: 12,
            grid_overlay: None,
            hotkey_failures: Vec::new(),
            peeking: false,
            panel_visible: true,
            last_shared_tick_ms: now_ms,
            tray_hwnd: 0,
            global_locked: false,
            boot_start_qpc,
            qpc_freq,
            boot_ms: 0.0,
            timings: BootTimings::default(),
            render_cache: RenderCache::default(),
            widget_class_wide: to_wide(WIDGET_CLASS),
            tray_class_wide: to_wide(TRAY_CLASS),
            cc_class_wide: to_wide(CC_CLASS),
            grid_class_wide: to_wide(GRID_OVERLAY_CLASS),
        }
    }

    pub fn register_classes(&self) {
        let arrow = unsafe { LoadCursorW(0, IDC_ARROW as *const u16) };
        let wc_widget = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as UINT,
            style: 0,
            lpfnWndProc: widget_wnd_proc,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: self.hinstance,
            hIcon: 0,
            hCursor: arrow,
            hbrBackground: 0,
            lpszMenuName: ptr::null(),
            lpszClassName: self.widget_class_wide.as_ptr(),
            hIconSm: 0,
        };
        unsafe { RegisterClassExW(&wc_widget) };

        let wc_tray = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as UINT,
            style: 0,
            lpfnWndProc: tray_wnd_proc,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: self.hinstance,
            hIcon: 0,
            hCursor: arrow,
            hbrBackground: 0,
            lpszMenuName: ptr::null(),
            lpszClassName: self.tray_class_wide.as_ptr(),
            hIconSm: 0,
        };
        unsafe { RegisterClassExW(&wc_tray) };

        let wc_cc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as UINT,
            style: 0,
            lpfnWndProc: cc_wnd_proc,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: self.hinstance,
            hIcon: 0,
            hCursor: arrow,
            hbrBackground: 0,
            lpszMenuName: ptr::null(),
            lpszClassName: self.cc_class_wide.as_ptr(),
            hIconSm: 0,
        };
        unsafe { RegisterClassExW(&wc_cc) };

        let wc_grid = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as UINT,
            style: 0,
            lpfnWndProc: DefWindowProcW,
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: self.hinstance,
            hIcon: 0,
            hCursor: arrow,
            hbrBackground: 0,
            lpszMenuName: ptr::null(),
            lpszClassName: self.grid_class_wide.as_ptr(),
            hIconSm: 0,
        };
        unsafe { RegisterClassExW(&wc_grid) };
    }

    pub fn create_tray_window(&mut self) {
        let title = to_wide("FastMeter Tray");
        let state_ptr = self as *mut AppState as *const std::ffi::c_void;
        self.tray_hwnd = unsafe {
            CreateWindowExW(
                0,
                self.tray_class_wide.as_ptr(),
                title.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                0,
                0,
                self.hinstance,
                state_ptr,
            )
        };
        if self.tray_hwnd != 0 {
            unsafe {
                SetWindowLongPtrW(self.tray_hwnd, GWLP_USERDATA, self as *mut AppState as isize);
            }
            const HOTKEYS: &[(i32, UINT, UINT, &str)] = &[
                (HOTKEY_PEEK, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 0x57, "Ctrl+Alt+W (Peek)"),
                (
                    HOTKEY_TOGGLE_HIDE,
                    MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                    0x48,
                    "Ctrl+Alt+H (Hide)",
                ),
                (HOTKEY_PEEK_ALT, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, 0x57, "Alt+Shift+W (Peek)"),
                (HOTKEY_WP_PAUSE, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, 0x50, "Ctrl+Alt+P (Pause)"),
                (
                    HOTKEY_CONTROL_CENTER,
                    MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                    0x4F,
                    "Ctrl+Alt+O (Control Center)",
                ),
            ];
            self.hotkey_failures.clear();
            for &(id, mods, vk, label) in HOTKEYS {
                let ok = unsafe { RegisterHotKey(self.tray_hwnd, id, mods, vk) };
                if ok == 0 {
                    self.hotkey_failures.push(label);
                }
            }
        }
    }

    pub fn add_tray_icon(&self) {
        let icon = unsafe { LoadIconW(0, IDI_APPLICATION as *const u16) };
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as DWORD,
            hWnd: self.tray_hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAYICON,
            hIcon: icon,
            szTip: [0; 128],
            dwState: 0,
            dwStateMask: 0,
            szInfo: [0; 256],
            uVersion: 0,
            szInfoTitle: [0; 64],
            dwInfoFlags: 0,
            guidItem: [0; 16],
            hBalloonIcon: 0,
        };
        let tip = format!("FastMeter (Boot {:.1} ms)", self.boot_ms);
        for (dst, src) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
            *dst = src;
        }
        unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
    }

    fn update_tray_tooltip(&self) {
        let icon = unsafe { LoadIconW(0, IDI_APPLICATION as *const u16) };
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as DWORD,
            hWnd: self.tray_hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_TIP,
            uCallbackMessage: WM_TRAYICON,
            hIcon: icon,
            szTip: [0; 128],
            dwState: 0,
            dwStateMask: 0,
            szInfo: [0; 256],
            uVersion: 0,
            szInfoTitle: [0; 64],
            dwInfoFlags: 0,
            guidItem: [0; 16],
            hBalloonIcon: 0,
        };
        let tip = format!(
            "FastMeter | {} widget(s) | Boot {:.1} ms",
            self.widgets.len(),
            self.boot_ms
        );
        for (dst, src) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
            *dst = src;
        }
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
    }

    pub fn remove_tray_icon(&self) {
        if self.tray_hwnd == 0 {
            return;
        }
        unsafe {
            UnregisterHotKey(self.tray_hwnd, HOTKEY_PEEK);
            UnregisterHotKey(self.tray_hwnd, HOTKEY_TOGGLE_HIDE);
            UnregisterHotKey(self.tray_hwnd, HOTKEY_PEEK_ALT);
            UnregisterHotKey(self.tray_hwnd, HOTKEY_WP_PAUSE);
            UnregisterHotKey(self.tray_hwnd, HOTKEY_CONTROL_CENTER);
        }
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as DWORD,
            hWnd: self.tray_hwnd,
            uID: TRAY_ICON_ID,
            uFlags: 0,
            uCallbackMessage: 0,
            hIcon: 0,
            szTip: [0; 128],
            dwState: 0,
            dwStateMask: 0,
            szInfo: [0; 256],
            uVersion: 0,
            szInfoTitle: [0; 64],
            dwInfoFlags: 0,
            guidItem: [0; 16],
            hBalloonIcon: 0,
        };
        unsafe { Shell_NotifyIconW(NIM_DELETE, &nid) };
    }

    fn widget_index_by_hwnd(&self, hwnd: HWND) -> Option<usize> {
        self.widgets.iter().position(|w| w.hwnd == hwnd)
    }

    pub fn reload_skins(&mut self, is_initial_boot: bool) {
        if self.widgets.iter().any(|w| w.dragging) {
            unsafe { ReleaseCapture() };
        }
        self.grid_overlay = None;
        for w in self.widgets.drain(..) {
            if w.hwnd != 0 {
                unsafe {
                    KillTimer(w.hwnd, TIMER_WIDGET_UPDATE);
                    SetWindowLongPtrW(w.hwnd, GWLP_USERDATA, 0);
                    DestroyWindow(w.hwnd);
                }
            }
        }

        let t0 = qpc_now();
        self.all_skins = load_skins_from_dir(&self.skins_dir);
        let enabled_skins: Vec<SkinConfig> =
            self.all_skins.iter().filter(|s| s.enabled).cloned().collect();
        self.need_cpu = enabled_skins.iter().any(|s| {
            s.measures
                .iter()
                .any(|m| matches!(m.kind, MeasureKind::Cpu))
        });
        self.need_net = enabled_skins.iter().any(|s| {
            s.measures.iter().any(|m| {
                matches!(
                    m.kind,
                    MeasureKind::NetIn { .. }
                        | MeasureKind::NetOut { .. }
                        | MeasureKind::NetType
                        | MeasureKind::NetName
                )
            })
        });
        self.need_devices = enabled_skins.iter().any(|s| {
            s.meters
                .iter()
                .any(|m| matches!(m.kind, MeterKind::DeviceBatteries { .. }))
        });
        self.need_media = enabled_skins.iter().any(|s| {
            s.measures.iter().any(|m| {
                matches!(
                    m.kind,
                    MeasureKind::MediaTitle | MeasureKind::MediaArtist | MeasureKind::MediaStatus
                )
            }) || s.meters.iter().any(|m| {
                matches!(
                    m.kind,
                    MeterKind::Button { .. }
                        | MeterKind::CoverArt { .. }
                        | MeterKind::AudioBands { .. }
                )
            })
        });
        self.need_audio = enabled_skins.iter().any(|s| {
            s.meters
                .iter()
                .any(|m| matches!(m.kind, MeterKind::AudioBands { .. }))
        });
        if !is_initial_boot {
            if self.need_media && self.media_watcher.is_none() {
                self.media_watcher = Some(MediaWatcher::start());
            } else if !self.need_media {
                self.media_watcher = None;
                self.sampler.media = crate::media::MediaState::default();
            }
            if self.need_devices && self.device_watcher.is_none() {
                self.device_watcher = Some(DeviceWatcher::start());
            } else if !self.need_devices {
                self.device_watcher = None;
                self.sampler.devices.clear();
            }
            if self.need_audio && self.audio_watcher.is_none() {
                self.audio_watcher = Some(AudioWatcher::start());
            } else if !self.need_audio {
                self.audio_watcher = None;
                self.audio_bands = AudioBands::default();
            }
        }
        let t1 = qpc_now();

        let (primary_mon, _) = query_monitor_rects_for_point(POINT { x: 0, y: 0 });
        let desktop_owner = crate::desktop_host::find_desktop_owner();

        // Create HWNDs for enabled skins
        for skin in enabled_skins {
            let max_history = skin
                .meters
                .iter()
                .filter_map(|m| match &m.kind {
                    MeterKind::Graph { history_size, .. } => Some(*history_size),
                    _ => None,
                })
                .max()
                .unwrap_or(0);

            let mut ex_style = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            if skin.position == PositionMode::Topmost {
                ex_style |= WS_EX_TOPMOST;
            }
            if skin.click_through {
                ex_style |= WS_EX_TRANSPARENT;
            }
            let owner_hwnd = if skin.position == PositionMode::Desktop {
                desktop_owner
            } else {
                0
            };

            let guess_x = if skin.x < 0 {
                primary_mon.right + skin.x
            } else {
                primary_mon.left + skin.x
            };
            let guess_y = if skin.y < 0 {
                primary_mon.bottom + skin.y
            } else {
                primary_mon.top + skin.y
            };

            let title = to_wide(&format!("FastMeter - {}", skin.name));
            let hwnd = unsafe {
                CreateWindowExW(
                    ex_style,
                    self.widget_class_wide.as_ptr(),
                    title.as_ptr(),
                    WS_POPUP,
                    guess_x,
                    guess_y,
                    skin.width,
                    skin.height,
                    owner_hwnd,
                    0,
                    self.hinstance,
                    ptr::null(),
                )
            };
            if hwnd == 0 {
                continue;
            }

            let dpi = unsafe { GetDpiForWindow(hwnd) };
            let dpi_scale = if dpi > 0 { (dpi as f32) / 96.0 } else { 1.0 };
            let render_scale = dpi_scale * skin.scale;
            let phys_w = ((skin.width as f32) * render_scale).round().max(1.0) as i32;
            let phys_h = ((skin.height as f32) * render_scale).round().max(1.0) as i32;

            let Some(surface) = LayeredSurface::new(phys_w, phys_h) else {
                unsafe { DestroyWindow(hwnd) };
                continue;
            };

            let (mon_rc, _) = query_monitor_rects_for_point(POINT {
                x: guess_x,
                y: guess_y,
            });
            let sx = resolve_clamped_coord_in_rect(
                skin.x,
                mon_rc.left,
                mon_rc.right,
                phys_w,
                dpi_scale,
            );
            let sy = resolve_clamped_coord_in_rect(
                skin.y,
                mon_rc.top,
                mon_rc.bottom,
                phys_h,
                dpi_scale,
            );
            let has_audio_bands = skin
                .meters
                .iter()
                .any(|m| matches!(m.kind, MeterKind::AudioBands { .. }));
            let initial_timer = skin.update_ms;

            let widget = Box::new(WidgetInstance {
                skin,
                hwnd,
                surface,
                samples: HashMap::new(),
                max_history,
                dpi_scale,
                render_scale,
                screen_x: sx,
                screen_y: sy,
                dragging: false,
                drag_offset: POINT::default(),
                hovered_meter: None,
                tracking_leave: false,
                has_audio_bands,
                active_timer_ms: initial_timer,
            });

            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, self as *mut AppState as isize);
            }

            let insert_after = match widget.skin.position {
                PositionMode::Topmost => HWND_TOPMOST,
                PositionMode::Normal => HWND_TOP,
                PositionMode::Desktop => HWND_BOTTOM,
            };
            unsafe {
                SetWindowPos(
                    hwnd,
                    insert_after,
                    sx,
                    sy,
                    phys_w,
                    phys_h,
                    SWP_NOACTIVATE,
                );
                SetTimer(hwnd, TIMER_WIDGET_UPDATE, widget.skin.update_ms, ptr::null());
            }

            self.widgets.push(widget);
        }

        let t2 = qpc_now();
        if is_initial_boot {
            self.boot_ms = qpc_elapsed_ms(self.boot_start_qpc, t2, self.qpc_freq);
            self.sampler.boot_ms = self.boot_ms;
        }

        // First immediate paint so widgets appear right away!
        let mut measure_ticks = 0i64;
        let mut render_ticks = 0i64;
        let mut present_ticks = 0i64;
        let mut snap = SnapshotContext::capture();
        for w in &mut self.widgets {
            let tm0 = qpc_now();
            evaluate_measures(
                &w.skin.measures,
                &self.sampler,
                &mut snap,
                &mut w.samples,
                w.max_history,
            );
            let tm1 = qpc_now();
            render_skin(
                &mut w.surface,
                &w.skin,
                &w.samples,
                &self.sampler.devices,
                &self.sampler.media,
                &self.audio_bands,
                w.hovered_meter,
                w.render_scale,
                &mut self.render_cache,
            );
            let tm2 = qpc_now();
            w.surface.present(w.hwnd, w.screen_x, w.screen_y);
            unsafe { ShowWindow(w.hwnd, SW_SHOWNA) };
            let tm3 = qpc_now();
            measure_ticks += tm1 - tm0;
            render_ticks += tm2 - tm1;
            present_ticks += tm3 - tm2;
        }
        let t3 = qpc_now();

        if is_initial_boot {
            self.timings = BootTimings {
                parse_ms: qpc_elapsed_ms(t0, t1, self.qpc_freq),
                windows_ms: qpc_elapsed_ms(t1, t2, self.qpc_freq),
                measure_ms: qpc_elapsed_ms(0, measure_ticks, self.qpc_freq),
                render_ms: qpc_elapsed_ms(0, render_ticks, self.qpc_freq),
                present_ms: qpc_elapsed_ms(0, present_ticks, self.qpc_freq),
            };
            self.boot_ms = qpc_elapsed_ms(self.boot_start_qpc, t3, self.qpc_freq);
            self.sampler.boot_ms = self.boot_ms;
        } else {
            self.update_tray_tooltip();
        }
    }

    pub fn post_boot_init(&mut self) {
        self.refresh_startup_cache();
        if self.need_net {
            self.sampler.ensure_net_baseline();
        }
        if self.need_devices && self.device_watcher.is_none() {
            let dw = DeviceWatcher::start();
            dw.nudge();
            self.device_watcher = Some(dw);
        }
        if self.need_media && self.media_watcher.is_none() {
            self.media_watcher = Some(MediaWatcher::start());
        }
        if self.need_audio && self.audio_watcher.is_none() {
            let aw = AudioWatcher::start();
            aw.set_active(self.panel_visible);
            self.audio_watcher = Some(aw);
        }
        if self.wallpaper.is_none() {
            self.wallpaper = Some(WallpaperManager::start_with_override(
                self.wallpapers_dir.clone(),
                self.hinstance,
                self.wp_no_wallpaper,
                self.wp_override.clone(),
            ));
            self.wallpaper_files = list_wallpapers(&self.wallpapers_dir);
        }
        if self.tray_hwnd != 0 && (self.need_net || self.need_devices || self.need_media) {
            unsafe { SetTimer(self.tray_hwnd, TIMER_POST_BOOT_REFRESH, 180, ptr::null()) };
        }
        // Delay first silent auto-update check 5.5s after boot so cold boot stays instant.
        if self.tray_hwnd != 0 {
            unsafe {
                SetTimer(self.tray_hwnd, TIMER_AUTO_UPDATE_INIT, 5500, ptr::null());
                SetTimer(self.tray_hwnd, TIMER_AUTO_UPDATE_PERIODIC, 14_400_000, ptr::null());
            }
        }
    }

    fn exe_dir(&self) -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| {
                self.skins_dir
                    .parent()
                    .unwrap_or(&self.skins_dir)
                    .to_path_buf()
            })
    }

    fn refresh_startup_cache(&mut self) {
        self.cached_logon_task = is_logon_task_enabled();
        self.cached_reg_autostart = is_autostart_enabled();
    }

    fn trigger_background_update_check(&self) {
        self.updater.check_async(self.exe_dir(), self.tray_hwnd);
    }

    fn show_update_toast(&mut self, version: &str) {
        if self.tray_hwnd == 0 {
            return;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as DWORD,
            hWnd: self.tray_hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_INFO | NIF_TIP,
            uCallbackMessage: WM_TRAYICON,
            hIcon: 0,
            szTip: [0; 128],
            dwState: 0,
            dwStateMask: 0,
            szInfo: [0; 256],
            uVersion: 0,
            szInfoTitle: [0; 64],
            dwInfoFlags: NIIF_INFO,
            guidItem: [0; 16],
            hBalloonIcon: 0,
        };
        let tip = format!("FastMeter | Update v{version} ready");
        for (dst, src) in nid.szTip.iter_mut().zip(tip.encode_utf16()) {
            *dst = src;
        }
        let title = format!("FastMeter v{version} available");
        for (dst, src) in nid.szInfoTitle.iter_mut().zip(title.encode_utf16()) {
            *dst = src;
        }
        let body = "Right-click tray or press Ctrl+Alt+O -> System & Keys to install automatically.";
        for (dst, src) in nid.szInfo.iter_mut().zip(body.encode_utf16()) {
            *dst = src;
        }
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) };
    }

    pub fn refresh_all_widgets_now(&mut self) {
        self.sampler.tick_shared(self.need_cpu, self.need_net);
        if let Some(ref dw) = self.device_watcher {
            self.sampler.devices = dw.snapshot();
        }
        if let Some(ref watcher) = self.media_watcher {
            self.sampler.media = watcher.snapshot();
        }
        if let Some(ref aw) = self.audio_watcher {
            aw.set_active(self.panel_visible && self.need_audio);
            self.audio_bands = aw.snapshot();
        }
        let mut snap = SnapshotContext::capture();
        for w in &mut self.widgets {
            if w.has_audio_bands {
                let want_ms = if self.sampler.media.is_playing || self.audio_bands.active {
                    33
                } else {
                    w.skin.update_ms
                };
                if want_ms != w.active_timer_ms {
                    w.active_timer_ms = want_ms;
                    unsafe { SetTimer(w.hwnd, TIMER_WIDGET_UPDATE, want_ms, ptr::null()) };
                }
            }
            evaluate_measures(
                &w.skin.measures,
                &self.sampler,
                &mut snap,
                &mut w.samples,
                w.max_history,
            );
            render_skin(
                &mut w.surface,
                &w.skin,
                &w.samples,
                &self.sampler.devices,
                &self.sampler.media,
                &self.audio_bands,
                w.hovered_meter,
                w.render_scale,
                &mut self.render_cache,
            );
            w.surface.present(w.hwnd, w.screen_x, w.screen_y);
        }
    }

    pub fn repaint_single_widget(&mut self, widget_idx: usize) {
        let Self {
            widgets,
            sampler,
            audio_bands,
            render_cache,
            ..
        } = self;
        let Some(w) = widgets.get_mut(widget_idx) else {
            return;
        };
        render_skin(
            &mut w.surface,
            &w.skin,
            &w.samples,
            &sampler.devices,
            &sampler.media,
            audio_bands,
            w.hovered_meter,
            w.render_scale,
            render_cache,
        );
        w.surface.present(w.hwnd, w.screen_x, w.screen_y);
    }

    pub fn tick_widget(&mut self, widget_idx: usize) {
        let now_ms = unsafe { GetTickCount64() };
        if now_ms.saturating_sub(self.last_shared_tick_ms) >= 200 {
            self.sampler.tick_shared(self.need_cpu, self.need_net);
            if let Some(ref dw) = self.device_watcher {
                self.sampler.devices = dw.snapshot();
            }
            if let Some(ref watcher) = self.media_watcher {
                self.sampler.media = watcher.snapshot();
            }
            if let Some(ref wp) = self.wallpaper {
                wp.update_telemetry(self.sampler.cpu_pct, self.sampler.media.is_playing);
            }
            for w in &self.widgets {
                if w.skin.position == PositionMode::Desktop {
                    let cur_owner = unsafe { GetWindowLongPtrW(w.hwnd, GWLP_HWNDPARENT) };
                    if cur_owner == 0 || unsafe { IsWindow(cur_owner) } == 0 {
                        let new_owner = crate::desktop_host::find_desktop_owner();
                        if new_owner != 0 {
                            unsafe { SetWindowLongPtrW(w.hwnd, GWLP_HWNDPARENT, new_owner) };
                        }
                    }
                }
            }
            self.last_shared_tick_ms = now_ms;
        }
        let panel_vis = self.panel_visible;
        let Self {
            widgets,
            sampler,
            audio_watcher,
            audio_bands,
            render_cache,
            ..
        } = self;
        let Some(w) = widgets.get_mut(widget_idx) else {
            return;
        };
        if w.has_audio_bands {
            if let Some(aw) = audio_watcher.as_ref() {
                aw.set_active(panel_vis);
                *audio_bands = aw.snapshot();
            }
            let want_ms = if audio_bands.active || sampler.media.is_playing {
                33
            } else {
                w.skin.update_ms
            };
            if want_ms != w.active_timer_ms {
                w.active_timer_ms = want_ms;
                unsafe { SetTimer(w.hwnd, TIMER_WIDGET_UPDATE, want_ms, ptr::null()) };
            }
        }
        let mut snap = SnapshotContext::capture();
        evaluate_measures(
            &w.skin.measures,
            sampler,
            &mut snap,
            &mut w.samples,
            w.max_history,
        );
        render_skin(
            &mut w.surface,
            &w.skin,
            &w.samples,
            &sampler.devices,
            &sampler.media,
            audio_bands,
            w.hovered_meter,
            w.render_scale,
            render_cache,
        );
        w.surface.present(w.hwnd, w.screen_x, w.screen_y);
    }

    pub fn toggle_peek(&mut self) {
        if !self.panel_visible {
            self.panel_visible = true;
            self.peeking = true;
        } else {
            self.peeking = !self.peeking;
        }
        for w in &self.widgets {
            let insert_after = if self.peeking {
                HWND_TOPMOST
            } else {
                match w.skin.position {
                    PositionMode::Topmost => HWND_TOPMOST,
                    PositionMode::Normal => HWND_TOP,
                    PositionMode::Desktop => HWND_BOTTOM,
                }
            };
            unsafe {
                if !self.peeking && w.skin.position != PositionMode::Topmost {
                    SetWindowPos(
                        w.hwnd,
                        HWND_NOTOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                    );
                }
                SetWindowPos(
                    w.hwnd,
                    insert_after,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER,
                );
            }
        }
    }

    pub fn toggle_panel_visibility(&mut self) {
        self.panel_visible = !self.panel_visible;
        if !self.panel_visible {
            self.peeking = false;
        }
        for w in &self.widgets {
            unsafe {
                ShowWindow(w.hwnd, if self.panel_visible { SW_SHOWNA } else { SW_HIDE });
                if self.panel_visible {
                    let insert_after = match w.skin.position {
                        PositionMode::Topmost => HWND_TOPMOST,
                        PositionMode::Normal => HWND_TOP,
                        PositionMode::Desktop => HWND_BOTTOM,
                    };
                    SetWindowPos(
                        w.hwnd,
                        insert_after,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                    );
                }
            }
        }
    }

    /// Returns true if the caller may still repaint the originating widget.
    pub fn execute_button_action(&mut self, action: ButtonAction) -> bool {
        match action {
            ButtonAction::Prev => {
                send_media_action(MediaAction::Prev);
                self.nudge_media();
                true
            }
            ButtonAction::PlayPause => {
                send_media_action(MediaAction::PlayPause);
                self.sampler.media.is_playing = !self.sampler.media.is_playing;
                self.nudge_media();
                true
            }
            ButtonAction::Next => {
                send_media_action(MediaAction::Next);
                self.nudge_media();
                true
            }
            ButtonAction::Peek => {
                self.toggle_peek();
                true
            }
            ButtonAction::Reload => {
                if self.tray_hwnd != 0 {
                    unsafe { PostMessageW(self.tray_hwnd, WM_RELOAD_SKINS, 0, 0) };
                } else {
                    self.reload_skins(false);
                }
                false
            }
        }
    }

    fn nudge_media(&mut self) {
        if let Some(ref watcher) = self.media_watcher {
            watcher.nudge();
        }
        if self.tray_hwnd != 0 {
            unsafe { SetTimer(self.tray_hwnd, TIMER_MEDIA_NUDGE, 160, ptr::null()) };
        }
    }

    pub fn show_tray_menu(&mut self) {
        self.refresh_startup_cache();
        let mut pt = POINT::default();
        unsafe { GetCursorPos(&mut pt) };
        let menu = unsafe { CreatePopupMenu() };
        if menu == 0 {
            return;
        }

        if let UpdateStatus::Available(m) = self.updater.snapshot() {
            append_menu_item(
                menu,
                MF_STRING | MF_CHECKED,
                CMD_INSTALL_UPDATE,
                &format!("Install Update (v{})", m.version),
            );
            unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null()) };
        }
        append_menu_item(
            menu,
            MF_STRING,
            CMD_CONTROL_CENTER,
            "Open Control Center (Ctrl+Alt+O)",
        );
        unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null()) };
        append_menu_item(
            menu,
            MF_STRING | if self.peeking { MF_CHECKED } else { 0 },
            CMD_PEEK,
            "Peek Widgets Over Windows (Ctrl+Alt+W)",
        );
        append_menu_item(
            menu,
            MF_STRING | if !self.panel_visible { MF_CHECKED } else { 0 },
            CMD_TOGGLE_HIDE,
            "Hide All Widgets (Ctrl+Alt+H)",
        );
        unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null()) };
        append_menu_item(menu, MF_STRING, CMD_RELOAD, "Reload All Skins");
        append_menu_item(
            menu,
            MF_STRING | if self.global_locked { MF_CHECKED } else { 0 },
            CMD_LOCK_ALL,
            "Lock All Widgets",
        );
        append_menu_item(
            menu,
            MF_STRING | if self.grid_snap_px > 0 { MF_CHECKED } else { 0 },
            CMD_GRID_TOGGLE,
            &format!(
                "Snap to Grid ({})",
                match self.grid_snap_px {
                    0 => "Off",
                    20 => "20px",
                    _ => "12px",
                }
            ),
        );
        append_menu_item(menu, MF_STRING, CMD_AUTO_ALIGN, "Auto-Align Widgets");
        append_menu_item(menu, MF_STRING, CMD_OPEN_SKINS, "Open Skins Folder");

        // Live Wallpaper Submenu
        self.wallpaper_files = list_wallpapers(&self.wallpapers_dir);
        let wp_menu = unsafe { CreatePopupMenu() };
        if wp_menu != 0 {
            if let Some(ref wp) = self.wallpaper {
                append_menu_item(
                    wp_menu,
                    MF_STRING | if wp.config.enabled { MF_CHECKED } else { 0 },
                    CMD_WP_TOGGLE,
                    "Enable Live Wallpaper",
                );
                let pause_label = match wp.current_pause_reason() {
                    crate::desktop_host::PauseReason::FullscreenApp => {
                        "Pause Wallpaper (Auto-Paused: Fullscreen)"
                    }
                    crate::desktop_host::PauseReason::OnBattery => {
                        "Pause Wallpaper (Auto-Paused: Battery)"
                    }
                    _ => "Pause Wallpaper (Ctrl+Alt+P)",
                };
                append_menu_item(
                    wp_menu,
                    MF_STRING | if wp.user_paused { MF_CHECKED } else { 0 },
                    CMD_WP_PAUSE,
                    pause_label,
                );
                append_menu_item(
                    wp_menu,
                    MF_STRING | if wp.config.pause_on_fullscreen { MF_CHECKED } else { 0 },
                    CMD_WP_FULLSCREEN,
                    "Auto-Pause on Fullscreen / Maximized",
                );
                append_menu_item(
                    wp_menu,
                    MF_STRING | if wp.config.throttle_on_battery { MF_CHECKED } else { 0 },
                    CMD_WP_BATTERY_THROTTLE,
                    "Throttle FPS on Battery (24 FPS)",
                );
                append_menu_item(
                    wp_menu,
                    MF_STRING | if wp.config.pause_on_battery { MF_CHECKED } else { 0 },
                    CMD_WP_BATTERY_PAUSE,
                    "Auto-Pause on Battery",
                );
                append_menu_item(wp_menu, MF_STRING, CMD_WP_OPEN_DIR, "Open Wallpapers Folder");
                if !self.wallpaper_files.is_empty() {
                    unsafe { AppendMenuW(wp_menu, MF_SEPARATOR, 0, ptr::null()) };
                    for (idx, fname) in self.wallpaper_files.iter().enumerate() {
                        let active = wp.config.enabled
                            && wp.config.active.eq_ignore_ascii_case(fname);
                        append_menu_item(
                            wp_menu,
                            MF_STRING | if active { MF_CHECKED } else { 0 },
                            CMD_WP_ITEM_BASE + idx,
                            fname,
                        );
                    }
                }
            }
            let title = to_wide("Live Wallpaper");
            unsafe { AppendMenuW(menu, MF_POPUP, wp_menu as usize, title.as_ptr()) };
        }

        append_menu_item(
            menu,
            MF_STRING | if self.cached_reg_autostart { MF_CHECKED } else { 0 },
            CMD_AUTOSTART,
            "Start with Windows (Registry)",
        );
        append_menu_item(
            menu,
            MF_STRING | if self.cached_logon_task { MF_CHECKED } else { 0 },
            CMD_LOGON_TASK,
            "Instant Boot at Logon (Task Scheduler)",
        );

        if !self.all_skins.is_empty() {
            unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null()) };
            for (idx, skin) in self.all_skins.iter().enumerate() {
                let flags = MF_STRING | if skin.enabled { MF_CHECKED } else { 0 };
                append_menu_item(menu, flags, CMD_SKIN_BASE + idx, &skin.name);
            }
        }

        unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null()) };
        let stats = format!(
            "Boot: {:.1} ms | Exit FastMeter",
            self.boot_ms
        );
        append_menu_item(menu, MF_STRING, CMD_EXIT, &stats);

        unsafe { SetForegroundWindow(self.tray_hwnd) };
        let cmd = unsafe {
            TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
                pt.x,
                pt.y,
                0,
                self.tray_hwnd,
                ptr::null(),
            )
        } as usize;
        unsafe {
            PostMessageW(self.tray_hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
        }

        self.handle_menu_command(cmd, None);
    }

    pub fn show_widget_menu(&mut self, widget_idx: usize) {
        let Some((skin_name, click_through, scale, hwnd)) = self.widgets.get(widget_idx).map(|w| {
            (w.skin.name.clone(), w.skin.click_through, w.skin.scale, w.hwnd)
        }) else {
            return;
        };
        let mut pt = POINT::default();
        unsafe { GetCursorPos(&mut pt) };
        let menu = unsafe { CreatePopupMenu() };
        if menu == 0 {
            return;
        }

        if let UpdateStatus::Available(m) = self.updater.snapshot() {
            append_menu_item(
                menu,
                MF_STRING | MF_CHECKED,
                CMD_INSTALL_UPDATE,
                &format!("Install Update (v{})", m.version),
            );
            unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null()) };
        }
        append_menu_item(
            menu,
            MF_STRING,
            CMD_CONTROL_CENTER,
            "Open Control Center (Ctrl+Alt+O)",
        );
        unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null()) };
        append_menu_item(
            menu,
            MF_STRING | if self.peeking { MF_CHECKED } else { 0 },
            CMD_PEEK,
            "Peek Widgets Over Windows (Ctrl+Alt+W)",
        );
        append_menu_item(
            menu,
            MF_STRING | if !self.panel_visible { MF_CHECKED } else { 0 },
            CMD_TOGGLE_HIDE,
            "Hide All Widgets (Ctrl+Alt+H)",
        );
        unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null()) };
        append_menu_item(menu, MF_STRING, CMD_RELOAD, "Reload All Skins");
        append_menu_item(
            menu,
            MF_STRING | if self.global_locked { MF_CHECKED } else { 0 },
            CMD_LOCK_ALL,
            "Lock All Widgets",
        );
        append_menu_item(
            menu,
            MF_STRING | if self.grid_snap_px > 0 { MF_CHECKED } else { 0 },
            CMD_GRID_TOGGLE,
            &format!(
                "Snap to Grid ({})",
                match self.grid_snap_px {
                    0 => "Off",
                    20 => "20px",
                    _ => "12px",
                }
            ),
        );
        append_menu_item(menu, MF_STRING, CMD_AUTO_ALIGN, "Auto-Align Widgets");
        append_menu_item(
            menu,
            MF_STRING | if click_through { MF_CHECKED } else { 0 },
            CMD_WIDGET_CLICKTHROUGH,
            &format!("Click-Through ({skin_name})"),
        );
        unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null()) };
        append_menu_item(
            menu,
            MF_STRING | if (scale - 0.85).abs() < 0.05 { MF_CHECKED } else { 0 },
            CMD_SCALE_85,
            "Size: Compact (85%)",
        );
        append_menu_item(
            menu,
            MF_STRING | if (scale - 1.0).abs() < 0.05 { MF_CHECKED } else { 0 },
            CMD_SCALE_100,
            "Size: Default (100%)",
        );
        append_menu_item(
            menu,
            MF_STRING | if (scale - 1.15).abs() < 0.05 { MF_CHECKED } else { 0 },
            CMD_SCALE_115,
            "Size: Large (115%)",
        );
        append_menu_item(
            menu,
            MF_STRING | if (scale - 1.30).abs() < 0.05 { MF_CHECKED } else { 0 },
            CMD_SCALE_130,
            "Size: XL (130%)",
        );
        unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null()) };
        append_menu_item(
            menu,
            MF_STRING,
            CMD_WIDGET_HIDE,
            &format!("Disable {skin_name}"),
        );
        unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null()) };
        append_menu_item(menu, MF_STRING, CMD_OPEN_SKINS, "Open Skins Folder");
        append_menu_item(menu, MF_STRING, CMD_EXIT, "Exit FastMeter");

        unsafe { SetForegroundWindow(hwnd) };
        let cmd = unsafe {
            TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
                pt.x,
                pt.y,
                0,
                hwnd,
                ptr::null(),
            )
        } as usize;
        unsafe {
            PostMessageW(hwnd, WM_NULL, 0, 0);
            DestroyMenu(menu);
        }

        self.handle_menu_command(cmd, Some(widget_idx));
    }

    fn queue_or_reload_skins(&mut self) {
        if self.tray_hwnd != 0 {
            unsafe { PostMessageW(self.tray_hwnd, WM_RELOAD_SKINS, 0, 0) };
        } else {
            self.reload_skins(false);
        }
    }

    fn handle_menu_command(&mut self, cmd: usize, widget_idx: Option<usize>) {
        match cmd {
            0 => return,
            CMD_INSTALL_UPDATE => {
                if let UpdateStatus::Available(m) = self.updater.snapshot() {
                    self.updater.download_and_install_async(m, self.tray_hwnd);
                }
                if self.control_center.is_some() {
                    self.repaint_control_center();
                }
                return;
            }
            CMD_CONTROL_CENTER => {
                self.open_control_center();
                return;
            }
            CMD_PEEK => self.toggle_peek(),
            CMD_TOGGLE_HIDE => self.toggle_panel_visibility(),
            CMD_RELOAD => self.queue_or_reload_skins(),
            CMD_LOCK_ALL => self.global_locked = !self.global_locked,
            CMD_GRID_TOGGLE => self.cycle_grid_snap(),
            CMD_AUTO_ALIGN => self.auto_align_widgets(),
            CMD_OPEN_SKINS => open_folder_in_explorer(&self.skins_dir),
            CMD_AUTOSTART => {
                toggle_autostart();
                self.cached_reg_autostart = is_autostart_enabled();
            }
            CMD_LOGON_TASK => {
                toggle_logon_task();
                self.cached_logon_task = is_logon_task_enabled();
            }
            CMD_SCALE_85 | CMD_SCALE_100 | CMD_SCALE_115 | CMD_SCALE_130 => {
                if let Some(w) = widget_idx.and_then(|i| self.widgets.get(i)) {
                    let new_scale = match cmd {
                        CMD_SCALE_85 => "0.85",
                        CMD_SCALE_115 => "1.15",
                        CMD_SCALE_130 => "1.30",
                        _ => "1.0",
                    };
                    let path = w.skin.path.clone();
                    let _ = update_widget_keys_in_ini(&path, &[("Scale", new_scale.to_string())]);
                    self.queue_or_reload_skins();
                }
            }
            CMD_WP_TOGGLE => {
                if let Some(ref mut wp) = self.wallpaper {
                    wp.toggle_enabled();
                }
            }
            CMD_WP_PAUSE => {
                if let Some(ref mut wp) = self.wallpaper {
                    wp.toggle_pause();
                }
            }
            CMD_WP_FULLSCREEN => {
                if let Some(ref mut wp) = self.wallpaper {
                    wp.config.pause_on_fullscreen = !wp.config.pause_on_fullscreen;
                    wp.sync_config();
                }
            }
            CMD_WP_BATTERY_THROTTLE => {
                if let Some(ref mut wp) = self.wallpaper {
                    wp.config.throttle_on_battery = !wp.config.throttle_on_battery;
                    wp.sync_config();
                }
            }
            CMD_WP_BATTERY_PAUSE => {
                if let Some(ref mut wp) = self.wallpaper {
                    wp.config.pause_on_battery = !wp.config.pause_on_battery;
                    wp.sync_config();
                }
            }
            CMD_WP_OPEN_DIR => open_folder_in_explorer(&self.wallpapers_dir),
            c if c >= CMD_WP_ITEM_BASE && c < CMD_WP_ITEM_BASE + self.wallpaper_files.len() => {
                let name = self.wallpaper_files[c - CMD_WP_ITEM_BASE].clone();
                if let Some(ref mut wp) = self.wallpaper {
                    wp.set_active(&name);
                }
            }
            CMD_EXIT => unsafe { PostQuitMessage(0) },
            CMD_WIDGET_CLICKTHROUGH => {
                if let Some(w) = widget_idx.and_then(|i| self.widgets.get_mut(i)) {
                    w.skin.click_through = !w.skin.click_through;
                    let _ = update_widget_keys_in_ini(
                        &w.skin.path,
                        &[("ClickThrough", if w.skin.click_through { "1" } else { "0" }.to_string())],
                    );
                    let ex = unsafe { GetWindowLongPtrW(w.hwnd, GWL_EXSTYLE) } as DWORD;
                    let new_ex = if w.skin.click_through {
                        ex | WS_EX_TRANSPARENT
                    } else {
                        ex & !WS_EX_TRANSPARENT
                    };
                    unsafe {
                        SetWindowLongPtrW(w.hwnd, GWL_EXSTYLE, new_ex as isize);
                        SetWindowPos(
                            w.hwnd,
                            0,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE
                                | SWP_NOSIZE
                                | SWP_NOZORDER
                                | SWP_NOACTIVATE
                                | SWP_FRAMECHANGED,
                        );
                    }
                }
            }
            CMD_WIDGET_HIDE => {
                if let Some(w) = widget_idx.and_then(|i| self.widgets.get(i)) {
                    let path = w.skin.path.clone();
                    let _ = update_widget_keys_in_ini(&path, &[("Enabled", "0".to_string())]);
                    self.queue_or_reload_skins();
                }
            }
            c if c >= CMD_SKIN_BASE && c < CMD_SKIN_BASE + self.all_skins.len() => {
                let idx = c - CMD_SKIN_BASE;
                let skin = &self.all_skins[idx];
                let new_val = if skin.enabled { "0" } else { "1" };
                let _ = update_widget_keys_in_ini(&skin.path, &[("Enabled", new_val.to_string())]);
                self.queue_or_reload_skins();
            }
            _ => {}
        }
        if self.control_center.is_some() {
            self.repaint_control_center();
        }
    }

    pub fn open_or_toggle_control_center(&mut self) {
        if self.control_center.is_some() {
            self.close_control_center();
        } else {
            self.open_control_center();
        }
    }

    pub fn open_control_center(&mut self) {
        self.refresh_startup_cache();
        self.wallpaper_files = list_wallpapers(&self.wallpapers_dir);
        if let Some(ref cc) = self.control_center {
            let hwnd = cc.hwnd;
            self.repaint_control_center();
            unsafe {
                SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
                SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
                ShowWindow(hwnd, SW_SHOW);
                SetForegroundWindow(hwnd);
            }
            return;
        }

        let mut cursor_pt = POINT::default();
        unsafe { GetCursorPos(&mut cursor_pt) };
        let work_rc = query_work_area_for_point(cursor_pt);
        let init_x = work_rc.left + ((work_rc.right - work_rc.left) - CC_WIDTH) / 2;
        let init_y = work_rc.top + ((work_rc.bottom - work_rc.top) - CC_HEIGHT) / 2;

        let title = to_wide("FastMeter Control Center");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW,
                self.cc_class_wide.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                init_x,
                init_y,
                CC_WIDTH,
                CC_HEIGHT,
                0,
                0,
                self.hinstance,
                ptr::null(),
            )
        };
        if hwnd == 0 {
            return;
        }

        let dpi = unsafe { GetDpiForWindow(hwnd) };
        let dpi_scale = if dpi > 0 { (dpi as f32) / 96.0 } else { 1.0 };
        let phys_w = ((CC_WIDTH as f32) * dpi_scale).round().max(1.0) as i32;
        let phys_h = ((CC_HEIGHT as f32) * dpi_scale).round().max(1.0) as i32;

        let Some(surface) = LayeredSurface::new(phys_w, phys_h) else {
            unsafe { DestroyWindow(hwnd) };
            return;
        };

        let sx = work_rc.left + ((work_rc.right - work_rc.left) - phys_w).max(0) / 2;
        let sy = work_rc.top + ((work_rc.bottom - work_rc.top) - phys_h).max(0) / 2;

        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, self as *mut AppState as isize);
        }

        self.control_center = Some(ControlCenterWindow {
            hwnd,
            surface,
            dpi_scale,
            screen_x: sx,
            screen_y: sy,
            tab: CcTab::Wallpapers,
            scroll_y: 0.0,
            max_scroll: 0.0,
            hovered_idx: None,
            hit_boxes: Vec::new(),
            dragging: false,
            drag_offset: POINT::default(),
            tracking_leave: false,
            clip_y: None,
        });

        self.repaint_control_center();
        unsafe {
            SetWindowPos(hwnd, HWND_TOPMOST, sx, sy, phys_w, phys_h, SWP_SHOWWINDOW);
            SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
        }
    }

    pub fn close_control_center(&mut self) {
        if let Some(cc) = self.control_center.take() {
            unsafe {
                SetWindowLongPtrW(cc.hwnd, GWLP_USERDATA, 0);
                DestroyWindow(cc.hwnd);
            }
        }
    }

    pub fn repaint_control_center(&mut self) {
        if self.control_center.is_none() {
            return;
        }
        let app_mem_mb = SnapshotContext::capture().get_app_mem_mb();
        let update_status = self.updater.snapshot();

        let Some(ref mut cc) = self.control_center else {
            return;
        };
        let wp_cfg = self.wallpaper.as_ref().map(|w| &w.config);
        let wp_user_paused = self.wallpaper.as_ref().map(|w| w.user_paused).unwrap_or(false);
        let wp_pause_reason = self
            .wallpaper
            .as_ref()
            .map(|w| w.current_pause_reason())
            .unwrap_or(crate::desktop_host::PauseReason::None);
        let wp_error = self.wallpaper.as_ref().and_then(|w| w.last_error());

        let vm = CcViewModel {
            tab: cc.tab,
            scroll_y: cc.scroll_y,
            hovered_idx: cc.hovered_idx,
            peeking: self.peeking,
            panel_visible: self.panel_visible,
            global_locked: self.global_locked,
            grid_snap_px: self.grid_snap_px,
            boot_ms: self.boot_ms,
            app_mem_mb,
            skins: &self.all_skins,
            wp_cfg,
            wp_user_paused,
            wp_pause_reason,
            wp_error: wp_error.as_deref(),
            wp_files: &self.wallpaper_files,
            logon_task_enabled: self.cached_logon_task,
            reg_startup_enabled: self.cached_reg_autostart,
            hotkey_failures: &self.hotkey_failures,
            update_status: &update_status,
        };
        render_control_center(cc, &vm, &mut self.render_cache);
    }

    pub fn handle_cc_action(&mut self, action: CcAction) {
        match action {
            CcAction::Close => {
                self.close_control_center();
                return;
            }
            CcAction::SwitchTab(tab) => {
                if matches!(tab, CcTab::Wallpapers) {
                    self.wallpaper_files = list_wallpapers(&self.wallpapers_dir);
                }
                if let Some(ref mut cc) = self.control_center {
                    cc.tab = tab;
                    cc.scroll_y = 0.0;
                    cc.hovered_idx = None;
                }
            }
            CcAction::TogglePeek => self.toggle_peek(),
            CcAction::TogglePanelHide => self.toggle_panel_visibility(),
            CcAction::ToggleWpEnabled => {
                if let Some(ref mut wp) = self.wallpaper {
                    wp.toggle_enabled();
                }
            }
            CcAction::ToggleWpPause => {
                if let Some(ref mut wp) = self.wallpaper {
                    wp.toggle_pause();
                }
            }
            CcAction::ToggleWpFullscreen => {
                if let Some(ref mut wp) = self.wallpaper {
                    wp.config.pause_on_fullscreen = !wp.config.pause_on_fullscreen;
                    wp.sync_config();
                }
            }
            CcAction::ToggleWpBatteryThrottle => {
                if let Some(ref mut wp) = self.wallpaper {
                    wp.config.throttle_on_battery = !wp.config.throttle_on_battery;
                    wp.sync_config();
                }
            }
            CcAction::ToggleWpBatteryPause => {
                if let Some(ref mut wp) = self.wallpaper {
                    wp.config.pause_on_battery = !wp.config.pause_on_battery;
                    wp.sync_config();
                }
            }
            CcAction::OpenWallpapersDir => open_folder_in_explorer(&self.wallpapers_dir),
            CcAction::SelectWallpaper(name) => {
                if let Some(ref mut wp) = self.wallpaper {
                    wp.set_active(&name);
                }
            }
            CcAction::ToggleLockAll => self.global_locked = !self.global_locked,
            CcAction::CycleGridSnap => self.cycle_grid_snap(),
            CcAction::AutoAlignWidgets => self.auto_align_widgets(),
            CcAction::ReloadSkins => {
                self.reload_skins(false);
                self.wallpaper_files = list_wallpapers(&self.wallpapers_dir);
            }
            CcAction::OpenSkinsDir => open_folder_in_explorer(&self.skins_dir),
            CcAction::ToggleSkinEnabled(idx) => {
                if let Some(skin) = self.all_skins.get(idx) {
                    let new_val = if skin.enabled { "0" } else { "1" };
                    let _ = update_widget_keys_in_ini(&skin.path, &[("Enabled", new_val.to_string())]);
                    self.reload_skins(false);
                }
            }
            CcAction::ToggleSkinClickThrough(idx) => {
                if let Some(skin) = self.all_skins.get(idx) {
                    let new_val = if skin.click_through { "0" } else { "1" };
                    let _ = update_widget_keys_in_ini(
                        &skin.path,
                        &[("ClickThrough", new_val.to_string())],
                    );
                    self.reload_skins(false);
                }
            }
            CcAction::SetSkinScale(idx, pct) => {
                if let Some(skin) = self.all_skins.get(idx) {
                    let scale_str = match pct {
                        85 => "0.85",
                        115 => "1.15",
                        130 => "1.30",
                        _ => "1.0",
                    };
                    let _ =
                        update_widget_keys_in_ini(&skin.path, &[("Scale", scale_str.to_string())]);
                    self.reload_skins(false);
                }
            }
            CcAction::ToggleLogonTask => {
                toggle_logon_task();
                self.cached_logon_task = is_logon_task_enabled();
            }
            CcAction::ToggleRegistryStartup => {
                toggle_autostart();
                self.cached_reg_autostart = is_autostart_enabled();
            }
            CcAction::CheckUpdates => {
                self.updater.check_async(self.exe_dir(), self.tray_hwnd);
            }
            CcAction::InstallUpdate => {
                if let UpdateStatus::Available(m) = self.updater.snapshot() {
                    self.updater.download_and_install_async(m, self.tray_hwnd);
                }
            }
        }
        self.repaint_control_center();
    }

    pub fn cycle_grid_snap(&mut self) {
        self.grid_snap_px = match self.grid_snap_px {
            12 => 20,
            20 => 0,
            _ => 12,
        };
    }

    pub fn auto_align_widgets(&mut self) {
        if self.widgets.is_empty() {
            return;
        }
        // Group widgets by monitor handle so multi-monitor layouts stay on their respective display.
        let mut by_mon: Vec<(isize, RECT, f32, Vec<usize>)> = Vec::new();
        for (idx, w) in self.widgets.iter().enumerate() {
            let mon = unsafe { MonitorFromWindow(w.hwnd, MONITOR_DEFAULTTONEAREST) };
            let work = query_work_area_for_hwnd(w.hwnd);
            if let Some(group) = by_mon.iter_mut().find(|g| g.0 == mon) {
                group.3.push(idx);
            } else {
                by_mon.push((mon, work, w.dpi_scale, vec![idx]));
            }
        }
        for (_, work, dpi_scale, indices) in by_mon {
            let sizes: Vec<(i32, i32)> = indices
                .iter()
                .map(|&i| (self.widgets[i].surface.width, self.widgets[i].surface.height))
                .collect();
            let positions = compute_auto_arrange(&sizes, work, dpi_scale);
            for (&i, (nx, ny)) in indices.iter().zip(positions) {
                let w = &mut self.widgets[i];
                w.screen_x = nx;
                w.screen_y = ny;
                unsafe {
                    SetWindowPos(
                        w.hwnd,
                        0,
                        nx,
                        ny,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                let lx = to_logical_coord(nx, w.dpi_scale);
                let ly = to_logical_coord(ny, w.dpi_scale);
                w.skin.x = lx;
                w.skin.y = ly;
                let _ = update_widget_keys_in_ini(
                    &w.skin.path,
                    &[("X", lx.to_string()), ("Y", ly.to_string())],
                );
            }
        }
    }
    fn finish_widget_drag(&mut self, widget_idx: usize, release_capture: bool) {
        self.grid_overlay = None;
        let Some(w) = self.widgets.get_mut(widget_idx) else {
            return;
        };
        if !w.dragging {
            return;
        }
        w.dragging = false;
        if release_capture {
            unsafe { ReleaseCapture() };
        }
        let lx = to_logical_coord(w.screen_x, w.dpi_scale);
        let ly = to_logical_coord(w.screen_y, w.dpi_scale);
        w.skin.x = lx;
        w.skin.y = ly;
        let _ = update_widget_keys_in_ini(
            &w.skin.path,
            &[("X", lx.to_string()), ("Y", ly.to_string())],
        );
    }
}

#[inline]
fn resolve_clamped_coord_in_rect(
    val: i32,
    range_start: i32,
    range_end: i32,
    widget_dim: i32,
    dpi_scale: f32,
) -> i32 {
    let scaled = ((val as f32) * dpi_scale).round() as i32;
    let raw = if val < 0 {
        range_end + scaled
    } else if val >= range_start {
        scaled
    } else {
        range_start + scaled
    };
    let max_pos = (range_end - widget_dim).max(range_start);
    raw.clamp(range_start, max_pos)
}

#[inline]
fn to_logical_coord(screen_pos: i32, dpi_scale: f32) -> i32 {
    ((screen_pos as f32) / dpi_scale).round() as i32
}

fn append_menu_item(menu: HMENU, flags: UINT, id: usize, label: &str) {
    let wide = to_wide(label);
    unsafe { AppendMenuW(menu, flags, id, wide.as_ptr()) };
}

fn open_folder_in_explorer(dir: &Path) {
    let op = to_wide("open");
    let path = to_wide(&dir.to_string_lossy());
    unsafe {
        ShellExecuteW(0, op.as_ptr(), path.as_ptr(), ptr::null(), ptr::null(), SW_SHOW);
    }
}

pub fn is_autostart_enabled() -> bool {
    let subkey = to_wide(RUN_REG_KEY);
    let val_name = to_wide(RUN_VALUE_NAME);
    let mut hkey: HKEY = 0;
    let res = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
    if res != 0 {
        return false;
    }
    let mut ty: DWORD = 0;
    let mut size: DWORD = 0;
    let exists = unsafe {
        RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            ptr::null_mut(),
            &mut ty,
            ptr::null_mut(),
            &mut size,
        )
    } == 0;
    unsafe { RegCloseKey(hkey) };
    exists
}

pub fn enable_registry_startup() -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let subkey = to_wide(RUN_REG_KEY);
    let val_name = to_wide(RUN_VALUE_NAME);
    let mut hkey: HKEY = 0;
    let res = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey) };
    if res != 0 {
        return false;
    }
    let cmd = format!("\"{}\"", exe.display());
    let wide = to_wide(&cmd);
    let byte_len = (wide.len() * 2) as DWORD;
    let ok = unsafe {
        RegSetValueExW(
            hkey,
            val_name.as_ptr(),
            0,
            REG_SZ,
            wide.as_ptr() as *const u8,
            byte_len,
        )
    } == 0;
    unsafe { RegCloseKey(hkey) };
    ok
}

pub fn disable_registry_startup() -> bool {
    let subkey = to_wide(RUN_REG_KEY);
    let val_name = to_wide(RUN_VALUE_NAME);
    let mut hkey: HKEY = 0;
    let res = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey) };
    if res != 0 {
        return false;
    }
    let ok = unsafe { RegDeleteValueW(hkey, val_name.as_ptr()) } == 0;
    unsafe { RegCloseKey(hkey) };
    ok
}

fn toggle_autostart() {
    if is_autostart_enabled() {
        disable_registry_startup();
    } else {
        enable_registry_startup();
    }
}

pub fn is_logon_task_enabled() -> bool {
    Command::new("schtasks")
        .args(["/Query", "/TN", TASK_NAME])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .is_ok_and(|o| o.status.success())
}

pub fn enable_logon_task() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let tr = format!("\"{}\"", exe.display());
    let out = Command::new("schtasks")
        .args(["/Create", "/TN", TASK_NAME, "/TR", &tr, "/SC", "ONLOGON", "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        Err(format!("{}{}", err.trim(), stdout.trim()))
    }
}

pub fn disable_logon_task() -> Result<(), String> {
    let out = Command::new("schtasks")
        .args(["/Delete", "/TN", TASK_NAME, "/F"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err.trim().to_string())
    }
}

fn toggle_logon_task() {
    if is_logon_task_enabled() {
        let _ = disable_logon_task();
    } else {
        let _ = enable_logon_task();
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let app_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut AppState;
    if !app_ptr.is_null() {
        if msg == WM_TRAYICON {
            let ev = (lparam as u32) & 0xFFFF;
            if ev == WM_LBUTTONUP {
                unsafe { (*app_ptr).open_control_center() };
                return 0;
            } else if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                unsafe { (*app_ptr).show_tray_menu() };
                return 0;
            }
        } else if msg == WM_OPEN_CONTROL_CENTER {
            unsafe { (*app_ptr).open_control_center() };
            return 0;
        } else if msg == WM_RELOAD_SKINS {
            unsafe { (*app_ptr).reload_skins(false) };
            return 0;
        } else if msg == WM_UPDATE_NOTIFY {
            if wparam == 1 {
                unsafe { PostQuitMessage(0) };
            } else {
                unsafe {
                    let app = &mut *app_ptr;
                    if let UpdateStatus::Available(m) = app.updater.snapshot() {
                        if app.last_notified_update.as_deref() != Some(m.version.as_str()) {
                            app.last_notified_update = Some(m.version.clone());
                            app.show_update_toast(&m.version);
                        }
                    }
                    if app.control_center.is_some() {
                        app.repaint_control_center();
                    }
                }
            }
            return 0;
        } else if msg == WM_TIMER && wparam == TIMER_AUTO_UPDATE_INIT {
            unsafe {
                KillTimer(hwnd, TIMER_AUTO_UPDATE_INIT);
                (*app_ptr).trigger_background_update_check();
            }
            return 0;
        } else if msg == WM_TIMER && wparam == TIMER_AUTO_UPDATE_PERIODIC {
            unsafe { (*app_ptr).trigger_background_update_check() };
            return 0;
        } else if msg == WM_TIMER && wparam == TIMER_POST_BOOT_REFRESH {
            unsafe {
                KillTimer(hwnd, TIMER_POST_BOOT_REFRESH);
                (*app_ptr).refresh_all_widgets_now();
            }
            return 0;
        } else if msg == WM_TIMER && wparam == TIMER_MEDIA_NUDGE {
            unsafe {
                KillTimer(hwnd, TIMER_MEDIA_NUDGE);
                (*app_ptr).refresh_all_widgets_now();
            }
            return 0;
        } else if msg == WM_HOTKEY {
            match wparam as i32 {
                HOTKEY_PEEK | HOTKEY_PEEK_ALT => unsafe { (*app_ptr).toggle_peek() },
                HOTKEY_TOGGLE_HIDE => unsafe { (*app_ptr).toggle_panel_visibility() },
                HOTKEY_WP_PAUSE => unsafe {
                    if let Some(ref mut wp) = (*app_ptr).wallpaper {
                        wp.toggle_pause();
                    }
                },
                HOTKEY_CONTROL_CENTER => unsafe {
                    (*app_ptr).open_or_toggle_control_center();
                },
                _ => {}
            }
            unsafe {
                if (*app_ptr).control_center.is_some() && wparam as i32 != HOTKEY_CONTROL_CENTER {
                    (*app_ptr).repaint_control_center();
                }
            }
            return 0;
        }
    }
    if msg == WM_DESTROY {
        unsafe { PostQuitMessage(0) };
        return 0;
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn hit_test_button(w: &WidgetInstance, client_x: i32, client_y: i32) -> Option<(usize, ButtonAction)> {
    let lx = (client_x as f32) / w.render_scale;
    let ly = (client_y as f32) / w.render_scale;
    for (idx, meter) in w.skin.meters.iter().enumerate() {
        if let MeterKind::Button { action, .. } = meter.kind {
            if lx >= meter.x && lx <= meter.x + meter.w && ly >= meter.y && ly <= meter.y + meter.h
            {
                return Some((idx, action));
            }
        }
    }
    None
}

unsafe extern "system" fn widget_wnd_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let app_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut AppState;
    if app_ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    if msg == WM_DESTROY {
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
        return 0;
    }

    let app = unsafe { &mut *app_ptr };
    let Some(widget_idx) = app.widget_index_by_hwnd(hwnd) else {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };

    match msg {
        WM_TIMER if wparam == TIMER_WIDGET_UPDATE => {
            app.tick_widget(widget_idx);
            0
        }
        WM_SYSCOMMAND => {
            if app.widgets[widget_idx].skin.position == PositionMode::Desktop
                && (wparam & 0xFFF0) == SC_MINIMIZE
            {
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_WINDOWPOSCHANGING => {
            if !app.peeking && app.widgets[widget_idx].skin.position == PositionMode::Desktop {
                let wp = lparam as *mut WINDOWPOS;
                if !wp.is_null() && unsafe { ((*wp).flags & SWP_NOZORDER) == 0 } {
                    unsafe {
                        (*wp).hwndInsertAfter = HWND_BOTTOM;
                    }
                }
            }
            0
        }
        WM_SETCURSOR => {
            let w = &app.widgets[widget_idx];
            let mut pt = POINT::default();
            unsafe { GetCursorPos(&mut pt) };
            let cx = pt.x - w.screen_x;
            let cy = pt.y - w.screen_y;
            let cursor_id = if hit_test_button(w, cx, cy).is_some() {
                IDC_HAND
            } else {
                IDC_ARROW
            };
            unsafe {
                let hcur = LoadCursorW(0, cursor_id as *const u16);
                SetCursor(hcur);
            }
            1
        }
        WM_LBUTTONDOWN => {
            let cx = (lparam & 0xFFFF) as i16 as i32;
            let cy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            if let Some((_, action)) = hit_test_button(&app.widgets[widget_idx], cx, cy) {
                if app.execute_button_action(action) {
                    app.repaint_single_widget(widget_idx);
                }
                return 0;
            }
            let can_drag = app.widgets[widget_idx].skin.draggable && !app.global_locked;
            if can_drag {
                let mut pt = POINT::default();
                unsafe {
                    GetCursorPos(&mut pt);
                    SetCapture(hwnd);
                }
                let (wx, wy, ww, wh, dpi_scale) = {
                    let w = &mut app.widgets[widget_idx];
                    w.dragging = true;
                    w.drag_offset = POINT {
                        x: pt.x - w.screen_x,
                        y: pt.y - w.screen_y,
                    };
                    (w.screen_x, w.screen_y, w.surface.width, w.surface.height, w.dpi_scale)
                };
                if app.grid_overlay.is_none() {
                    if let Some(mut ov) = GridOverlay::create(
                        app.hinstance,
                        &app.grid_class_wide,
                        pt,
                        dpi_scale,
                    ) {
                        let drag_rect = SnapRect { x: wx, y: wy, w: ww, h: wh };
                        let alt_bypass = unsafe { GetKeyState(VK_MENU) } < 0;
                        let snap = crate::grid::SnapResult {
                            x: wx,
                            y: wy,
                            guides: Vec::new(),
                            snapped_kind: None,
                        };
                        ov.render(
                            app.grid_snap_px,
                            drag_rect,
                            &snap,
                            alt_bypass,
                            &mut app.render_cache,
                        );
                        app.grid_overlay = Some(ov);
                    }
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            if app.widgets[widget_idx].dragging {
                let mut pt = POINT::default();
                unsafe { GetCursorPos(&mut pt) };
                let raw_x = pt.x - app.widgets[widget_idx].drag_offset.x;
                let raw_y = pt.y - app.widgets[widget_idx].drag_offset.y;

                let mut others = Vec::with_capacity(app.widgets.len());
                for other in &app.widgets {
                    if other.hwnd != hwnd {
                        others.push(SnapRect {
                            x: other.screen_x,
                            y: other.screen_y,
                            w: other.surface.width,
                            h: other.surface.height,
                        });
                    }
                }
                let cur_work = query_work_area_for_point(pt);
                if let Some(ref ov) = app.grid_overlay {
                    if ov.work_rect != cur_work {
                        let dpi_scale = app.widgets[widget_idx].dpi_scale;
                        app.grid_overlay =
                            GridOverlay::create(app.hinstance, &app.grid_class_wide, pt, dpi_scale);
                    }
                }
                let work_rect = app
                    .grid_overlay
                    .as_ref()
                    .map(|ov| ov.work_rect)
                    .unwrap_or(cur_work);
                let alt_bypass = unsafe { GetKeyState(VK_MENU) } < 0;
                let snap = {
                    let w = &app.widgets[widget_idx];
                    compute_snap(
                        raw_x,
                        raw_y,
                        w.surface.width,
                        w.surface.height,
                        work_rect,
                        w.dpi_scale,
                        app.grid_snap_px,
                        &others,
                        alt_bypass,
                    )
                };
                let drag_rect = {
                    let w = &mut app.widgets[widget_idx];
                    w.screen_x = snap.x;
                    w.screen_y = snap.y;
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            0,
                            w.screen_x,
                            w.screen_y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    SnapRect {
                        x: w.screen_x,
                        y: w.screen_y,
                        w: w.surface.width,
                        h: w.surface.height,
                    }
                };
                if let Some(ref mut ov) = app.grid_overlay {
                    ov.render(
                        app.grid_snap_px,
                        drag_rect,
                        &snap,
                        alt_bypass,
                        &mut app.render_cache,
                    );
                }
            } else {
                let need_repaint = {
                    let w = &mut app.widgets[widget_idx];
                    if !w.tracking_leave {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as DWORD,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        unsafe { TrackMouseEvent(&mut tme) };
                        w.tracking_leave = true;
                    }
                    let cx = (lparam & 0xFFFF) as i16 as i32;
                    let cy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                    let hit = hit_test_button(w, cx, cy).map(|(idx, _)| idx);
                    if hit != w.hovered_meter {
                        w.hovered_meter = hit;
                        true
                    } else {
                        false
                    }
                };
                if need_repaint {
                    app.repaint_single_widget(widget_idx);
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            let need_repaint = {
                let w = &mut app.widgets[widget_idx];
                w.tracking_leave = false;
                if w.hovered_meter.is_some() {
                    w.hovered_meter = None;
                    true
                } else {
                    false
                }
            };
            if need_repaint {
                app.repaint_single_widget(widget_idx);
            }
            0
        }
        WM_LBUTTONUP => {
            app.finish_widget_drag(widget_idx, true);
            0
        }
        WM_CAPTURECHANGED => {
            app.finish_widget_drag(widget_idx, false);
            0
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam & 0xFFFF) as u32;
            let dpi_scale = if new_dpi > 0 { (new_dpi as f32) / 96.0 } else { 1.0 };
            let suggested = lparam as *const RECT;
            let resized = {
                let w = &mut app.widgets[widget_idx];
                w.dpi_scale = dpi_scale;
                w.render_scale = dpi_scale * w.skin.scale;
                let phys_w = ((w.skin.width as f32) * w.render_scale).round().max(1.0) as i32;
                let phys_h = ((w.skin.height as f32) * w.render_scale).round().max(1.0) as i32;
                if let Some(surface) = LayeredSurface::new(phys_w, phys_h) {
                    w.surface = surface;
                    if !suggested.is_null() {
                        w.screen_x = unsafe { (*suggested).left };
                        w.screen_y = unsafe { (*suggested).top };
                    }
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            0,
                            w.screen_x,
                            w.screen_y,
                            phys_w,
                            phys_h,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    true
                } else {
                    false
                }
            };
            if resized {
                app.repaint_single_widget(widget_idx);
            }
            0
        }
        WM_RBUTTONUP => {
            app.show_widget_menu(widget_idx);
            0
        }
        WM_ERASEBKGND => 1,
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe extern "system" fn cc_wnd_proc(
    hwnd: HWND,
    msg: UINT,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let app_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut AppState;
    if app_ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    match msg {
        WM_SETCURSOR => {
            let hovered = unsafe {
                (*app_ptr)
                    .control_center
                    .as_ref()
                    .and_then(|cc| cc.hovered_idx)
                    .is_some()
            };
            let cur_id = if hovered { IDC_HAND } else { IDC_ARROW };
            unsafe {
                SetCursor(LoadCursorW(0, cur_id as *const u16));
            }
            1
        }
        WM_MOUSEWHEEL => {
            let app = unsafe { &mut *app_ptr };
            if let Some(ref mut cc) = app.control_center {
                let delta = ((wparam >> 16) & 0xFFFF) as i16 as f32;
                cc.scroll_y = (cc.scroll_y - (delta / 120.0) * 42.0).clamp(0.0, cc.max_scroll);
            }
            app.repaint_control_center();
            if let Some(ref mut cc) = app.control_center {
                let mut pt = POINT::default();
                unsafe { GetCursorPos(&mut pt) };
                let hit = cc.hit_test(pt.x - cc.screen_x, pt.y - cc.screen_y).map(|(i, _)| i);
                if hit != cc.hovered_idx {
                    cc.hovered_idx = hit;
                    app.repaint_control_center();
                }
            }
            0
        }
        WM_DPICHANGED => {
            let app = unsafe { &mut *app_ptr };
            let new_dpi = (wparam & 0xFFFF) as u32;
            let dpi_scale = if new_dpi > 0 { (new_dpi as f32) / 96.0 } else { 1.0 };
            let phys_w = ((CC_WIDTH as f32) * dpi_scale).round().max(1.0) as i32;
            let phys_h = ((CC_HEIGHT as f32) * dpi_scale).round().max(1.0) as i32;
            let suggested = lparam as *const RECT;
            let mut changed = false;
            if let Some(ref mut cc) = app.control_center {
                if let Some(surface) = LayeredSurface::new(phys_w, phys_h) {
                    cc.surface = surface;
                    cc.dpi_scale = dpi_scale;
                    if !suggested.is_null() {
                        cc.screen_x = unsafe { (*suggested).left };
                        cc.screen_y = unsafe { (*suggested).top };
                    }
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            0,
                            cc.screen_x,
                            cc.screen_y,
                            phys_w,
                            phys_h,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    changed = true;
                }
            }
            if changed {
                app.repaint_control_center();
            }
            0
        }
        WM_KEYDOWN => {
            if wparam == VK_ESCAPE {
                unsafe { (*app_ptr).close_control_center() };
                return 0;
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_LBUTTONDOWN => {
            let app = unsafe { &mut *app_ptr };
            let cx = (lparam & 0xFFFF) as i16 as i32;
            let cy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
            let hit = app
                .control_center
                .as_ref()
                .and_then(|cc| cc.hit_test(cx, cy));
            if let Some((_, action)) = hit {
                app.handle_cc_action(action);
                return 0;
            }
            if let Some(ref mut cc) = app.control_center {
                let logical_y = (cy as f32) / cc.dpi_scale.max(0.5);
                if logical_y < 54.0 {
                    let mut pt = POINT::default();
                    unsafe {
                        GetCursorPos(&mut pt);
                        SetCapture(hwnd);
                    }
                    cc.dragging = true;
                    cc.drag_offset = POINT {
                        x: pt.x - cc.screen_x,
                        y: pt.y - cc.screen_y,
                    };
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            let app = unsafe { &mut *app_ptr };
            let mut need_repaint = false;
            if let Some(ref mut cc) = app.control_center {
                if cc.dragging {
                    let mut pt = POINT::default();
                    unsafe { GetCursorPos(&mut pt) };
                    cc.screen_x = pt.x - cc.drag_offset.x;
                    cc.screen_y = pt.y - cc.drag_offset.y;
                    unsafe {
                        SetWindowPos(
                            hwnd,
                            0,
                            cc.screen_x,
                            cc.screen_y,
                            0,
                            0,
                            SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                    return 0;
                }
                if !cc.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as DWORD,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    unsafe { TrackMouseEvent(&mut tme) };
                    cc.tracking_leave = true;
                }
                let cx = (lparam & 0xFFFF) as i16 as i32;
                let cy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                let hit = cc.hit_test(cx, cy).map(|(idx, _)| idx);
                if hit != cc.hovered_idx {
                    cc.hovered_idx = hit;
                    need_repaint = true;
                }
            }
            if need_repaint {
                app.repaint_control_center();
            }
            0
        }
        WM_MOUSELEAVE => {
            let app = unsafe { &mut *app_ptr };
            let mut need_repaint = false;
            if let Some(ref mut cc) = app.control_center {
                cc.tracking_leave = false;
                if cc.hovered_idx.is_some() {
                    cc.hovered_idx = None;
                    need_repaint = true;
                }
            }
            if need_repaint {
                app.repaint_control_center();
            }
            0
        }
        WM_LBUTTONUP | 0x0215 /* WM_CAPTURECHANGED */ => {
            let app = unsafe { &mut *app_ptr };
            if let Some(ref mut cc) = app.control_center {
                if cc.dragging {
                    cc.dragging = false;
                    unsafe { ReleaseCapture() };
                }
            }
            0
        }
        WM_ERASEBKGND => 1,
        WM_CLOSE => {
            unsafe { (*app_ptr).close_control_center() };
            0
        }
        WM_DESTROY => {
            unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
