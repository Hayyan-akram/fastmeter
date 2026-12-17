//! Smart snap-to-grid, magnetic widget alignment guides, auto-arrange, and transient drag overlay.

use crate::renderer::{draw_rounded_box, GpGraphics, GpPen, RenderCache};
use crate::skin::{Align, Color, FontWeight};
use crate::win32::*;
use std::ptr;

pub const GRID_OVERLAY_CLASS: &str = "FastMeterGridOverlayClass";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GuideLine {
    pub vertical: bool,
    pub pos: i32,
    pub start: i32,
    pub end: i32,
}

#[derive(Clone, Debug, Default)]
pub struct SnapResult {
    pub x: i32,
    pub y: i32,
    pub guides: Vec<GuideLine>,
    pub snapped_kind: Option<&'static str>,
}

/// Compute snapped position & alignment guide lines for a dragged widget.
pub fn compute_snap(
    raw_x: i32,
    raw_y: i32,
    w: i32,
    h: i32,
    work_rect: RECT,
    dpi_scale: f32,
    grid_px: u32,
    others: &[SnapRect],
    bypass: bool,
) -> SnapResult {
    let min_x = work_rect.left;
    let min_y = work_rect.top;
    let max_x = (work_rect.right - w).max(min_x);
    let max_y = (work_rect.bottom - h).max(min_y);

    let clamped_x = raw_x.clamp(min_x, max_x);
    let clamped_y = raw_y.clamp(min_y, max_y);

    if bypass || grid_px == 0 {
        return SnapResult {
            x: clamped_x,
            y: clamped_y,
            guides: Vec::new(),
            snapped_kind: None,
        };
    }

    let threshold = (10.0 * dpi_scale).round().max(4.0) as i32;
    let margin = (16.0 * dpi_scale).round() as i32;
    let gap = (10.0 * dpi_scale).round() as i32;
    let step = ((grid_px as f32) * dpi_scale).round().max(4.0) as i32;

    let mut guides = Vec::new();
    let mut best_x = clamped_x;
    let mut best_dx = threshold + 1;
    let mut x_guide: Option<GuideLine> = None;
    let mut x_smart = false;

    let mut try_x = |cand: i32, guide_x: i32, start: i32, end: i32| {
        if cand < min_x || cand > max_x {
            return;
        }
        let d = (cand - clamped_x).abs();
        if d <= threshold && d < best_dx {
            best_dx = d;
            best_x = cand;
            x_smart = true;
            x_guide = Some(GuideLine {
                vertical: true,
                pos: guide_x,
                start,
                end,
            });
        }
    };

    // Screen margin & center X candidates
    try_x(min_x + margin, min_x + margin, work_rect.top, work_rect.bottom);
    try_x(
        work_rect.right - margin - w,
        work_rect.right - margin,
        work_rect.top,
        work_rect.bottom,
    );
    let center_x = work_rect.left + ((work_rect.right - work_rect.left) - w) / 2;
    try_x(
        center_x,
        work_rect.left + (work_rect.right - work_rect.left) / 2,
        work_rect.top,
        work_rect.bottom,
    );

    // Edge, center, and clean 10px gap snaps against every other visible widget
    for o in others {
        let span_top = clamped_y.min(o.y) - (8.0 * dpi_scale) as i32;
        let span_bot = (clamped_y + h).max(o.y + o.h) + (8.0 * dpi_scale) as i32;
        try_x(o.x, o.x, span_top, span_bot);
        try_x(o.x + o.w - w, o.x + o.w, span_top, span_bot);
        try_x(o.x + (o.w - w) / 2, o.x + o.w / 2, span_top, span_bot);
        try_x(o.x - gap - w, o.x - gap / 2, span_top, span_bot);
        try_x(o.x + o.w + gap, o.x + o.w + gap / 2, span_top, span_bot);
    }

    if let Some(g) = x_guide {
        guides.push(g);
    } else {
        // Snap cleanly to grid relative to work_rect.left + margin
        let rel = clamped_x - (min_x + margin);
        let snapped = (min_x + margin) + ((rel as f32 / step as f32).round() as i32) * step;
        best_x = snapped.clamp(min_x, max_x);
    }

    let mut best_y = clamped_y;
    let mut best_dy = threshold + 1;
    let mut y_guide: Option<GuideLine> = None;
    let mut y_smart = false;

    let mut try_y = |cand: i32, guide_y: i32, start: i32, end: i32| {
        if cand < min_y || cand > max_y {
            return;
        }
        let d = (cand - clamped_y).abs();
        if d <= threshold && d < best_dy {
            best_dy = d;
            best_y = cand;
            y_smart = true;
            y_guide = Some(GuideLine {
                vertical: false,
                pos: guide_y,
                start,
                end,
            });
        }
    };

    // Screen margin & center Y candidates
    try_y(min_y + margin, min_y + margin, work_rect.left, work_rect.right);
    try_y(
        work_rect.bottom - margin - h,
        work_rect.bottom - margin,
        work_rect.left,
        work_rect.right,
    );
    let center_y = work_rect.top + ((work_rect.bottom - work_rect.top) - h) / 2;
    try_y(
        center_y,
        work_rect.top + (work_rect.bottom - work_rect.top) / 2,
        work_rect.left,
        work_rect.right,
    );

    for o in others {
        let span_l = best_x.min(o.x) - (8.0 * dpi_scale) as i32;
        let span_r = (best_x + w).max(o.x + o.w) + (8.0 * dpi_scale) as i32;
        try_y(o.y, o.y, span_l, span_r);
        try_y(o.y + o.h - h, o.y + o.h, span_l, span_r);
        try_y(o.y + (o.h - h) / 2, o.y + o.h / 2, span_l, span_r);
        try_y(o.y + o.h + gap, o.y + o.h + gap / 2, span_l, span_r);
        try_y(o.y - gap - h, o.y - gap / 2, span_l, span_r);
    }

    if let Some(g) = y_guide {
        guides.push(g);
    } else {
        let rel = clamped_y - (min_y + margin);
        let snapped = (min_y + margin) + ((rel as f32 / step as f32).round() as i32) * step;
        best_y = snapped.clamp(min_y, max_y);
    }

    let snapped_kind = if x_smart || y_smart {
        Some("Aligned")
    } else {
        Some("Grid")
    };

    SnapResult {
        x: best_x,
        y: best_y,
        guides,
        snapped_kind,
    }
}

/// Arrange all active widgets into a clean right-docked stack (wraps into a second column if needed).
pub fn compute_auto_arrange(
    sizes: &[(i32, i32)],
    work_rect: RECT,
    dpi_scale: f32,
) -> Vec<(i32, i32)> {
    let margin = (16.0 * dpi_scale).round() as i32;
    let gap = (10.0 * dpi_scale).round() as i32;
    let mut positions = Vec::with_capacity(sizes.len());

    let mut col_right = work_rect.right - margin;
    let mut cur_y = work_rect.top + margin;
    let mut col_max_w = 0i32;

    for &(w, h) in sizes {
        if cur_y > work_rect.top + margin && cur_y + h > work_rect.bottom - margin {
            col_right -= col_max_w + gap;
            cur_y = work_rect.top + margin;
            col_max_w = 0;
        }
        let x = (col_right - w).max(work_rect.left);
        let y = cur_y.min((work_rect.bottom - h).max(work_rect.top));
        positions.push((x, y));
        col_max_w = col_max_w.max(w);
        cur_y += h + gap;
    }

    positions
}

pub fn query_monitor_rects_for_point(pt: POINT) -> (RECT, RECT) {
    let mon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as DWORD,
        ..Default::default()
    };
    if mon != 0 && unsafe { GetMonitorInfoW(mon, &mut mi) } != 0 {
        return (mi.rcMonitor, mi.rcWork);
    }
    let fallback = query_work_area();
    let full = RECT {
        left: 0,
        top: 0,
        right: unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(800),
        bottom: unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(600),
    };
    (full, fallback)
}

pub fn query_work_area_for_point(pt: POINT) -> RECT {
    query_monitor_rects_for_point(pt).1
}

pub fn query_work_area_for_hwnd(hwnd: HWND) -> RECT {
    if hwnd != 0 {
        let mon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as DWORD,
            ..Default::default()
        };
        if mon != 0 && unsafe { GetMonitorInfoW(mon, &mut mi) } != 0 {
            return mi.rcWork;
        }
    }
    query_work_area()
}

pub fn query_work_area() -> RECT {
    let mut rc = RECT::default();
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            (&mut rc as *mut RECT).cast::<std::ffi::c_void>(),
            0,
        )
    };
    if ok != 0 && rc.right > rc.left && rc.bottom > rc.top {
        rc
    } else {
        RECT {
            left: 0,
            top: 0,
            right: unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(800),
            bottom: unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(600),
        }
    }
}

pub struct GridOverlay {
    pub hwnd: HWND,
    pub surface: LayeredSurface,
    pub work_rect: RECT,
    pub dpi_scale: f32,
}

impl GridOverlay {
    pub fn create(
        hinstance: HINSTANCE,
        class_wide: &[u16],
        anchor_pt: POINT,
        dpi_scale: f32,
    ) -> Option<Self> {
        let work_rect = query_work_area_for_point(anchor_pt);
        let width = (work_rect.right - work_rect.left).max(1);
        let height = (work_rect.bottom - work_rect.top).max(1);
        let surface = LayeredSurface::new(width, height)?;

        let title = to_wide("FastMeter Grid Overlay");
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
                class_wide.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                work_rect.left,
                work_rect.top,
                width,
                height,
                0,
                0,
                hinstance,
                ptr::null(),
            )
        };
        if hwnd == 0 {
            return None;
        }
        unsafe { ShowWindow(hwnd, SW_SHOWNA) };
        Some(Self {
            hwnd,
            surface,
            work_rect,
            dpi_scale,
        })
    }

    pub fn render(
        &mut self,
        grid_px: u32,
        drag_rect: SnapRect,
        snap: &SnapResult,
        bypass_alt: bool,
        cache: &mut RenderCache,
    ) {
        self.surface.clear();
        {
            let Some(g) = GpGraphics::from_hdc(self.surface.hdc) else {
                return;
            };

            let w = self.surface.width as f32;
            let h = self.surface.height as f32;
            let ox = self.work_rect.left as f32;
            let oy = self.work_rect.top as f32;
            let s = self.dpi_scale;
            let margin = (16.0 * s).round();

            // Subtle alignment grid lines when grid is enabled and Alt isn't held
            if grid_px > 0 && !bypass_alt {
                let step = ((grid_px as f32) * s).round().max(4.0);
                if let (Some(minor_b), Some(major_b)) = (
                    cache.get_brush(Color::from_rgba(255, 255, 255, 11)),
                    cache.get_brush(Color::from_rgba(255, 255, 255, 24)),
                ) {
                    let mut col = 0i32;
                    let mut gx = margin;
                    while gx < w - margin * 0.5 {
                        let b = if col % 4 == 0 { major_b } else { minor_b };
                        unsafe { GdipFillRectangle(g.0, b, gx, 0.0, 1.0, h) };
                        gx += step;
                        col += 1;
                    }
                    let mut row = 0i32;
                    let mut gy = margin;
                    while gy < h - margin * 0.5 {
                        let b = if row % 4 == 0 { major_b } else { minor_b };
                        unsafe { GdipFillRectangle(g.0, b, 0.0, gy, w, 1.0) };
                        gy += step;
                        row += 1;
                    }
                }

                // Safe desktop margin frame (16px inset)
                draw_rounded_box(
                    &g,
                    margin,
                    margin,
                    (w - margin * 2.0).max(2.0),
                    (h - margin * 2.0).max(2.0),
                    10.0 * s,
                    Color::TRANSPARENT,
                    Color::from_rgba(56, 189, 248, 52),
                    1.0 * s,
                );
            }

            // Highlight dragged widget bounding box subtly
            draw_rounded_box(
                &g,
                (drag_rect.x as f32) - ox,
                (drag_rect.y as f32) - oy,
                drag_rect.w as f32,
                drag_rect.h as f32,
                14.0 * s,
                Color::TRANSPARENT,
                Color::from_rgba(56, 189, 248, 175),
                1.5 * s,
            );

            // Magnetic smart alignment guide lines
            if let Some(pen) = GpPen::new(Color::from_rgba(56, 189, 248, 225), 1.5 * s, true) {
                for gl in &snap.guides {
                    let (x0, y0, x1, y1) = if gl.vertical {
                        let px = (gl.pos as f32) - ox;
                        (px, (gl.start as f32) - oy, px, (gl.end as f32) - oy)
                    } else {
                        let py = (gl.pos as f32) - oy;
                        ((gl.start as f32) - ox, py, (gl.end as f32) - ox, py)
                    };
                    let pts = [PointF { X: x0, Y: y0 }, PointF { X: x1, Y: y1 }];
                    unsafe { GdipDrawLines(g.0, pen.0, pts.as_ptr(), 2) };
                }
            }

            // Compact coordinate + snap HUD pill below or above dragged widget
            let lx = ((drag_rect.x as f32) / s).round() as i32;
            let ly = ((drag_rect.y as f32) / s).round() as i32;
            let mode_str = if bypass_alt {
                "Free (Alt)"
            } else {
                snap.snapped_kind.unwrap_or("Free")
            };
            let label = format!("X: {lx}  Y: {ly}  •  {mode_str}");
            let pill_w = 188.0 * s;
            let pill_h = 24.0 * s;
            let pill_x = ((drag_rect.x as f32 - ox) + (drag_rect.w as f32 - pill_w) * 0.5)
                .clamp(margin, (w - pill_w - margin).max(margin));
            let below_y = (drag_rect.y as f32 - oy) + drag_rect.h as f32 + 8.0 * s;
            let pill_y = if below_y + pill_h < h - 4.0 {
                below_y
            } else {
                ((drag_rect.y as f32 - oy) - pill_h - 8.0 * s).max(4.0)
            };

            draw_rounded_box(
                &g,
                pill_x,
                pill_y,
                pill_w,
                pill_h,
                7.0 * s,
                Color::from_rgba(14, 17, 26, 236),
                Color::from_rgba(56, 189, 248, 120),
                1.0 * s,
            );
            if let (Some(font), Some(sf), Some(brush)) = (
                cache.get_font("Segoe UI", 8.5 * 1.3333 * s, FontWeight::Bold),
                cache.get_format(Align::Center, Align::Center),
                cache.get_brush(Color::from_rgba(226, 232, 240, 250)),
            ) {
                let wide = to_wide(&label);
                let rect = RectF {
                    X: pill_x,
                    Y: pill_y,
                    Width: pill_w,
                    Height: pill_h,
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
        self.surface.present(self.hwnd, self.work_rect.left, self.work_rect.top);
    }
}

impl Drop for GridOverlay {
    fn drop(&mut self) {
        if self.hwnd != 0 {
            unsafe { DestroyWindow(self.hwnd) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_snap_to_grid_and_widget_edges() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1152,
        };
        let others = vec![SnapRect {
            x: 1640,
            y: 16,
            w: 264,
            h: 98,
        }];

        // Dragged near Clock's left edge (1643) & 10px stack gap below (16+98+10 = 124) -> snaps cleanly!
        let res = compute_snap(1644, 127, 264, 226, work, 1.0, 12, &others, false);
        assert_eq!(res.x, 1640);
        assert_eq!(res.y, 124);
        assert_eq!(res.snapped_kind, Some("Aligned"));
        assert!(!res.guides.is_empty());

        // Far from other widgets -> snaps onto 12px grid relative to 16px margin (e.g. 16 + 12*k)
        let grid_res = compute_snap(103, 199, 264, 150, work, 1.0, 12, &others, false);
        assert_eq!((grid_res.x - 16) % 12, 0);
        assert_eq!((grid_res.y - 16) % 12, 0);
        assert_eq!(grid_res.snapped_kind, Some("Grid"));

        // Alt bypass leaves exact coordinates untouched (within bounds)
        let free_res = compute_snap(103, 199, 264, 150, work, 1.0, 12, &others, true);
        assert_eq!(free_res.x, 103);
        assert_eq!(free_res.y, 199);
        assert!(free_res.guides.is_empty());
    }

    #[test]
    fn test_auto_arrange_stacks_and_wraps_on_short_screen() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 1366,
            bottom: 720,
        };
        let sizes = vec![(264, 98), (264, 226), (264, 116), (264, 260)];
        let pos = compute_auto_arrange(&sizes, work, 1.0);
        assert_eq!(pos.len(), 4);
        // First 3 fit in column 1 (x = 1366 - 16 - 264 = 1086)
        assert_eq!(pos[0], (1086, 16));
        assert_eq!(pos[1], (1086, 124));
        assert_eq!(pos[2], (1086, 360));
        // 4th widget (260px tall) overflows 720-16=704 bottom -> wraps cleanly to column 2!
        assert_eq!(pos[3], (1086 - 264 - 10, 16));
    }

    #[test]
    fn test_snap_and_auto_arrange_on_secondary_monitor_rect() {
        let secondary_work = RECT {
            left: 1920,
            top: 0,
            right: 3840,
            bottom: 1032,
        };
        let snap = compute_snap(1900, 10, 264, 98, secondary_work, 1.0, 12, &[], false);
        assert!(snap.x >= secondary_work.left);
        assert!(snap.x + 264 <= secondary_work.right);

        let sizes = vec![(264, 98), (264, 226)];
        let pos = compute_auto_arrange(&sizes, secondary_work, 1.0);
        assert_eq!(pos[0], (3840 - 16 - 264, 16));
        assert_eq!(pos[1], (3840 - 16 - 264, 124));
    }
}
