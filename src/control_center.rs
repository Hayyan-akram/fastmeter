//! Fast, native GDI+ Control Center dashboard for switching wallpapers, widgets, sizes, and settings.

use crate::desktop_host::PauseReason;
use crate::renderer::{draw_rounded_box, GpBrush, GpGraphics, RenderCache};
use crate::skin::{Align, Color, FontWeight, SkinConfig};
use crate::updater::{UpdateStatus, APP_VERSION};
use crate::wallpaper::WallpaperConfig;
use crate::win32::*;

pub const CC_CLASS: &str = "FastMeterControlCenterClass";
pub const CC_WIDTH: i32 = 660;
pub const CC_HEIGHT: i32 = 486;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CcTab {
    Wallpapers,
    Widgets,
    System,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CcAction {
    Close,
    SwitchTab(CcTab),
    TogglePeek,
    TogglePanelHide,
    // Wallpapers
    ToggleWpEnabled,
    ToggleWpPause,
    ToggleWpFullscreen,
    ToggleWpBatteryThrottle,
    ToggleWpBatteryPause,
    OpenWallpapersDir,
    SelectWallpaper(String),
    // Widgets
    ToggleLockAll,
    CycleGridSnap,
    AutoAlignWidgets,
    ReloadSkins,
    OpenSkinsDir,
    ToggleSkinEnabled(usize),
    ToggleSkinClickThrough(usize),
    SetSkinScale(usize, u32), // scale in percent: 85, 100, 115, 130
    // System
    ToggleLogonTask,
    ToggleRegistryStartup,
    CheckUpdates,
    InstallUpdate,
}

#[derive(Clone)]
pub struct HitBox {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub action: CcAction,
}

#[derive(Clone)]
pub struct CcViewModel<'a> {
    pub tab: CcTab,
    pub scroll_y: f32,
    pub hovered_idx: Option<usize>,
    pub peeking: bool,
    pub panel_visible: bool,
    pub global_locked: bool,
    pub grid_snap_px: u32,
    pub boot_ms: f64,
    pub app_mem_mb: f64,
    pub skins: &'a [SkinConfig],
    pub wp_cfg: Option<&'a WallpaperConfig>,
    pub wp_user_paused: bool,
    pub wp_pause_reason: PauseReason,
    pub wp_error: Option<&'a str>,
    pub wp_files: &'a [String],
    pub logon_task_enabled: bool,
    pub reg_startup_enabled: bool,
    pub hotkey_failures: &'a [&'static str],
    pub update_status: &'a UpdateStatus,
}

pub struct ControlCenterWindow {
    pub hwnd: HWND,
    pub surface: LayeredSurface,
    pub dpi_scale: f32,
    pub screen_x: i32,
    pub screen_y: i32,
    pub tab: CcTab,
    pub scroll_y: f32,
    pub max_scroll: f32,
    pub hovered_idx: Option<usize>,
    pub hit_boxes: Vec<HitBox>,
    pub dragging: bool,
    pub drag_offset: POINT,
    pub tracking_leave: bool,
    pub clip_y: Option<(f32, f32)>,
}

impl ControlCenterWindow {
    pub fn push_hit_box(&mut self, x: f32, y: f32, w: f32, h: f32, action: CcAction) {
        let (vis_y, vis_bottom) = match self.clip_y {
            Some((top, bottom)) => (y.max(top), (y + h).min(bottom)),
            None => (y, y + h),
        };
        if vis_bottom > vis_y {
            self.hit_boxes.push(HitBox {
                x,
                y: vis_y,
                w,
                h: vis_bottom - vis_y,
                action,
            });
        }
    }

    pub fn hit_test(&self, client_x: i32, client_y: i32) -> Option<(usize, CcAction)> {
        let lx = (client_x as f32) / self.dpi_scale;
        let ly = (client_y as f32) / self.dpi_scale;
        for (idx, hb) in self.hit_boxes.iter().enumerate().rev() {
            if lx >= hb.x && lx <= hb.x + hb.w && ly >= hb.y && ly <= hb.y + hb.h {
                return Some((idx, hb.action.clone()));
            }
        }
        None
    }
}

pub fn render_control_center(
    cc: &mut ControlCenterWindow,
    vm: &CcViewModel<'_>,
    cache: &mut RenderCache,
) {
    cc.hit_boxes.clear();
    cc.surface.clear();
    {
        let Some(g) = GpGraphics::from_hdc(cc.surface.hdc) else {
            return;
        };
    let s = cc.dpi_scale;
    let w = CC_WIDTH as f32;
    let h = CC_HEIGHT as f32;

    // Main card background
    draw_rounded_box(
        &g,
        0.5 * s,
        0.5 * s,
        (w - 1.0) * s,
        (h - 1.0) * s,
        16.0 * s,
        Color::from_rgba(14, 17, 26, 246),
        Color::from_rgba(255, 255, 255, 36),
        1.0 * s,
    );

    // Left sidebar background
    let sidebar_w = 164.0f32;
    draw_rounded_box(
        &g,
        8.0 * s,
        8.0 * s,
        (sidebar_w - 14.0) * s,
        (h - 16.0) * s,
        12.0 * s,
        Color::from_rgba(255, 255, 255, 9),
        Color::from_rgba(255, 255, 255, 14),
        1.0 * s,
    );

    // Brand header
    draw_text(
        &g,
        cache,
        "FASTMETER",
        22.0,
        20.0,
        124.0,
        22.0,
        s,
        13.0,
        FontWeight::Bold,
        Color::from_rgba(244, 247, 255, 255),
        Align::Near,
    );
    draw_text(
        &g,
        cache,
        &format!("Control Center • {:.0}ms", vm.boot_ms),
        22.0,
        42.0,
        130.0,
        16.0,
        s,
        8.5,
        FontWeight::Regular,
        Color::from_rgba(52, 211, 153, 230),
        Align::Near,
    );

    // Sidebar tabs
    let tabs = [
        (CcTab::Wallpapers, "Wallpapers", 78.0),
        (CcTab::Widgets, "Widgets", 120.0),
        (CcTab::System, "System & Keys", 162.0),
    ];
    for (tab, label, ty) in tabs {
        let active = vm.tab == tab;
        let idx = cc.hit_boxes.len();
        let hovered = vm.hovered_idx == Some(idx);
        let fill = if active {
            Color::from_rgba(56, 189, 248, 42)
        } else if hovered {
            Color::from_rgba(255, 255, 255, 18)
        } else {
            Color::TRANSPARENT
        };
        let stroke = if active {
            Color::from_rgba(56, 189, 248, 120)
        } else {
            Color::TRANSPARENT
        };
        draw_rounded_box(
            &g,
            16.0 * s,
            ty * s,
            132.0 * s,
            34.0 * s,
            9.0 * s,
            fill,
            stroke,
            1.0 * s,
        );
        draw_text(
            &g,
            cache,
            label,
            28.0,
            ty + 8.0,
            112.0,
            18.0,
            s,
            10.5,
            if active { FontWeight::Bold } else { FontWeight::Regular },
            if active {
                Color::from_rgba(125, 211, 252, 255)
            } else {
                Color::from_rgba(203, 213, 225, 230)
            },
            Align::Near,
        );
        cc.hit_boxes.push(HitBox {
            x: 16.0,
            y: ty,
            w: 132.0,
            h: 34.0,
            action: CcAction::SwitchTab(tab),
        });
    }

    // Sidebar bottom quick actions
    draw_pill_button(
        &g,
        cache,
        cc,
        16.0,
        396.0,
        132.0,
        32.0,
        if vm.peeking { "Unpeek Panel" } else { "Peek Panel" },
        vm.peeking,
        vm.hovered_idx,
        CcAction::TogglePeek,
    );
    draw_pill_button(
        &g,
        cache,
        cc,
        16.0,
        436.0,
        132.0,
        32.0,
        if vm.panel_visible { "Hide Panel" } else { "Show Panel" },
        !vm.panel_visible,
        vm.hovered_idx,
        CcAction::TogglePanelHide,
    );

    // Top bar title & close button
    let page_title = match vm.tab {
        CcTab::Wallpapers => "Live Wallpapers",
        CcTab::Widgets => "Desktop Widgets",
        CcTab::System => "Shortcuts & System",
    };
    draw_text(
        &g,
        cache,
        page_title,
        176.0,
        18.0,
        300.0,
        24.0,
        s,
        14.0,
        FontWeight::Bold,
        Color::from_rgba(244, 247, 255, 255),
        Align::Near,
    );

    let close_idx = cc.hit_boxes.len();
    let close_hover = vm.hovered_idx == Some(close_idx);
    draw_rounded_box(
        &g,
        616.0 * s,
        14.0 * s,
        28.0 * s,
        28.0 * s,
        8.0 * s,
        if close_hover {
            Color::from_rgba(248, 113, 113, 190)
        } else {
            Color::from_rgba(255, 255, 255, 16)
        },
        Color::TRANSPARENT,
        0.0,
    );
    draw_text(
        &g,
        cache,
        "×",
        616.0,
        14.0,
        28.0,
        28.0,
        s,
        14.0,
        FontWeight::Bold,
        Color::from_rgba(241, 245, 249, 255),
        Align::Center,
    );
    cc.hit_boxes.push(HitBox {
        x: 616.0,
        y: 14.0,
        w: 28.0,
        h: 28.0,
        action: CcAction::Close,
    });

    // Divider under header
    draw_rounded_box(
        &g,
        176.0 * s,
        52.0 * s,
        468.0 * s,
        1.0 * s,
        0.0,
        Color::from_rgba(255, 255, 255, 18),
        Color::TRANSPARENT,
        0.0,
    );

    let cx = 176.0f32;
    let cw = 468.0f32;
    let top_y = 64.0f32;
    cc.clip_y = None;

    match vm.tab {
        CcTab::Wallpapers => {
            cc.max_scroll = render_wallpapers_tab(&g, cache, cc, vm, cx, top_y, cw, s);
        }
        CcTab::Widgets => {
            cc.max_scroll = render_widgets_tab(&g, cache, cc, vm, cx, top_y, cw, s);
        }
        CcTab::System => {
            cc.max_scroll = render_system_tab(&g, cache, cc, vm, cx, top_y, cw, s);
        }
    }
    cc.clip_y = None;
    cc.scroll_y = cc.scroll_y.clamp(0.0, cc.max_scroll);
    }
    if cc.hwnd != 0 {
        cc.surface.present(cc.hwnd, cc.screen_x, cc.screen_y);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_wallpapers_tab(
    g: &GpGraphics,
    cache: &mut RenderCache,
    cc: &mut ControlCenterWindow,
    vm: &CcViewModel<'_>,
    x: f32,
    y: f32,
    w: f32,
    s: f32,
) -> f32 {
    let Some(wp) = vm.wp_cfg else {
        draw_text(
            g,
            cache,
            "Wallpaper engine initializing...",
            x,
            y + 20.0,
            w,
            24.0,
            s,
            11.0,
            FontWeight::Regular,
            Color::from_rgba(148, 163, 184, 220),
            Align::Near,
        );
        return 0.0;
    };

    // Status header card
    draw_rounded_box(
        g,
        x * s,
        y * s,
        w * s,
        54.0 * s,
        12.0 * s,
        Color::from_rgba(255, 255, 255, 10),
        Color::from_rgba(255, 255, 255, 18),
        1.0 * s,
    );

    let (status_txt, status_col) = if let Some(err) = vm.wp_error {
        (err, Color::from_rgba(252, 165, 165, 245))
    } else if !wp.enabled {
        ("Disabled", Color::from_rgba(148, 163, 184, 210))
    } else {
        match vm.wp_pause_reason {
            PauseReason::FullscreenApp => ("Auto-Paused (Fullscreen)", Color::from_rgba(251, 191, 36, 245)),
            PauseReason::OnBattery => ("Auto-Paused (Battery)", Color::from_rgba(251, 191, 36, 245)),
            PauseReason::UserPaused => ("Paused (Ctrl+Alt+P)", Color::from_rgba(251, 191, 36, 245)),
            PauseReason::None => ("Running Smooth VSync", Color::from_rgba(52, 211, 153, 245)),
        }
    };

    draw_text(
        g,
        cache,
        &wp.active,
        x + 14.0,
        y + 8.0,
        220.0,
        19.0,
        s,
        11.0,
        FontWeight::Bold,
        Color::from_rgba(244, 247, 255, 255),
        Align::Near,
    );
    draw_text(
        g,
        cache,
        status_txt,
        x + 14.0,
        y + 29.0,
        220.0,
        16.0,
        s,
        9.0,
        FontWeight::Regular,
        status_col,
        Align::Near,
    );

    draw_pill_button(
        g,
        cache,
        cc,
        x + 296.0,
        y + 13.0,
        92.0,
        28.0,
        if vm.wp_user_paused { "Resume" } else { "Pause" },
        vm.wp_user_paused,
        vm.hovered_idx,
        CcAction::ToggleWpPause,
    );
    draw_toggle_switch(
        g,
        cc,
        x + w - 58.0,
        y + 15.0,
        wp.enabled,
        CcAction::ToggleWpEnabled,
    );

    // 2-column wallpaper grid (clipped strictly below header card)
    let clip_top = y + 62.0;
    let clip_bottom = CC_HEIGHT as f32 - 12.0;
    let mut cur_y = y + 66.0 - vm.scroll_y;
    let col_w = (w - 12.0) * 0.5;
    let card_h = 68.0f32;
    let rows = vm.wp_files.len().div_ceil(2);

    cc.clip_y = Some((clip_top, clip_bottom));
    unsafe {
        GdipSetClipRect(
            g.0,
            (x - 2.0) * s,
            clip_top * s,
            (w + 4.0) * s,
            (clip_bottom - clip_top) * s,
            COMBINE_MODE_REPLACE,
        );
    }

    for (idx, fname) in vm.wp_files.iter().enumerate() {
        let col = idx % 2;
        let row = idx / 2;
        let cx = x + (col as f32) * (col_w + 12.0);
        let cy = cur_y + (row as f32) * (card_h + 10.0);
        if cy + card_h <= clip_top || cy >= clip_bottom {
            continue;
        }

        let is_active = wp.enabled && wp.active.eq_ignore_ascii_case(fname);
        let hb_idx = cc.hit_boxes.len();
        let hovered = vm.hovered_idx == Some(hb_idx);
        let fill = if is_active {
            Color::from_rgba(56, 189, 248, 28)
        } else if hovered {
            Color::from_rgba(255, 255, 255, 18)
        } else {
            Color::from_rgba(255, 255, 255, 9)
        };
        let border = if is_active {
            Color::from_rgba(56, 189, 248, 190)
        } else {
            Color::from_rgba(255, 255, 255, 20)
        };
        draw_rounded_box(
            g,
            cx * s,
            cy * s,
            col_w * s,
            card_h * s,
            11.0 * s,
            fill,
            border,
            (if is_active { 1.5 } else { 1.0 }) * s,
        );

        // Preview swatch
        draw_wallpaper_swatch(g, cx + 10.0, cy + 12.0, 44.0, 44.0, s, fname);

        let is_shader = fname.to_ascii_lowercase().ends_with(".hlsl");
        let display = fname
            .strip_suffix(".hlsl")
            .or_else(|| fname.strip_suffix(".HLSL"))
            .unwrap_or(fname);
        draw_text(
            g,
            cache,
            display,
            cx + 64.0,
            cy + 14.0,
            col_w - 74.0,
            20.0,
            s,
            11.0,
            FontWeight::Bold,
            Color::from_rgba(241, 245, 249, 255),
            Align::Near,
        );
        draw_text(
            g,
            cache,
            if is_active {
                "ACTIVE"
            } else if is_shader {
                "GPU Shader • 60+ FPS"
            } else {
                "Video Wallpaper"
            },
            cx + 64.0,
            cy + 36.0,
            col_w - 74.0,
            16.0,
            s,
            8.5,
            FontWeight::Regular,
            if is_active {
                Color::from_rgba(125, 211, 252, 245)
            } else {
                Color::from_rgba(148, 163, 184, 215)
            },
            Align::Near,
        );

        cc.push_hit_box(
            cx,
            cy,
            col_w,
            card_h,
            CcAction::SelectWallpaper(fname.clone()),
        );
    }

    cur_y += (rows as f32) * (card_h + 10.0) + 6.0;

    // Power & folder options below grid
    let toggles = [
        (
            "Auto-pause on fullscreen / maximized apps",
            wp.pause_on_fullscreen,
            CcAction::ToggleWpFullscreen,
        ),
        (
            "Throttle FPS on laptop battery",
            wp.throttle_on_battery,
            CcAction::ToggleWpBatteryThrottle,
        ),
        (
            "Auto-pause completely on battery",
            wp.pause_on_battery,
            CcAction::ToggleWpBatteryPause,
        ),
    ];
    for (label, val, action) in toggles {
        if cur_y + 34.0 > clip_top && cur_y < clip_bottom {
            draw_toggle_row(g, cache, cc, x, cur_y, w, 34.0, s, label, val, action);
        }
        cur_y += 38.0;
    }

    if cur_y + 34.0 > clip_top && cur_y + 4.0 < clip_bottom {
        draw_pill_button(
            g,
            cache,
            cc,
            x,
            cur_y + 4.0,
            188.0,
            30.0,
            "+ Open Wallpapers Folder",
            false,
            vm.hovered_idx,
            CcAction::OpenWallpapersDir,
        );
    }
    cur_y += 42.0;

    cc.clip_y = None;
    unsafe { GdipResetClip(g.0) };

    let content_bottom = cur_y + vm.scroll_y;
    let max_scroll = (content_bottom - clip_bottom).max(0.0);
    draw_scrollbar(g, x + w + 4.0, clip_top, clip_bottom - clip_top, vm.scroll_y, max_scroll, s);
    max_scroll
}

#[allow(clippy::too_many_arguments)]
fn render_widgets_tab(
    g: &GpGraphics,
    cache: &mut RenderCache,
    cc: &mut ControlCenterWindow,
    vm: &CcViewModel<'_>,
    x: f32,
    y: f32,
    w: f32,
    s: f32,
) -> f32 {
    // Top action bar (clean 468px fit)
    draw_pill_button(
        g,
        cache,
        cc,
        x,
        y,
        108.0,
        30.0,
        if vm.global_locked { "Locked" } else { "Lock Drag" },
        vm.global_locked,
        vm.hovered_idx,
        CcAction::ToggleLockAll,
    );
    let grid_label = match vm.grid_snap_px {
        0 => "Grid: Off",
        20 => "Grid: 20px",
        _ => "Grid: 12px",
    };
    draw_pill_button(
        g,
        cache,
        cc,
        x + 116.0,
        y,
        96.0,
        30.0,
        grid_label,
        vm.grid_snap_px > 0,
        vm.hovered_idx,
        CcAction::CycleGridSnap,
    );
    draw_pill_button(
        g,
        cache,
        cc,
        x + 220.0,
        y,
        92.0,
        30.0,
        "Auto-Align",
        false,
        vm.hovered_idx,
        CcAction::AutoAlignWidgets,
    );
    draw_pill_button(
        g,
        cache,
        cc,
        x + 320.0,
        y,
        70.0,
        30.0,
        "Reload",
        false,
        vm.hovered_idx,
        CcAction::ReloadSkins,
    );
    draw_pill_button(
        g,
        cache,
        cc,
        x + 398.0,
        y,
        70.0,
        30.0,
        "Folder",
        false,
        vm.hovered_idx,
        CcAction::OpenSkinsDir,
    );

    let clip_top = y + 38.0;
    let clip_bottom = CC_HEIGHT as f32 - 12.0;
    cc.clip_y = Some((clip_top, clip_bottom));
    unsafe {
        GdipSetClipRect(
            g.0,
            (x - 2.0) * s,
            clip_top * s,
            (w + 4.0) * s,
            (clip_bottom - clip_top) * s,
            COMBINE_MODE_REPLACE,
        );
    }

    let mut cur_y = y + 42.0 - vm.scroll_y;
    let card_h = 76.0f32;
    for (idx, skin) in vm.skins.iter().enumerate() {
        if cur_y + card_h > clip_top && cur_y < clip_bottom {
            draw_rounded_box(
                g,
                x * s,
                cur_y * s,
                w * s,
                card_h * s,
                12.0 * s,
                Color::from_rgba(255, 255, 255, if skin.enabled { 11 } else { 6 }),
                Color::from_rgba(255, 255, 255, if skin.enabled { 24 } else { 12 }),
                1.0 * s,
            );
            draw_text(
                g,
                cache,
                &skin.name,
                x + 14.0,
                cur_y + 10.0,
                210.0,
                20.0,
                s,
                11.5,
                FontWeight::Bold,
                if skin.enabled {
                    Color::from_rgba(244, 247, 255, 255)
                } else {
                    Color::from_rgba(148, 163, 184, 190)
                },
                Align::Near,
            );
            draw_text(
                g,
                cache,
                &format!(
                    "{}×{} • Update {}ms",
                    skin.width, skin.height, skin.update_ms
                ),
                x + 14.0,
                cur_y + 30.0,
                200.0,
                15.0,
                s,
                8.5,
                FontWeight::Regular,
                Color::from_rgba(148, 163, 184, 210),
                Align::Near,
            );

            // Size scale pills: 85%, 100%, 115%, 130%
            let mut px = x + 14.0;
            for pct in [85u32, 100, 115, 130] {
                let active = ((skin.scale * 100.0).round() as i32 - pct as i32).abs() <= 3;
                draw_pill_button(
                    g,
                    cache,
                    cc,
                    px,
                    cur_y + 47.0,
                    48.0,
                    21.0,
                    &format!("{pct}%"),
                    active,
                    vm.hovered_idx,
                    CcAction::SetSkinScale(idx, pct),
                );
                px += 54.0;
            }

            // Click-through pill
            draw_pill_button(
                g,
                cache,
                cc,
                x + w - 166.0,
                cur_y + 16.0,
                96.0,
                24.0,
                "Click-Thru",
                skin.click_through,
                vm.hovered_idx,
                CcAction::ToggleSkinClickThrough(idx),
            );

            // Enable/disable switch
            draw_toggle_switch(
                g,
                cc,
                x + w - 58.0,
                cur_y + 16.0,
                skin.enabled,
                CcAction::ToggleSkinEnabled(idx),
            );
        }
        cur_y += card_h + 10.0;
    }

    cc.clip_y = None;
    unsafe { GdipResetClip(g.0) };

    let content_bottom = cur_y + vm.scroll_y;
    let max_scroll = (content_bottom - clip_bottom).max(0.0);
    draw_scrollbar(g, x + w + 4.0, clip_top, clip_bottom - clip_top, vm.scroll_y, max_scroll, s);
    max_scroll
}

#[allow(clippy::too_many_arguments)]
fn render_system_tab(
    g: &GpGraphics,
    cache: &mut RenderCache,
    cc: &mut ControlCenterWindow,
    vm: &CcViewModel<'_>,
    x: f32,
    y: f32,
    w: f32,
    s: f32,
) -> f32 {
    let mut cur_y = y;
    draw_text(
        g,
        cache,
        "WINDOWS BOOT AUTOSTART",
        x,
        cur_y,
        w,
        18.0,
        s,
        9.0,
        FontWeight::Bold,
        Color::from_rgba(148, 163, 184, 220),
        Align::Near,
    );
    cur_y += 22.0;

    draw_toggle_row(
        g,
        cache,
        cc,
        x,
        cur_y,
        w,
        36.0,
        s,
        "Instant Boot at Logon (Task Scheduler • No Delay)",
        vm.logon_task_enabled,
        CcAction::ToggleLogonTask,
    );
    cur_y += 42.0;

    draw_toggle_row(
        g,
        cache,
        cc,
        x,
        cur_y,
        w,
        36.0,
        s,
        "Start with Windows (Registry Run)",
        vm.reg_startup_enabled,
        CcAction::ToggleRegistryStartup,
    );
    cur_y += 48.0;

    draw_text(
        g,
        cache,
        "KEYBOARD SHORTCUTS",
        x,
        cur_y,
        w,
        18.0,
        s,
        9.0,
        FontWeight::Bold,
        Color::from_rgba(148, 163, 184, 220),
        Align::Near,
    );
    cur_y += 20.0;

    let shortcuts = [
        ("Ctrl + Alt + W", "Peek widgets over all open windows"),
        ("Ctrl + Alt + H", "Hide or show all widgets"),
        ("Ctrl + Alt + P", "Pause or resume live wallpaper"),
        ("Ctrl + Alt + O", "Open or close this Control Center"),
    ];
    let box_h = (shortcuts.len() as f32) * 26.0 + 12.0;
    draw_rounded_box(
        g,
        x * s,
        cur_y * s,
        w * s,
        box_h * s,
        12.0 * s,
        Color::from_rgba(255, 255, 255, 9),
        Color::from_rgba(255, 255, 255, 18),
        1.0 * s,
    );
    for (i, (key, desc)) in shortcuts.iter().enumerate() {
        let ry = cur_y + 8.0 + (i as f32) * 26.0;
        draw_rounded_box(
            g,
            (x + 12.0) * s,
            ry * s,
            116.0 * s,
            20.0 * s,
            6.0 * s,
            Color::from_rgba(56, 189, 248, 26),
            Color::from_rgba(56, 189, 248, 70),
            1.0 * s,
        );
        draw_text(
            g,
            cache,
            key,
            x + 12.0,
            ry + 1.5,
            116.0,
            17.0,
            s,
            9.0,
            FontWeight::Bold,
            Color::from_rgba(125, 211, 252, 255),
            Align::Center,
        );
        draw_text(
            g,
            cache,
            desc,
            x + 140.0,
            ry + 1.5,
            w - 152.0,
            17.0,
            s,
            9.5,
            FontWeight::Regular,
            Color::from_rgba(226, 232, 240, 235),
            Align::Near,
        );
    }
    cur_y += box_h + 14.0;

    let card_h = 84.0;
    let is_avail = matches!(vm.update_status, UpdateStatus::Available(_));
    draw_rounded_box(
        g,
        x * s,
        cur_y * s,
        w * s,
        card_h * s,
        12.0 * s,
        if is_avail {
            Color::from_rgba(56, 189, 248, 22)
        } else {
            Color::from_rgba(52, 211, 153, 16)
        },
        if is_avail {
            Color::from_rgba(56, 189, 248, 72)
        } else {
            Color::from_rgba(52, 211, 153, 46)
        },
        1.0 * s,
    );
    let active_w = vm.skins.iter().filter(|sk| sk.enabled).count();
    draw_text(
        g,
        cache,
        &format!(
            "FastMeter v{APP_VERSION}   •   Boot: {:.1} ms   •   RAM: {:.1} MB   •   {active_w} Widgets",
            vm.boot_ms, vm.app_mem_mb
        ),
        x + 14.0,
        cur_y + 10.0,
        w - 28.0,
        18.0,
        s,
        9.5,
        FontWeight::Bold,
        Color::from_rgba(226, 232, 240, 245),
        Align::Near,
    );

    let (status_line, btn_label, btn_active, btn_action) = match vm.update_status {
        UpdateStatus::Idle => (
            "Ready to check updates (or share FastMeter-Setup.exe)",
            "Check Updates".to_string(),
            false,
            CcAction::CheckUpdates,
        ),
        UpdateStatus::Unconfigured => (
            "No update URL set — share FastMeter-Setup.exe or add update.ini",
            "Check Updates".to_string(),
            false,
            CcAction::CheckUpdates,
        ),
        UpdateStatus::Checking => (
            "Checking for updates...",
            "Checking...".to_string(),
            false,
            CcAction::CheckUpdates,
        ),
        UpdateStatus::UpToDate => (
            "You are on the latest version!",
            "Check Again".to_string(),
            false,
            CcAction::CheckUpdates,
        ),
        UpdateStatus::Available(m) => (
            "New update available — click to install in-place",
            format!("Install v{}", m.version),
            true,
            CcAction::InstallUpdate,
        ),
        UpdateStatus::Downloading(_) => (
            "Downloading & verifying installer...",
            "Downloading...".to_string(),
            true,
            CcAction::InstallUpdate,
        ),
        UpdateStatus::Installing(_) => (
            "Launching installer upgrade...",
            "Installing...".to_string(),
            true,
            CcAction::InstallUpdate,
        ),
        UpdateStatus::Error(err) => (
            err.as_str(),
            "Retry Check".to_string(),
            false,
            CcAction::CheckUpdates,
        ),
    };

    draw_text_aligned(
        g,
        cache,
        status_line,
        x + 14.0,
        cur_y + 34.0,
        w - 154.0,
        40.0,
        s,
        8.5,
        FontWeight::Regular,
        if matches!(vm.update_status, UpdateStatus::Error(_)) {
            Color::from_rgba(252, 165, 165, 240)
        } else {
            Color::from_rgba(167, 243, 208, 225)
        },
        Align::Near,
        Align::Near,
    );
    draw_pill_button(
        g,
        cache,
        cc,
        x + w - 134.0,
        cur_y + 36.0,
        122.0,
        30.0,
        &btn_label,
        btn_active,
        vm.hovered_idx,
        btn_action,
    );
    cur_y += card_h + 8.0;

    if !vm.hotkey_failures.is_empty() {
        let warn = format!(
            "Hotkey conflict ({}): {}",
            vm.hotkey_failures.len(),
            vm.hotkey_failures.join(", ")
        );
        draw_text_aligned(
            g,
            cache,
            &warn,
            x + 4.0,
            cur_y,
            w - 8.0,
            24.0,
            s,
            8.0,
            FontWeight::Regular,
            Color::from_rgba(251, 191, 36, 235),
            Align::Near,
            Align::Near,
        );
    }
    0.0
}

#[allow(clippy::too_many_arguments)]
fn draw_wallpaper_swatch(
    g: &GpGraphics,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    fname: &str,
) {
    let lower = fname.to_ascii_lowercase();
    let (bg, c1, c2) = if lower.contains("aurora") {
        (
            Color::from_rgba(12, 22, 38, 255),
            Color::from_rgba(20, 184, 166, 230),
            Color::from_rgba(99, 102, 241, 220),
        )
    } else if lower.contains("nebula") {
        (
            Color::from_rgba(18, 12, 34, 255),
            Color::from_rgba(168, 85, 247, 230),
            Color::from_rgba(56, 189, 248, 220),
        )
    } else if lower.contains("starfield") {
        (
            Color::from_rgba(8, 12, 26, 255),
            Color::from_rgba(226, 232, 240, 240),
            Color::from_rgba(125, 211, 252, 200),
        )
    } else if lower.contains("cyber") {
        (
            Color::from_rgba(22, 10, 42, 255),
            Color::from_rgba(244, 63, 94, 230),
            Color::from_rgba(34, 211, 238, 230),
        )
    } else {
        (
            Color::from_rgba(24, 30, 48, 255),
            Color::from_rgba(251, 146, 60, 230),
            Color::from_rgba(56, 189, 248, 220),
        )
    };

    draw_rounded_box(g, x * s, y * s, w * s, h * s, 9.0 * s, bg, Color::TRANSPARENT, 0.0);
    if let Some(b1) = GpBrush::solid(c1) {
        unsafe {
            GdipFillRectangle(
                g.0,
                b1.0,
                (x + 7.0) * s,
                (y + 12.0) * s,
                16.0 * s,
                16.0 * s,
            );
        }
    }
    if let Some(b2) = GpBrush::solid(c2) {
        unsafe {
            GdipFillRectangle(
                g.0,
                b2.0,
                (x + 21.0) * s,
                (y + 18.0) * s,
                16.0 * s,
                16.0 * s,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_toggle_row(
    g: &GpGraphics,
    cache: &mut RenderCache,
    cc: &mut ControlCenterWindow,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    label: &str,
    on: bool,
    action: CcAction,
) {
    draw_rounded_box(
        g,
        x * s,
        y * s,
        w * s,
        h * s,
        10.0 * s,
        Color::from_rgba(255, 255, 255, 8),
        Color::from_rgba(255, 255, 255, 16),
        1.0 * s,
    );
    draw_text(
        g,
        cache,
        label,
        x + 12.0,
        y + (h - 18.0) * 0.5,
        w - 76.0,
        18.0,
        s,
        9.5,
        FontWeight::Regular,
        Color::from_rgba(226, 232, 240, 240),
        Align::Near,
    );
    draw_toggle_switch(g, cc, x + w - 54.0, y + (h - 22.0) * 0.5, on, action);
}

fn draw_toggle_switch(
    g: &GpGraphics,
    cc: &mut ControlCenterWindow,
    x: f32,
    y: f32,
    on: bool,
    action: CcAction,
) {
    let s = cc.dpi_scale;
    let w = 42.0f32;
    let h = 22.0f32;
    let track_col = if on {
        Color::from_rgba(56, 189, 248, 225)
    } else {
        Color::from_rgba(255, 255, 255, 30)
    };
    draw_rounded_box(g, x * s, y * s, w * s, h * s, 11.0 * s, track_col, Color::TRANSPARENT, 0.0);

    let knob_x = if on { x + w - 19.0 } else { x + 3.0 };
    draw_rounded_box(
        g,
        knob_x * s,
        (y + 3.0) * s,
        16.0 * s,
        16.0 * s,
        8.0 * s,
        Color::from_rgba(255, 255, 255, 250),
        Color::TRANSPARENT,
        0.0,
    );

    cc.push_hit_box(x, y, w, h, action);
}

#[allow(clippy::too_many_arguments)]
fn draw_scrollbar(
    g: &GpGraphics,
    x: f32,
    y: f32,
    track_h: f32,
    scroll_y: f32,
    max_scroll: f32,
    s: f32,
) {
    if max_scroll <= 1.0 || track_h <= 20.0 {
        return;
    }
    draw_rounded_box(
        g,
        x * s,
        y * s,
        4.0 * s,
        track_h * s,
        2.0 * s,
        Color::from_rgba(255, 255, 255, 14),
        Color::TRANSPARENT,
        0.0,
    );
    let ratio = (track_h / (track_h + max_scroll)).clamp(0.18, 0.9);
    let thumb_h = (track_h * ratio).max(24.0);
    let frac = (scroll_y / max_scroll).clamp(0.0, 1.0);
    let thumb_y = y + (track_h - thumb_h) * frac;
    draw_rounded_box(
        g,
        x * s,
        thumb_y * s,
        4.0 * s,
        thumb_h * s,
        2.0 * s,
        Color::from_rgba(125, 211, 252, 160),
        Color::TRANSPARENT,
        0.0,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_pill_button(
    g: &GpGraphics,
    cache: &mut RenderCache,
    cc: &mut ControlCenterWindow,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &str,
    active: bool,
    hovered_idx: Option<usize>,
    action: CcAction,
) {
    let s = cc.dpi_scale;
    let idx = cc.hit_boxes.len();
    let hovered = hovered_idx == Some(idx);
    let fill = if active {
        Color::from_rgba(56, 189, 248, 215)
    } else if hovered {
        Color::from_rgba(255, 255, 255, 34)
    } else {
        Color::from_rgba(255, 255, 255, 16)
    };
    let fg = if active {
        Color::from_rgba(14, 17, 26, 255)
    } else {
        Color::from_rgba(226, 232, 240, 245)
    };
    draw_rounded_box(
        g,
        x * s,
        y * s,
        w * s,
        h * s,
        (h * 0.36).min(10.0) * s,
        fill,
        Color::TRANSPARENT,
        0.0,
    );
    draw_text(
        g,
        cache,
        label,
        x + 4.0,
        y + (h - 16.0) * 0.5,
        (w - 8.0).max(4.0),
        16.0,
        s,
        9.0,
        FontWeight::Bold,
        fg,
        Align::Center,
    );
    cc.push_hit_box(x, y, w, h, action);
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    g: &GpGraphics,
    cache: &mut RenderCache,
    text: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    pt: f32,
    weight: FontWeight,
    color: Color,
    align: Align,
) {
    draw_text_aligned(
        g,
        cache,
        text,
        x,
        y,
        w,
        h,
        s,
        pt,
        weight,
        color,
        align,
        Align::Center,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_text_aligned(
    g: &GpGraphics,
    cache: &mut RenderCache,
    text: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    pt: f32,
    weight: FontWeight,
    color: Color,
    h_align: Align,
    v_align: Align,
) {
    if text.is_empty() || color.alpha() == 0 {
        return;
    }
    if let (Some(font), Some(sf), Some(brush)) = (
        cache.get_font("Segoe UI", pt * 1.3333 * s, weight),
        cache.get_format(h_align, v_align),
        cache.get_brush(color),
    ) {
        let wide = to_wide(text);
        let rect = RectF {
            X: x * s,
            Y: y * s,
            Width: w * s,
            Height: h * s,
        };
        unsafe {
            GdipDrawString(
                g.0,
                wide.as_ptr(),
                (wide.len() as i32) - 1,
                font,
                &rect,
                sf,
                brush,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_window(dpi_scale: f32) -> ControlCenterWindow {
        let phys_w = ((CC_WIDTH as f32) * dpi_scale).round() as i32;
        let phys_h = ((CC_HEIGHT as f32) * dpi_scale).round() as i32;
        let surface = LayeredSurface::new(phys_w.max(1), phys_h.max(1)).expect("surface");
        ControlCenterWindow {
            hwnd: 0,
            surface,
            dpi_scale,
            screen_x: 0,
            screen_y: 0,
            tab: CcTab::Wallpapers,
            scroll_y: 0.0,
            max_scroll: 0.0,
            hovered_idx: None,
            hit_boxes: Vec::new(),
            dragging: false,
            drag_offset: POINT::default(),
            tracking_leave: false,
            clip_y: None,
        }
    }

    #[test]
    fn test_hit_test_respects_dpi_and_topmost_order() {
        let _gdip = GdiplusGuard::new().expect("gdi+");
        let mut cc = sample_window(1.5);
        cc.hit_boxes = vec![
            HitBox {
                x: 10.0,
                y: 20.0,
                w: 100.0,
                h: 40.0,
                action: CcAction::TogglePeek,
            },
            HitBox {
                x: 50.0,
                y: 30.0,
                w: 30.0,
                h: 20.0,
                action: CcAction::Close,
            },
        ];

        // At 1.5x DPI, logical (20, 30) is physical (30, 45)
        assert_eq!(cc.hit_test(30, 45), Some((0, CcAction::TogglePeek)));
        // Overlapping region: logical (60, 40) -> physical (90, 60) prefers topmost HitBox
        assert_eq!(cc.hit_test(90, 60), Some((1, CcAction::Close)));
        // Outside all hitboxes
        assert_eq!(cc.hit_test(5, 5), None);
    }

    #[test]
    fn test_render_all_tabs_populates_actions_and_hit_boxes() {
        let _gdip = GdiplusGuard::new().expect("gdi+");
        let mut cache = RenderCache::default();
        let mut cc = sample_window(1.0);

        let skins = vec![
            SkinConfig {
                name: "Clock".to_string(),
                enabled: true,
                scale: 1.0,
                ..Default::default()
            },
            SkinConfig {
                name: "Media".to_string(),
                enabled: false,
                scale: 1.15,
                click_through: true,
                ..Default::default()
            },
        ];
        let mut wp_cfg = WallpaperConfig::default();
        wp_cfg.active = "aurora.hlsl".to_string();
        let wp_files = vec![
            "aurora.hlsl".to_string(),
            "nebula.hlsl".to_string(),
            "loop.mp4".to_string(),
        ];

        // 1. Wallpapers tab
        cc.tab = CcTab::Wallpapers;
        let vm_wp = CcViewModel {
            tab: CcTab::Wallpapers,
            scroll_y: 0.0,
            hovered_idx: None,
            peeking: false,
            panel_visible: true,
            global_locked: false,
            grid_snap_px: 12,
            boot_ms: 28.4,
            app_mem_mb: 7.2,
            skins: &skins,
            wp_cfg: Some(&wp_cfg),
            wp_user_paused: false,
            wp_pause_reason: PauseReason::None,
            wp_error: None,
            wp_files: &wp_files,
            logon_task_enabled: true,
            reg_startup_enabled: false,
            hotkey_failures: &[],
            update_status: &UpdateStatus::Idle,
        };
        render_control_center(&mut cc, &vm_wp, &mut cache);
        assert!(cc.hit_boxes.iter().any(|h| h.action == CcAction::Close));
        assert!(cc
            .hit_boxes
            .iter()
            .any(|h| h.action == CcAction::SelectWallpaper("aurora.hlsl".to_string())));
        assert!(cc
            .hit_boxes
            .iter()
            .any(|h| h.action == CcAction::SelectWallpaper("loop.mp4".to_string())));

        let close_box = cc
            .hit_boxes
            .iter()
            .find(|h| h.action == CcAction::Close)
            .cloned()
            .unwrap();
        let cx = (close_box.x + close_box.w * 0.5) as i32;
        let cy = (close_box.y + close_box.h * 0.5) as i32;
        assert_eq!(cc.hit_test(cx, cy).map(|(_, a)| a), Some(CcAction::Close));

        // 2. Widgets tab
        cc.tab = CcTab::Widgets;
        let mut vm_w = vm_wp.clone();
        vm_w.tab = CcTab::Widgets;
        render_control_center(&mut cc, &vm_w, &mut cache);
        assert!(cc
            .hit_boxes
            .iter()
            .any(|h| h.action == CcAction::ToggleSkinEnabled(0)));
        assert!(cc
            .hit_boxes
            .iter()
            .any(|h| h.action == CcAction::CycleGridSnap));
        assert!(cc
            .hit_boxes
            .iter()
            .any(|h| h.action == CcAction::AutoAlignWidgets));
        assert!(cc
            .hit_boxes
            .iter()
            .any(|h| h.action == CcAction::SetSkinScale(1, 115)));
        assert!(cc
            .hit_boxes
            .iter()
            .any(|h| h.action == CcAction::ToggleSkinClickThrough(1)));

        // 3. System tab
        cc.tab = CcTab::System;
        let mut vm_s = vm_w;
        vm_s.tab = CcTab::System;
        render_control_center(&mut cc, &vm_s, &mut cache);
        assert!(cc
            .hit_boxes
            .iter()
            .any(|h| h.action == CcAction::ToggleLogonTask));
        assert!(cc
            .hit_boxes
            .iter()
            .any(|h| h.action == CcAction::ToggleRegistryStartup));
        assert!(cc
            .hit_boxes
            .iter()
            .any(|h| h.action == CcAction::CheckUpdates));
    }

    #[test]
    fn test_scrolled_wallpaper_cards_do_not_overlap_header_hitboxes() {
        let _gdip = GdiplusGuard::new().expect("gdi+");
        let mut cache = RenderCache::default();
        let mut cc = sample_window(1.0);
        let wp_cfg = WallpaperConfig {
            enabled: true,
            active: "w0.hlsl".to_string(),
            ..Default::default()
        };
        let wp_files: Vec<String> = (0..12).map(|i| format!("w{i}.hlsl")).collect();
        let vm = CcViewModel {
            tab: CcTab::Wallpapers,
            scroll_y: 85.0,
            hovered_idx: None,
            peeking: false,
            panel_visible: true,
            global_locked: false,
            grid_snap_px: 12,
            boot_ms: 20.0,
            app_mem_mb: 7.0,
            skins: &[],
            wp_cfg: Some(&wp_cfg),
            wp_user_paused: false,
            wp_pause_reason: PauseReason::None,
            wp_error: None,
            wp_files: &wp_files,
            logon_task_enabled: false,
            reg_startup_enabled: false,
            hotkey_failures: &[],
            update_status: &UpdateStatus::Idle,
        };
        render_control_center(&mut cc, &vm, &mut cache);

        let pause_hb = cc
            .hit_boxes
            .iter()
            .find(|h| h.action == CcAction::ToggleWpPause)
            .expect("pause hb");
        let px = (pause_hb.x + pause_hb.w * 0.5) as i32;
        let py = (pause_hb.y + pause_hb.h * 0.5) as i32;
        assert_eq!(cc.hit_test(px, py).map(|(_, a)| a), Some(CcAction::ToggleWpPause));

        for hb in &cc.hit_boxes {
            if matches!(hb.action, CcAction::SelectWallpaper(_)) {
                assert!(
                    hb.y >= 126.0,
                    "wallpaper hitbox leaked above viewport clip: y={}",
                    hb.y
                );
            }
        }
    }
}
