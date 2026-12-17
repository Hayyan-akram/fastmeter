//! Desktop wallpaper window hosting (Windows 11 24H2/26300+ RaisedDesktop & classic WorkerW)
//! plus fullscreen/maximized & battery auto-pause detection.

use crate::win32::*;
use std::ptr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DesktopHostMode {
    RaisedDesktop,
    ClassicWorkerW,
    FallbackBottom,
}

#[derive(Clone, Debug)]
pub struct DesktopHostInfo {
    pub mode: DesktopHostMode,
    pub progman: HWND,
    pub parent_hwnd: HWND,
    pub def_view: HWND,
    pub worker_w: HWND,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseReason {
    None,
    UserPaused,
    FullscreenApp,
    OnBattery,
}

pub fn probe_desktop_host() -> DesktopHostInfo {
    probe_desktop_host_inner(true)
}

/// Read-only probe for CLI `--probe-desktop` that does not send `0x052C` to Explorer.
pub fn probe_desktop_host_readonly() -> DesktopHostInfo {
    probe_desktop_host_inner(false)
}

fn probe_desktop_host_inner(allow_split_msg: bool) -> DesktopHostInfo {
    let progman = find_progman();
    if allow_split_msg && progman != 0 {
        let mut res = 0usize;
        unsafe {
            SendMessageTimeoutW(
                progman,
                0x052C,
                0x0D,
                0x01,
                SMTO_NORMAL,
                1000,
                &mut res,
            );
        }
    }

    let width = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(800);
    let height = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(600);

    if progman == 0 {
        return DesktopHostInfo {
            mode: DesktopHostMode::FallbackBottom,
            progman: 0,
            parent_hwnd: 0,
            def_view: 0,
            worker_w: 0,
            width,
            height,
        };
    }

    let ex_style = unsafe { GetWindowLongPtrW(progman, GWL_EXSTYLE) } as DWORD;
    let is_raised = (ex_style & WS_EX_NOREDIRECTIONBITMAP) != 0;

    let def_view_cls = to_wide("SHELLDLL_DefView");
    let worker_cls = to_wide("WorkerW");

    if is_raised {
        let def_view = unsafe { FindWindowExW(progman, 0, def_view_cls.as_ptr(), ptr::null()) };
        let worker_w = unsafe { FindWindowExW(progman, 0, worker_cls.as_ptr(), ptr::null()) };
        return DesktopHostInfo {
            mode: DesktopHostMode::RaisedDesktop,
            progman,
            parent_hwnd: progman,
            def_view,
            worker_w,
            width,
            height,
        };
    }

    // Classic Windows 10 / pre-24H2 path: find top-level window owning SHELLDLL_DefView, then sibling WorkerW.
    let mut ctx = ClassicSearch {
        def_view_cls,
        def_view: 0,
        worker_w: 0,
    };
    unsafe {
        EnumWindows(enum_classic_desktop, &mut ctx as *mut ClassicSearch as LPARAM);
    }

    if ctx.worker_w != 0 {
        DesktopHostInfo {
            mode: DesktopHostMode::ClassicWorkerW,
            progman,
            parent_hwnd: ctx.worker_w,
            def_view: ctx.def_view,
            worker_w: ctx.worker_w,
            width,
            height,
        }
    } else {
        DesktopHostInfo {
            mode: DesktopHostMode::FallbackBottom,
            progman,
            parent_hwnd: 0,
            def_view: ctx.def_view,
            worker_w: 0,
            width,
            height,
        }
    }
}

pub fn attach_wallpaper_window(hwnd: HWND, info: &DesktopHostInfo) {
    unsafe {
        match info.mode {
            DesktopHostMode::RaisedDesktop => {
                // Child of Progman layered directly beneath SHELLDLL_DefView
                SetParent(hwnd, info.parent_hwnd);
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as DWORD;
                let new_style = (style & !WS_POPUP) | WS_CHILD | WS_VISIBLE;
                SetWindowLongPtrW(hwnd, GWL_STYLE, new_style as isize);
                SetLayeredWindowAttributes(hwnd, 0, 255, LWA_ALPHA);

                let insert_after = if info.def_view != 0 {
                    info.def_view
                } else {
                    HWND_BOTTOM
                };
                SetWindowPos(
                    hwnd,
                    insert_after,
                    0,
                    0,
                    info.width,
                    info.height,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            DesktopHostMode::ClassicWorkerW => {
                SetParent(hwnd, info.parent_hwnd);
                let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as DWORD;
                let new_style = (style & !WS_POPUP) | WS_CHILD | WS_VISIBLE;
                SetWindowLongPtrW(hwnd, GWL_STYLE, new_style as isize);
                SetWindowPos(
                    hwnd,
                    HWND_TOP,
                    0,
                    0,
                    info.width,
                    info.height,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
            DesktopHostMode::FallbackBottom => {
                SetWindowPos(
                    hwnd,
                    HWND_BOTTOM,
                    0,
                    0,
                    info.width,
                    info.height,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
    }
}

pub fn restore_desktop_wallpaper() {
    let owner = find_desktop_owner();
    if owner != 0 {
        unsafe {
            RedrawWindow(owner, ptr::null(), 0, RDW_INVALIDATE | RDW_ALLCHILDREN);
        }
    }
}

/// Find the top-level shell window hosting desktop icons (`Progman` on Win11 RaisedDesktop,
/// or `WorkerW` containing `SHELLDLL_DefView` on classic Windows 10) so desktop widgets
/// owned by it survive `Win + D` (Show Desktop).
pub fn find_desktop_owner() -> HWND {
    struct OwnerSearch {
        def_view_cls: Vec<u16>,
        owner: HWND,
    }
    unsafe extern "system" fn enum_owner(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let s = unsafe { &mut *(lparam as *mut OwnerSearch) };
        let dv = unsafe { FindWindowExW(hwnd, 0, s.def_view_cls.as_ptr(), ptr::null()) };
        if dv != 0 {
            s.owner = hwnd;
            return FALSE;
        }
        TRUE
    }
    let mut search = OwnerSearch {
        def_view_cls: to_wide("SHELLDLL_DefView"),
        owner: 0,
    };
    unsafe {
        EnumWindows(enum_owner, &mut search as *mut OwnerSearch as LPARAM);
    }
    if search.owner != 0 {
        return search.owner;
    }
    let shell = unsafe { GetShellWindow() };
    if shell != 0 {
        return shell;
    }
    find_progman()
}

pub fn check_pause_reason(
    user_paused: bool,
    pause_on_fullscreen: bool,
    pause_on_battery: bool,
) -> PauseReason {
    if user_paused {
        return PauseReason::UserPaused;
    }

    if pause_on_battery {
        let mut power = SYSTEM_POWER_STATUS::default();
        if unsafe { GetSystemPowerStatus(&mut power) } != 0
            && (power.BatteryFlag & 128) == 0
            && power.ACLineStatus == 0
        {
            return PauseReason::OnBattery;
        }
    }

    if pause_on_fullscreen {
        let mut quns = 0i32;
        if unsafe { SHQueryUserNotificationState(&mut quns) } == 0
            && (quns == 2 || quns == 3 || quns == 4)
        {
            return PauseReason::FullscreenApp;
        }

        let fg = unsafe { GetForegroundWindow() };
        if fg != 0 && unsafe { IsWindowVisible(fg) } != 0 && unsafe { IsIconic(fg) } == 0 {
            let cls = window_class_name(fg);
            if cls != "Progman"
                && cls != "WorkerW"
                && cls != "Shell_TrayWnd"
                && cls != "FastMeterWidgetClass"
                && cls != "FastMeterWallpaperClass"
            {
                if unsafe { IsZoomed(fg) } != 0 {
                    return PauseReason::FullscreenApp;
                }
                let mut rc = RECT::default();
                let mon = unsafe { MonitorFromWindow(fg, 2 /* MONITOR_DEFAULTTONEAREST */) };
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as DWORD,
                    ..Default::default()
                };
                if mon != 0
                    && unsafe { GetWindowRect(fg, &mut rc) } != 0
                    && unsafe { GetMonitorInfoW(mon, &mut mi) } != 0
                {
                    let cover_w = (rc.right - rc.left).max(0);
                    let cover_h = (rc.bottom - rc.top).max(0);
                    let work_w = (mi.rcWork.right - mi.rcWork.left).max(1);
                    let work_h = (mi.rcWork.bottom - mi.rcWork.top).max(1);
                    if cover_w >= work_w - 8 && cover_h >= work_h - 8 {
                        return PauseReason::FullscreenApp;
                    }
                }
            }
        }
    }

    PauseReason::None
}

fn find_progman() -> HWND {
    let cls = to_wide("Progman");
    let h = unsafe { FindWindowW(cls.as_ptr(), ptr::null()) };
    if h != 0 {
        return h;
    }
    let mut found: HWND = 0;
    unsafe {
        EnumWindows(enum_find_progman, &mut found as *mut HWND as LPARAM);
    }
    found
}

unsafe extern "system" fn enum_find_progman(hwnd: HWND, lparam: LPARAM) -> BOOL {
    if window_class_name(hwnd) == "Progman" {
        unsafe { *(lparam as *mut HWND) = hwnd };
        return FALSE;
    }
    TRUE
}

struct ClassicSearch {
    def_view_cls: Vec<u16>,
    def_view: HWND,
    worker_w: HWND,
}

unsafe extern "system" fn enum_classic_desktop(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam as *mut ClassicSearch) };
    let dv = unsafe { FindWindowExW(hwnd, 0, ctx.def_view_cls.as_ptr(), ptr::null()) };
    if dv != 0 {
        ctx.def_view = dv;
        let worker_cls = to_wide("WorkerW");
        ctx.worker_w = unsafe { FindWindowExW(0, hwnd, worker_cls.as_ptr(), ptr::null()) };
        return FALSE;
    }
    TRUE
}

fn window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if len > 0 {
        String::from_utf16_lossy(&buf[..len as usize])
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires interactive Windows Explorer desktop session"]
    fn test_desktop_owner_keeps_owned_popup_above_owner() {
        let owner = find_desktop_owner();
        if owner == 0 {
            return;
        }
        let hinst = unsafe { GetModuleHandleW(ptr::null()) };
        let cls = to_wide("Static");
        let title = to_wide("FastMeterOwnerTest");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                cls.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                16,
                16,
                owner,
                0,
                hinst,
                ptr::null(),
            )
        };
        assert_ne!(hwnd, 0);
        unsafe {
            SetWindowPos(hwnd, HWND_BOTTOM, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
        }

        // Verify HWND_BOTTOM on an owned WS_POPUP still stays strictly above `owner` in Z-order.
        let mut cur = unsafe { GetTopWindow(0) };
        let mut idx = 0usize;
        let mut widget_idx = None;
        let mut owner_idx = None;
        while cur != 0 && idx < 2000 {
            if cur == hwnd {
                widget_idx = Some(idx);
            } else if cur == owner {
                owner_idx = Some(idx);
            }
            cur = unsafe { GetWindow(cur, 2 /* GW_HWNDNEXT */) };
            idx += 1;
        }
        unsafe { DestroyWindow(hwnd) };
        if let (Some(wi), Some(oi)) = (widget_idx, owner_idx) {
            assert!(wi < oi, "owned widget Z-order ({wi}) must remain above desktop owner ({oi})");
        }
    }
}
