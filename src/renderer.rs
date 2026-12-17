//! Hardware-clean per-pixel ARGB GDI+ renderer for layered desktop widgets.

use crate::audio::AudioBands;
use crate::devices::{ConnectedDevice, DeviceIcon};
use crate::media::{MediaCover, MediaState};
use crate::metrics::{interpolate_text, MeasureSample};
use crate::skin::{
    Align, ButtonAction, ButtonIcon, Color, FontWeight, MeterKind, Orientation, SkinConfig,
};
use crate::win32::*;
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::ptr;
use std::sync::Arc;

pub(crate) struct GpGraphics(pub(crate) *mut c_void);
impl GpGraphics {
    pub(crate) fn from_hdc(hdc: HDC) -> Option<Self> {
        let mut g = ptr::null_mut();
        if unsafe { GdipCreateFromHDC(hdc, &mut g) } == 0 && !g.is_null() {
            unsafe {
                GdipSetSmoothingMode(g, SMOOTHING_MODE_ANTI_ALIAS);
                GdipSetTextRenderingHint(g, TEXT_RENDERING_HINT_ANTI_ALIAS);
                GdipSetPixelOffsetMode(g, PIXEL_OFFSET_MODE_HIGH_QUALITY);
            }
            Some(Self(g))
        } else {
            None
        }
    }
}
impl Drop for GpGraphics {
    fn drop(&mut self) {
        unsafe { GdipDeleteGraphics(self.0) };
    }
}

pub(crate) struct GpBrush(pub(crate) *mut c_void);
impl GpBrush {
    pub(crate) fn solid(color: Color) -> Option<Self> {
        let mut b = ptr::null_mut();
        if unsafe { GdipCreateSolidFill(color.argb(), &mut b) } == 0 && !b.is_null() {
            Some(Self(b))
        } else {
            None
        }
    }
}
impl Drop for GpBrush {
    fn drop(&mut self) {
        unsafe { GdipDeleteBrush(self.0) };
    }
}

pub(crate) struct GpPen(pub(crate) *mut c_void);
impl GpPen {
    pub(crate) fn new(color: Color, width: f32, round_cap: bool) -> Option<Self> {
        let mut p = ptr::null_mut();
        if unsafe { GdipCreatePen1(color.argb(), width, UNIT_PIXEL, &mut p) } == 0 && !p.is_null() {
            if round_cap {
                unsafe {
                    GdipSetPenStartCap(p, LINE_CAP_ROUND);
                    GdipSetPenEndCap(p, LINE_CAP_ROUND);
                    GdipSetPenLineJoin(p, LINE_JOIN_ROUND);
                }
            }
            Some(Self(p))
        } else {
            None
        }
    }
}
impl Drop for GpPen {
    fn drop(&mut self) {
        unsafe { GdipDeletePen(self.0) };
    }
}

struct GpPath(*mut c_void);
impl GpPath {
    fn rounded_rect(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Self> {
        let mut p = ptr::null_mut();
        if unsafe { GdipCreatePath(FILL_MODE_ALTERNATE, &mut p) } != 0 || p.is_null() {
            return None;
        }
        let r = radius.min(w * 0.5).min(h * 0.5).max(0.0);
        let d = r * 2.0;
        if d <= 0.5 {
            unsafe {
                GdipAddPathArc(p, x, y, 0.1, 0.1, 180.0, 90.0);
                GdipAddPathArc(p, x + w - 0.1, y, 0.1, 0.1, 270.0, 90.0);
                GdipAddPathArc(p, x + w - 0.1, y + h - 0.1, 0.1, 0.1, 0.0, 90.0);
                GdipAddPathArc(p, x, y + h - 0.1, 0.1, 0.1, 90.0, 90.0);
                GdipClosePathFigure(p);
            }
        } else {
            unsafe {
                GdipAddPathArc(p, x, y, d, d, 180.0, 90.0);
                GdipAddPathArc(p, x + w - d, y, d, d, 270.0, 90.0);
                GdipAddPathArc(p, x + w - d, y + h - d, d, d, 0.0, 90.0);
                GdipAddPathArc(p, x, y + h - d, d, d, 90.0, 90.0);
                GdipClosePathFigure(p);
            }
        }
        Some(Self(p))
    }
}
impl Drop for GpPath {
    fn drop(&mut self) {
        unsafe { GdipDeletePath(self.0) };
    }
}

pub struct GpFontFamily(*mut c_void);
impl GpFontFamily {
    fn from_name_or_fallback(name: &str) -> Option<Self> {
        let wide = to_wide(name);
        let mut ff = ptr::null_mut();
        if unsafe { GdipCreateFontFamilyFromName(wide.as_ptr(), ptr::null_mut(), &mut ff) } == 0
            && !ff.is_null()
        {
            return Some(Self(ff));
        }
        if unsafe { GdipGetGenericFontFamilySansSerif(&mut ff) } == 0 && !ff.is_null() {
            return Some(Self(ff));
        }
        None
    }
}
impl Drop for GpFontFamily {
    fn drop(&mut self) {
        unsafe { GdipDeleteFontFamily(self.0) };
    }
}

pub struct GpFont(*mut c_void);
impl GpFont {
    fn new(family: &GpFontFamily, size_px: f32, weight: FontWeight) -> Option<Self> {
        let style = match weight {
            FontWeight::Regular => FONT_STYLE_REGULAR,
            FontWeight::Bold => FONT_STYLE_BOLD,
            FontWeight::Italic => FONT_STYLE_ITALIC,
        };
        let mut f = ptr::null_mut();
        if unsafe { GdipCreateFont(family.0, size_px, style, UNIT_PIXEL, &mut f) } == 0
            && !f.is_null()
        {
            Some(Self(f))
        } else {
            None
        }
    }
}
impl Drop for GpFont {
    fn drop(&mut self) {
        unsafe { GdipDeleteFont(self.0) };
    }
}

pub struct GpStringFormat(*mut c_void);
impl GpStringFormat {
    fn new(h: Align, v: Align) -> Option<Self> {
        let mut sf = ptr::null_mut();
        if unsafe { GdipCreateStringFormat(0, 0, &mut sf) } != 0 || sf.is_null() {
            return None;
        }
        let ha = match h {
            Align::Near => STRING_ALIGNMENT_NEAR,
            Align::Center => STRING_ALIGNMENT_CENTER,
            Align::Far => STRING_ALIGNMENT_FAR,
        };
        let va = match v {
            Align::Near => STRING_ALIGNMENT_NEAR,
            Align::Center => STRING_ALIGNMENT_CENTER,
            Align::Far => STRING_ALIGNMENT_FAR,
        };
        unsafe {
            GdipSetStringFormatAlign(sf, ha);
            GdipSetStringFormatLineAlign(sf, va);
            GdipSetStringFormatTrimming(sf, STRING_TRIMMING_ELLIPSIS_CHAR);
        }
        Some(Self(sf))
    }
}
impl Drop for GpStringFormat {
    fn drop(&mut self) {
        unsafe { GdipDeleteStringFormat(self.0) };
    }
}

struct GpCoverBitmap {
    img: *mut c_void,
    _cover: Arc<MediaCover>,
}

impl Drop for GpCoverBitmap {
    fn drop(&mut self) {
        if !self.img.is_null() {
            unsafe { GdipDisposeImage(self.img) };
        }
    }
}

/// Persistent GDI+ font, brush, string format & decoded cover art cache shared across widgets and frames.
#[derive(Default)]
pub struct RenderCache {
    families: HashMap<String, GpFontFamily>,
    fonts: HashMap<(String, u32, u8), GpFont>,
    font_order: VecDeque<(String, u32, u8)>,
    formats: HashMap<(u8, u8), GpStringFormat>,
    brushes: HashMap<u32, GpBrush>,
    brush_order: VecDeque<u32>,
    cover_bmp: Option<(u64, GpCoverBitmap)>,
}

impl RenderCache {
    pub(crate) fn get_brush(&mut self, color: Color) -> Option<*mut c_void> {
        let key = color.argb();
        if let Some(b) = self.brushes.get(&key) {
            return Some(b.0);
        }
        // Evict one oldest brush at a time so multiple pointers held in the same draw call stay valid.
        if self.brushes.len() >= 256 {
            if let Some(oldest) = self.brush_order.pop_front() {
                self.brushes.remove(&oldest);
            }
        }
        let b = GpBrush::solid(color)?;
        let ptr = b.0;
        self.brushes.insert(key, b);
        self.brush_order.push_back(key);
        Some(ptr)
    }

    pub(crate) fn get_cover_image(&mut self, cover: &Arc<MediaCover>) -> Option<*mut c_void> {
        if let Some((h, ref cached)) = self.cover_bmp {
            if h == cover.hash {
                return Some(cached.img);
            }
        }
        self.cover_bmp = None;
        let expected = (cover.width as usize) * (cover.height as usize) * 4;
        if cover.width == 0 || cover.height == 0 || cover.pbgra.len() < expected {
            return None;
        }
        let owned = Arc::clone(cover);
        let mut img = ptr::null_mut();
        let status = unsafe {
            GdipCreateBitmapFromScan0(
                owned.width as i32,
                owned.height as i32,
                (owned.width * 4) as i32,
                PIXEL_FORMAT_32BPP_PARGB,
                owned.pbgra.as_ptr() as *mut u8,
                &mut img,
            )
        };
        if status != 0 || img.is_null() {
            return None;
        }
        self.cover_bmp = Some((
            owned.hash,
            GpCoverBitmap {
                img,
                _cover: owned,
            },
        ));
        self.cover_bmp.as_ref().map(|(_, c)| c.img)
    }

    pub(crate) fn get_font(
        &mut self,
        face: &str,
        px_size: f32,
        weight: FontWeight,
    ) -> Option<*const c_void> {
        let w_key = match weight {
            FontWeight::Regular => 0u8,
            FontWeight::Bold => 1u8,
            FontWeight::Italic => 2u8,
        };
        let key = (face.to_string(), px_size.to_bits(), w_key);
        if let Some(f) = self.fonts.get(&key) {
            return Some(f.0);
        }
        if !self.families.contains_key(face) {
            if let Some(ff) = GpFontFamily::from_name_or_fallback(face) {
                self.families.insert(face.to_string(), ff);
            }
        }
        let ff = self.families.get(face)?;
        if self.fonts.len() >= 128 {
            if let Some(oldest) = self.font_order.pop_front() {
                self.fonts.remove(&oldest);
            }
        }
        let font = GpFont::new(ff, px_size, weight)?;
        let ptr = font.0;
        self.fonts.insert(key.clone(), font);
        self.font_order.push_back(key);
        Some(ptr)
    }

    pub(crate) fn get_format(&mut self, h: Align, v: Align) -> Option<*const c_void> {
        let hk = h as u8;
        let vk = v as u8;
        let key = (hk, vk);
        if let Some(sf) = self.formats.get(&key) {
            return Some(sf.0);
        }
        let sf = GpStringFormat::new(h, v)?;
        let ptr = sf.0;
        self.formats.insert(key, sf);
        Some(ptr)
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_skin(
    surface: &mut LayeredSurface,
    skin: &SkinConfig,
    samples: &HashMap<String, MeasureSample>,
    devices: &[ConnectedDevice],
    media: &MediaState,
    audio: &AudioBands,
    hovered_meter: Option<usize>,
    dpi_scale: f32,
    cache: &mut RenderCache,
) {
    surface.clear();
    let Some(g) = GpGraphics::from_hdc(surface.hdc) else {
        return;
    };

    let s = dpi_scale;
    let w = surface.width as f32;
    let h = surface.height as f32;

    // Background card + border
    let inset = (skin.border_width * s * 0.5).max(0.5);
    if skin.background_color.alpha() > 0 {
        if let (Some(path), Some(brush)) = (
            GpPath::rounded_rect(
                inset,
                inset,
                (w - inset * 2.0).max(1.0),
                (h - inset * 2.0).max(1.0),
                skin.corner_radius * s,
            ),
            cache.get_brush(skin.background_color),
        ) {
            unsafe { GdipFillPath(g.0, brush, path.0) };
        }
    }

    if skin.border_width > 0.0 && skin.border_color.alpha() > 0 {
        if let (Some(path), Some(pen)) = (
            GpPath::rounded_rect(
                inset,
                inset,
                (w - inset * 2.0).max(1.0),
                (h - inset * 2.0).max(1.0),
                skin.corner_radius * s,
            ),
            GpPen::new(skin.border_color, skin.border_width * s, false),
        ) {
            unsafe { GdipDrawPath(g.0, pen.0, path.0) };
        }
    }

    // Meters in declaration order
    for (meter_idx, meter) in skin.meters.iter().enumerate() {
        let mx = meter.x * s;
        let my = meter.y * s;
        let mw = meter.w * s;
        let mh = meter.h * s;

        match &meter.kind {
            MeterKind::Rectangle {
                fill_color,
                stroke_color,
                stroke_width,
                corner_radius,
            } => {
                draw_rounded_box(
                    &g,
                    mx,
                    my,
                    mw,
                    mh,
                    *corner_radius * s,
                    *fill_color,
                    *stroke_color,
                    *stroke_width * s,
                );
            }
            MeterKind::DeviceBatteries {
                cols,
                max_devices,
                ring_width,
                track_color,
                text_color,
                sub_color,
            } => {
                draw_device_batteries(
                    &g,
                    mx,
                    my,
                    mw,
                    mh,
                    s,
                    devices,
                    *cols,
                    *max_devices,
                    *ring_width * s,
                    *track_color,
                    *text_color,
                    *sub_color,
                    cache,
                );
            }
            MeterKind::Button {
                action,
                icon,
                fill_color,
                hover_color,
                icon_color,
                corner_radius,
                dynamic_color,
            } => {
                let is_hovered = hovered_meter == Some(meter_idx);
                let (bg, stroke, eff_icon) = match (dynamic_color, media.cover.as_ref()) {
                    (true, Some(cover)) => {
                        if matches!(action, ButtonAction::PlayPause) {
                            let base = Color(cover.accent);
                            (
                                base.with_alpha(if is_hovered { 255 } else { 228 }),
                                Color::TRANSPARENT,
                                Color(cover.icon_on_accent),
                            )
                        } else {
                            let base = Color(cover.accent);
                            (
                                base.with_alpha(if is_hovered { 74 } else { 32 }),
                                base.with_alpha(if is_hovered { 150 } else { 70 }),
                                Color(cover.secondary).with_alpha(245),
                            )
                        }
                    }
                    _ => (
                        if is_hovered { *hover_color } else { *fill_color },
                        Color::TRANSPARENT,
                        *icon_color,
                    ),
                };
                draw_rounded_box(
                    &g,
                    mx,
                    my,
                    mw,
                    mh,
                    *corner_radius * s,
                    bg,
                    stroke,
                    if stroke.alpha() > 0 { 1.0 * s } else { 0.0 },
                );
                draw_button_icon(
                    &g,
                    mx,
                    my,
                    mw,
                    mh,
                    s,
                    icon,
                    eff_icon,
                    media.is_playing,
                    cache,
                );
            }
            MeterKind::CoverArt {
                corner_radius,
                back_color,
                border_color,
                border_width,
                dynamic_border,
            } => {
                draw_cover_art(
                    &g,
                    mx,
                    my,
                    mw,
                    mh,
                    s,
                    *corner_radius * s,
                    *back_color,
                    *border_color,
                    *border_width * s,
                    *dynamic_border,
                    media.cover.as_ref(),
                    cache,
                );
            }
            MeterKind::AudioBands {
                back_color,
                bass_color,
                voice_color,
                others_color,
                label_color,
                dynamic_color,
                show_labels,
            } => {
                draw_audio_bands(
                    &g,
                    mx,
                    my,
                    mw,
                    mh,
                    s,
                    *back_color,
                    *bass_color,
                    *voice_color,
                    *others_color,
                    *label_color,
                    *dynamic_color,
                    *show_labels,
                    media,
                    audio,
                    cache,
                );
            }
            MeterKind::Bar {
                measure_name,
                bar_color,
                back_color,
                corner_radius,
                orientation,
            } => {
                let ratio = normalized_ratio(samples.get(measure_name));
                if back_color.alpha() > 0 {
                    draw_rounded_box(
                        &g,
                        mx,
                        my,
                        mw,
                        mh,
                        *corner_radius * s,
                        *back_color,
                        Color::TRANSPARENT,
                        0.0,
                    );
                }
                if ratio > 0.005 && bar_color.alpha() > 0 {
                    let (bx, by, bw, bh) = match orientation {
                        Orientation::Horizontal => (mx, my, (mw * ratio).max(2.0 * s), mh),
                        Orientation::Vertical => {
                            let fh = (mh * ratio).max(2.0 * s);
                            (mx, my + (mh - fh), mw, fh)
                        }
                    };
                    draw_rounded_box(
                        &g,
                        bx,
                        by,
                        bw,
                        bh,
                        *corner_radius * s,
                        *bar_color,
                        Color::TRANSPARENT,
                        0.0,
                    );
                }
            }
            MeterKind::Roundline {
                measure_name,
                start_angle,
                rotation_angle,
                line_width,
                line_color,
                back_color,
            } => {
                let lw = *line_width * s;
                let pad = lw * 0.5 + 1.0;
                let aw = (mw - pad * 2.0).max(2.0);
                let ah = (mh - pad * 2.0).max(2.0);
                let ax = mx + pad;
                let ay = my + pad;

                if back_color.alpha() > 0 {
                    if let Some(pen) = GpPen::new(*back_color, lw, true) {
                        unsafe { GdipDrawArc(g.0, pen.0, ax, ay, aw, ah, *start_angle, *rotation_angle) };
                    }
                }
                let ratio = normalized_ratio(samples.get(measure_name));
                let sweep = *rotation_angle * ratio;
                if sweep.abs() > 0.5 && line_color.alpha() > 0 {
                    if let Some(pen) = GpPen::new(*line_color, lw, true) {
                        unsafe { GdipDrawArc(g.0, pen.0, ax, ay, aw, ah, *start_angle, sweep) };
                    }
                }
            }
            MeterKind::Graph {
                measure_name,
                line_color,
                fill_color,
                back_color,
                line_width,
                history_size,
                auto_scale,
            } => {
                draw_graph(
                    &g,
                    mx,
                    my,
                    mw,
                    mh,
                    s,
                    samples.get(measure_name),
                    *line_color,
                    *fill_color,
                    *back_color,
                    *line_width * s,
                    *history_size,
                    *auto_scale,
                );
            }
            MeterKind::String {
                text,
                font_face,
                font_size,
                font_weight,
                font_color,
                h_align,
                v_align,
                dynamic_color,
            } => {
                let eff_color = match (dynamic_color, media.cover.as_ref()) {
                    (true, Some(cover)) => Color(cover.accent).with_alpha(font_color.alpha()),
                    _ => *font_color,
                };
                if eff_color.alpha() == 0 {
                    continue;
                }
                let rendered = interpolate_text(text, samples);
                if rendered.is_empty() {
                    continue;
                }
                let px_size = (*font_size) * 1.3333 * s;
                if let (Some(font_ptr), Some(sf_ptr), Some(brush)) = (
                    cache.get_font(font_face, px_size, *font_weight),
                    cache.get_format(*h_align, *v_align),
                    cache.get_brush(eff_color),
                ) {
                    let wide = to_wide(&rendered);
                    let rect = RectF {
                        X: mx,
                        Y: my,
                        Width: mw,
                        Height: mh,
                    };
                    unsafe {
                        GdipDrawString(
                            g.0,
                            wide.as_ptr(),
                            (wide.len() as i32) - 1,
                            font_ptr,
                            &rect,
                            sf_ptr,
                            brush,
                        );
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_cover_art(
    g: &GpGraphics,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    radius: f32,
    back_color: Color,
    border_color: Color,
    border_width: f32,
    dynamic_border: bool,
    cover: Option<&Arc<MediaCover>>,
    cache: &mut RenderCache,
) {
    draw_rounded_box(g, x, y, w, h, radius, back_color, Color::TRANSPARENT, 0.0);

    if let Some(cov) = cover {
        if let (Some(img), Some(clip)) = (
            cache.get_cover_image(cov),
            GpPath::rounded_rect(x, y, w, h, radius),
        ) {
            unsafe {
                GdipSetClipPath(g.0, clip.0, COMBINE_MODE_REPLACE);
                GdipSetInterpolationMode(g.0, INTERPOLATION_HIGH_QUALITY_BICUBIC);
                GdipDrawImageRectRect(
                    g.0,
                    img,
                    x,
                    y,
                    w,
                    h,
                    0.0,
                    0.0,
                    cov.width as f32,
                    cov.height as f32,
                    UNIT_PIXEL,
                    ptr::null(),
                    ptr::null(),
                    ptr::null_mut(),
                );
                GdipResetClip(g.0);
            }
        }
    } else {
        // Minimalist music note fallback when no track art is present
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let col = Color::from_rgba(148, 163, 184, 130);
        if let (Some(pen), Some(brush)) = (GpPen::new(col, (1.8 * s).max(1.2), true), cache.get_brush(col)) {
            let note_h = h * 0.34;
            let note_w = w * 0.24;
            let stem = [
                PointF {
                    X: cx - note_w * 0.3,
                    Y: cy + note_h * 0.35,
                },
                PointF {
                    X: cx - note_w * 0.3,
                    Y: cy - note_h * 0.48,
                },
                PointF {
                    X: cx + note_w * 0.55,
                    Y: cy - note_h * 0.62,
                },
                PointF {
                    X: cx + note_w * 0.55,
                    Y: cy + note_h * 0.22,
                },
            ];
            unsafe {
                GdipDrawLines(g.0, pen.0, stem.as_ptr(), stem.len() as i32);
                GdipFillRectangle(g.0, brush, cx - note_w * 0.62, cy + note_h * 0.22, 4.8 * s, 3.6 * s);
                GdipFillRectangle(g.0, brush, cx + note_w * 0.22, cy + note_h * 0.08, 4.8 * s, 3.6 * s);
            }
        }
    }

    let eff_border = match (dynamic_border, cover) {
        (true, Some(cov)) => Color(cov.accent).with_alpha(135),
        _ => border_color,
    };
    if border_width > 0.0 && eff_border.alpha() > 0 {
        let inset = border_width * 0.5;
        draw_rounded_box(
            g,
            x + inset,
            y + inset,
            (w - border_width).max(1.0),
            (h - border_width).max(1.0),
            radius,
            Color::TRANSPARENT,
            eff_border,
            border_width,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_audio_bands(
    g: &GpGraphics,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    back_color: Color,
    bass_color: Color,
    voice_color: Color,
    others_color: Color,
    label_color: Color,
    dynamic_color: bool,
    show_labels: bool,
    media: &MediaState,
    audio: &AudioBands,
    cache: &mut RenderCache,
) {
    if back_color.alpha() > 0 {
        draw_rounded_box(g, x, y, w, h, 8.0 * s, back_color, Color::TRANSPARENT, 0.0);
    }

    let (c_bass, c_voice, c_others) = match (dynamic_color, media.cover.as_ref()) {
        (true, Some(cov)) => (
            Color(cov.deep).with_alpha(230),
            Color(cov.accent).with_alpha(245),
            Color(cov.secondary).with_alpha(225),
        ),
        _ => (bass_color, voice_color, others_color),
    };

    let zone_colors = [c_bass, c_voice, c_others];
    let labels = ["BASS", "VOICE", "OTHERS"];

    let pad_x = 10.0 * s;
    let zone_gap = 12.0 * s;
    let zone_w = ((w - pad_x * 2.0 - zone_gap * 2.0) / 3.0).max(16.0);
    let label_h = if show_labels { 9.5 * s } else { 0.0 };
    let wave_top = y + 3.0 * s;
    let wave_h = (h - 5.5 * s - label_h).max(6.0);
    let wave_cy = wave_top + wave_h * 0.5;
    let min_pill_h = (2.4 * s).min(wave_h);
    let bar_w = (2.6 * s).clamp(1.8, (zone_w - 6.0 * s) / 6.0);

    for z in 0..3 {
        let zx = x + pad_x + (z as f32) * (zone_w + zone_gap);

        // Whisper-thin vertical divider between Bass | Voice | Others
        if z > 0 {
            let div_x = zx - zone_gap * 0.5;
            if let Some(div_b) = cache.get_brush(Color::from_rgba(255, 255, 255, 20)) {
                unsafe {
                    GdipFillRectangle(
                        g.0,
                        div_b,
                        div_x - 0.5 * s,
                        wave_top + 2.0 * s,
                        1.0 * s,
                        (wave_h - 4.0 * s).max(2.0),
                    );
                }
            }
        }

        // 4 slender symmetric sound-wave pills per band
        let bars = &audio.bars[z * 4..(z + 1) * 4];
        let step = zone_w / 4.0;
        let col = zone_colors[z];
        for (bi, &val) in bars.iter().enumerate() {
            let amp = if media.is_playing || audio.active {
                val.clamp(0.0, 1.0)
            } else {
                0.0
            };
            let bh = min_pill_h + amp * (wave_h - min_pill_h);
            let alpha = if amp > 0.02 {
                ((155.0 + amp * 100.0).min(255.0) as u8).min(col.alpha())
            } else {
                col.alpha().min(105)
            };
            let bx = zx + (bi as f32 + 0.5) * step - bar_w * 0.5;
            let by = wave_cy - bh * 0.5;
            draw_rounded_box(
                g,
                bx,
                by,
                bar_w,
                bh,
                bar_w * 0.5,
                col.with_alpha(alpha),
                Color::TRANSPARENT,
                0.0,
            );
        }

        if show_labels {
            let l_col = if audio.active && media.is_playing {
                col.with_alpha(205)
            } else {
                label_color
            };
            if let (Some(font), Some(sf), Some(brush)) = (
                cache.get_font("Segoe UI", 6.2 * 1.3333 * s, FontWeight::Bold),
                cache.get_format(Align::Center, Align::Center),
                cache.get_brush(l_col),
            ) {
                let wide = to_wide(labels[z]);
                let rect = RectF {
                    X: zx - 2.0 * s,
                    Y: y + h - label_h - 1.0 * s,
                    Width: zone_w + 4.0 * s,
                    Height: label_h,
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
    }
}

#[inline]
fn normalized_ratio(sample: Option<&MeasureSample>) -> f32 {
    let Some(s) = sample else {
        return 0.0;
    };
    let span = s.max - s.min;
    if span <= 0.0 {
        return 0.0;
    }
    ((s.value - s.min) / span).clamp(0.0, 1.0) as f32
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_rounded_box(
    g: &GpGraphics,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
    fill: Color,
    stroke: Color,
    stroke_w: f32,
) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    if radius <= 0.5 {
        if fill.alpha() > 0 {
            if let Some(b) = GpBrush::solid(fill) {
                unsafe { GdipFillRectangle(g.0, b.0, x, y, w, h) };
            }
        }
        if stroke_w > 0.0 && stroke.alpha() > 0 {
            if let Some(p) = GpPen::new(stroke, stroke_w, false) {
                unsafe { GdipDrawRectangle(g.0, p.0, x, y, w, h) };
            }
        }
        return;
    }
    if let Some(path) = GpPath::rounded_rect(x, y, w, h, radius) {
        if fill.alpha() > 0 {
            if let Some(b) = GpBrush::solid(fill) {
                unsafe { GdipFillPath(g.0, b.0, path.0) };
            }
        }
        if stroke_w > 0.0 && stroke.alpha() > 0 {
            if let Some(p) = GpPen::new(stroke, stroke_w, false) {
                unsafe { GdipDrawPath(g.0, p.0, path.0) };
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_graph(
    g: &GpGraphics,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    sample: Option<&MeasureSample>,
    line_color: Color,
    fill_color: Color,
    back_color: Color,
    line_width: f32,
    history_size: usize,
    auto_scale: bool,
) {
    if back_color.alpha() > 0 {
        draw_rounded_box(g, x, y, w, h, 6.0 * s, back_color, Color::TRANSPARENT, 0.0);
    }

    let Some(sample) = sample else {
        return;
    };
    let count = sample.history.len().min(history_size);
    if count < 2 {
        return;
    }

    let min_v = if auto_scale { 0.0 } else { sample.min };
    let max_v = if auto_scale {
        sample
            .history
            .iter()
            .copied()
            .fold(1.0_f64, f64::max)
    } else {
        sample.max
    };
    let span = (max_v - min_v).max(1e-6);

    let pad = 3.0 * s;
    let gw = (w - pad * 2.0).max(2.0);
    let gh = (h - pad * 2.0).max(2.0);
    let gx = x + pad;
    let gy = y + pad;

    let start_idx = sample.history.len().saturating_sub(count);
    let step_x = gw / ((history_size.max(2) - 1) as f32);
    let offset_x = gx + gw - step_x * ((count - 1) as f32);

    let mut line_pts = Vec::with_capacity(count);
    for (i, val) in sample.history.iter().skip(start_idx).enumerate() {
        let norm = ((*val - min_v) / span).clamp(0.0, 1.0) as f32;
        let px = offset_x + (i as f32) * step_x;
        let py = gy + gh * (1.0 - norm);
        line_pts.push(PointF { X: px, Y: py });
    }

    if fill_color.alpha() > 0 {
        let mut poly_pts = Vec::with_capacity(count + 2);
        poly_pts.push(PointF {
            X: line_pts[0].X,
            Y: gy + gh,
        });
        poly_pts.extend_from_slice(&line_pts);
        poly_pts.push(PointF {
            X: line_pts[line_pts.len() - 1].X,
            Y: gy + gh,
        });
        if let Some(brush) = GpBrush::solid(fill_color) {
            unsafe {
                GdipFillPolygon(
                    g.0,
                    brush.0,
                    poly_pts.as_ptr(),
                    poly_pts.len() as i32,
                    FILL_MODE_ALTERNATE,
                );
            }
        }
    }

    if line_color.alpha() > 0 {
        if let Some(pen) = GpPen::new(line_color, line_width, true) {
            unsafe { GdipDrawLines(g.0, pen.0, line_pts.as_ptr(), line_pts.len() as i32) };
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_device_batteries(
    g: &GpGraphics,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    devices: &[ConnectedDevice],
    cols: usize,
    max_devices: usize,
    ring_width: f32,
    track_color: Color,
    text_color: Color,
    sub_color: Color,
    cache: &mut RenderCache,
) {
    let shown_count = devices.len().min(max_devices);
    if shown_count == 0 {
        if let (Some(font), Some(sf), Some(brush)) = (
            cache.get_font("Segoe UI", 10.5 * 1.3333 * s, FontWeight::Regular),
            cache.get_format(Align::Center, Align::Center),
            cache.get_brush(sub_color),
        ) {
            let wide = to_wide("No connected devices");
            let rect = RectF {
                X: x,
                Y: y,
                Width: w,
                Height: h,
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
        return;
    }

    let cols = cols.max(1);
    let rows = shown_count.div_ceil(cols).max(1);
    let cell_w = w / (cols as f32);
    let cell_h = h / (rows as f32);

    let dial_size = (cell_w - 14.0 * s)
        .min(cell_h - 34.0 * s)
        .clamp(28.0 * s, 48.0 * s);

    for (idx, dev) in devices.iter().take(shown_count).enumerate() {
        let col = idx % cols;
        let row = idx / cols;
        let cx0 = x + (col as f32) * cell_w;
        let cy0 = y + (row as f32) * cell_h;

        let dx = cx0 + (cell_w - dial_size) * 0.5;
        let dy = cy0 + 2.0 * s;
        let pad = ring_width * 0.5 + 1.0;
        let aw = (dial_size - pad * 2.0).max(4.0);
        let ah = (dial_size - pad * 2.0).max(4.0);
        let ax = dx + pad;
        let ay = dy + pad;

        if track_color.alpha() > 0 {
            if let Some(pen) = GpPen::new(track_color, ring_width, true) {
                unsafe { GdipDrawArc(g.0, pen.0, ax, ay, aw, ah, -90.0, 360.0) };
            }
        }

        let (ring_color, sweep, pct_label) = match dev.battery {
            Some(pct) => {
                let col = if pct >= 50 {
                    Color::from_rgba(52, 211, 153, 255)
                } else if pct >= 20 {
                    Color::from_rgba(251, 191, 36, 255)
                } else {
                    Color::from_rgba(248, 113, 113, 255)
                };
                let label = if dev.charging {
                    format!("{pct}%⚡")
                } else {
                    format!("{pct}%")
                };
                (col, 360.0 * (pct as f32) / 100.0, label)
            }
            None => (
                Color::from_rgba(56, 189, 248, 200),
                360.0,
                String::from("ON"),
            ),
        };

        if sweep > 1.0 {
            if let Some(pen) = GpPen::new(ring_color, ring_width, true) {
                unsafe { GdipDrawArc(g.0, pen.0, ax, ay, aw, ah, -90.0, sweep) };
            }
        }

        draw_device_icon(
            g,
            dx + dial_size * 0.5,
            dy + dial_size * 0.5,
            dial_size * 0.42,
            s,
            dev.icon,
            text_color,
        );

        // Percentage text below dial
        if let (Some(font), Some(sf), Some(brush)) = (
            cache.get_font("Segoe UI", 9.5 * 1.3333 * s, FontWeight::Bold),
            cache.get_format(Align::Center, Align::Near),
            cache.get_brush(text_color),
        ) {
            let wide = to_wide(&pct_label);
            let rect = RectF {
                X: cx0 + 2.0 * s,
                Y: dy + dial_size + 3.0 * s,
                Width: (cell_w - 4.0 * s).max(8.0),
                Height: 16.0 * s,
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

        // Device short name below percentage
        if let (Some(font), Some(sf), Some(brush)) = (
            cache.get_font("Segoe UI", 8.0 * 1.3333 * s, FontWeight::Regular),
            cache.get_format(Align::Center, Align::Near),
            cache.get_brush(sub_color),
        ) {
            let short = shorten_device_name(&dev.name);
            let wide = to_wide(&short);
            let rect = RectF {
                X: cx0 + 2.0 * s,
                Y: dy + dial_size + 18.0 * s,
                Width: (cell_w - 4.0 * s).max(8.0),
                Height: 14.0 * s,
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
}

fn shorten_device_name(name: &str) -> String {
    let trimmed = name
        .trim()
        .strip_suffix("Hands-Free AG")
        .or_else(|| name.trim().strip_suffix("Hands-Free"))
        .unwrap_or(name.trim())
        .trim();
    if trimmed.chars().count() <= 10 {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(9).collect();
        s.push('…');
        s
    }
}

fn draw_device_icon(
    g: &GpGraphics,
    cx: f32,
    cy: f32,
    r: f32,
    s: f32,
    icon: DeviceIcon,
    color: Color,
) {
    let stroke = (1.5 * s).max(1.2);
    let Some(pen) = GpPen::new(color, stroke, true) else {
        return;
    };

    match icon {
        DeviceIcon::Pc => {
            // Laptop screen + base
            let sw = r * 1.45;
            let sh = r * 0.92;
            unsafe {
                GdipDrawRectangle(g.0, pen.0, cx - sw * 0.5, cy - sh * 0.62, sw, sh);
            }
            let pts = [
                PointF {
                    X: cx - sw * 0.68,
                    Y: cy + sh * 0.48,
                },
                PointF {
                    X: cx + sw * 0.68,
                    Y: cy + sh * 0.48,
                },
            ];
            unsafe { GdipDrawLines(g.0, pen.0, pts.as_ptr(), 2) };
        }
        DeviceIcon::Headphones => {
            // Headband arc + two earcups
            let hr = r * 0.85;
            unsafe {
                GdipDrawArc(
                    g.0,
                    pen.0,
                    cx - hr,
                    cy - hr * 0.9,
                    hr * 2.0,
                    hr * 1.8,
                    180.0,
                    180.0,
                );
            }
            let cup_w = r * 0.34;
            let cup_h = r * 0.62;
            if let Some(brush) = GpBrush::solid(color) {
                unsafe {
                    GdipFillRectangle(g.0, brush.0, cx - hr - cup_w * 0.35, cy - cup_h * 0.15, cup_w, cup_h);
                    GdipFillRectangle(g.0, brush.0, cx + hr - cup_w * 0.65, cy - cup_h * 0.15, cup_w, cup_h);
                }
            }
        }
        DeviceIcon::Phone => {
            let pw = r * 0.92;
            let ph = r * 1.55;
            draw_rounded_box(
                g,
                cx - pw * 0.5,
                cy - ph * 0.5,
                pw,
                ph,
                2.2 * s,
                Color::TRANSPARENT,
                color,
                stroke,
            );
            let bar = [
                PointF {
                    X: cx - pw * 0.2,
                    Y: cy + ph * 0.33,
                },
                PointF {
                    X: cx + pw * 0.2,
                    Y: cy + ph * 0.33,
                },
            ];
            unsafe { GdipDrawLines(g.0, pen.0, bar.as_ptr(), 2) };
        }
        DeviceIcon::Mouse => {
            let mw = r * 0.95;
            let mh = r * 1.45;
            draw_rounded_box(
                g,
                cx - mw * 0.5,
                cy - mh * 0.5,
                mw,
                mh,
                mw * 0.45,
                Color::TRANSPARENT,
                color,
                stroke,
            );
            let wheel = [
                PointF {
                    X: cx,
                    Y: cy - mh * 0.28,
                },
                PointF {
                    X: cx,
                    Y: cy - mh * 0.06,
                },
            ];
            unsafe { GdipDrawLines(g.0, pen.0, wheel.as_ptr(), 2) };
        }
        DeviceIcon::Keyboard => {
            let kw = r * 1.6;
            let kh = r * 0.92;
            draw_rounded_box(
                g,
                cx - kw * 0.5,
                cy - kh * 0.5,
                kw,
                kh,
                2.0 * s,
                Color::TRANSPARENT,
                color,
                stroke,
            );
            let row1 = [
                PointF {
                    X: cx - kw * 0.32,
                    Y: cy - kh * 0.14,
                },
                PointF {
                    X: cx + kw * 0.32,
                    Y: cy - kh * 0.14,
                },
            ];
            let row2 = [
                PointF {
                    X: cx - kw * 0.24,
                    Y: cy + kh * 0.18,
                },
                PointF {
                    X: cx + kw * 0.24,
                    Y: cy + kh * 0.18,
                },
            ];
            unsafe {
                GdipDrawLines(g.0, pen.0, row1.as_ptr(), 2);
                GdipDrawLines(g.0, pen.0, row2.as_ptr(), 2);
            }
        }
        DeviceIcon::Gamepad => {
            let gw = r * 1.6;
            let gh = r * 0.95;
            draw_rounded_box(
                g,
                cx - gw * 0.5,
                cy - gh * 0.5,
                gw,
                gh,
                gh * 0.42,
                Color::TRANSPARENT,
                color,
                stroke,
            );
            let h_cross = [
                PointF {
                    X: cx - gw * 0.32,
                    Y: cy,
                },
                PointF {
                    X: cx - gw * 0.12,
                    Y: cy,
                },
            ];
            let v_cross = [
                PointF {
                    X: cx - gw * 0.22,
                    Y: cy - gh * 0.18,
                },
                PointF {
                    X: cx - gw * 0.22,
                    Y: cy + gh * 0.18,
                },
            ];
            unsafe {
                GdipDrawLines(g.0, pen.0, h_cross.as_ptr(), 2);
                GdipDrawLines(g.0, pen.0, v_cross.as_ptr(), 2);
            }
            if let Some(brush) = GpBrush::solid(color) {
                let d = 2.2 * s;
                unsafe {
                    GdipFillRectangle(g.0, brush.0, cx + gw * 0.16, cy - gh * 0.14, d, d);
                    GdipFillRectangle(g.0, brush.0, cx + gw * 0.26, cy + gh * 0.04, d, d);
                }
            }
        }
        DeviceIcon::Bluetooth => {
            let bw = r * 0.45;
            let bh = r * 0.85;
            let pts = [
                PointF { X: cx - bw, Y: cy - bh * 0.4 },
                PointF { X: cx + bw, Y: cy + bh * 0.4 },
                PointF { X: cx, Y: cy + bh },
                PointF { X: cx, Y: cy - bh },
                PointF { X: cx + bw, Y: cy - bh * 0.4 },
                PointF { X: cx - bw, Y: cy + bh * 0.4 },
            ];
            unsafe { GdipDrawLines(g.0, pen.0, pts.as_ptr(), pts.len() as i32) };
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_button_icon(
    g: &GpGraphics,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    s: f32,
    icon: &ButtonIcon,
    color: Color,
    is_playing: bool,
    cache: &mut RenderCache,
) {
    let cx = x + w * 0.5;
    let cy = y + h * 0.5;
    let r = (w.min(h) * 0.24).max(4.0 * s);

    let Some(brush) = cache.get_brush(color) else {
        return;
    };

    match icon {
        ButtonIcon::PlayPause => {
            if is_playing {
                // Pause twin rounded-feel bars
                let bw = (r * 0.46).max(2.2 * s);
                let bh = r * 1.45;
                let gap = (r * 0.38).max(2.0 * s);
                unsafe {
                    GdipFillRectangle(g.0, brush, cx - gap - bw, cy - bh * 0.5, bw, bh);
                    GdipFillRectangle(g.0, brush, cx + gap, cy - bh * 0.5, bw, bh);
                }
            } else {
                // Play triangle
                let tri = [
                    PointF {
                        X: cx - r * 0.52,
                        Y: cy - r * 0.78,
                    },
                    PointF {
                        X: cx + r * 0.82,
                        Y: cy,
                    },
                    PointF {
                        X: cx - r * 0.52,
                        Y: cy + r * 0.78,
                    },
                ];
                unsafe { GdipFillPolygon(g.0, brush, tri.as_ptr(), 3, FILL_MODE_ALTERNATE) };
            }
        }
        ButtonIcon::Prev => {
            // Left bar + left-pointing triangle
            let bar_w = (r * 0.28).max(1.8 * s);
            let h_tri = r * 1.25;
            unsafe {
                GdipFillRectangle(g.0, brush, cx - r * 0.72, cy - h_tri * 0.5, bar_w, h_tri);
            }
            let tri = [
                PointF {
                    X: cx + r * 0.68,
                    Y: cy - h_tri * 0.5,
                },
                PointF {
                    X: cx - r * 0.35,
                    Y: cy,
                },
                PointF {
                    X: cx + r * 0.68,
                    Y: cy + h_tri * 0.5,
                },
            ];
            unsafe { GdipFillPolygon(g.0, brush, tri.as_ptr(), 3, FILL_MODE_ALTERNATE) };
        }
        ButtonIcon::Next => {
            // Right-pointing triangle + right bar
            let bar_w = (r * 0.28).max(1.8 * s);
            let h_tri = r * 1.25;
            let tri = [
                PointF {
                    X: cx - r * 0.68,
                    Y: cy - h_tri * 0.5,
                },
                PointF {
                    X: cx + r * 0.35,
                    Y: cy,
                },
                PointF {
                    X: cx - r * 0.68,
                    Y: cy + h_tri * 0.5,
                },
            ];
            unsafe {
                GdipFillPolygon(g.0, brush, tri.as_ptr(), 3, FILL_MODE_ALTERNATE);
                GdipFillRectangle(g.0, brush, cx + r * 0.44, cy - h_tri * 0.5, bar_w, h_tri);
            }
        }
        ButtonIcon::Text(label) => {
            if let (Some(font), Some(sf)) = (
                cache.get_font("Segoe UI", 10.0 * 1.3333 * s, FontWeight::Bold),
                cache.get_format(Align::Center, Align::Center),
            ) {
                let wide = to_wide(label);
                let rect = RectF {
                    X: x,
                    Y: y,
                    Width: w,
                    Height: h,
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ini::parse_skin_ini;
    use std::path::Path;

    #[test]
    fn test_render_media_cover_dynamic_buttons_and_audio_bands() {
        let _gdip = GdiplusGuard::new().expect("gdi+");
        let ini = r#"
[Rainmeter]
Width=264
Height=150

[MeterCover]
Meter=CoverArt
X=14
Y=12
W=54
H=54
DynamicBorder=1

[MeterWave]
Meter=AudioBands
X=14
Y=74
W=236
H=30
DynamicColor=1
ShowLabels=1

[MeterBtnPlay]
Meter=Button
Action=PlayPause
Icon=PlayPause
X=102
Y=111
W=60
H=28
DynamicColor=1
"#;
        let skin = parse_skin_ini("Media", Path::new("Media.ini"), ini);
        let mut surface = LayeredSurface::new(264, 150).expect("surface");
        let mut cache = RenderCache::default();
        let samples = HashMap::new();

        let cover = Arc::new(MediaCover {
            hash: 0x1234_5678,
            width: 4,
            height: 4,
            pbgra: vec![200u8; 4 * 4 * 4],
            accent: 0xFF_F4_3F_5E,
            secondary: 0xFF_FD_A4_AF,
            deep: 0xFF_BE_12_3C,
            icon_on_accent: 0xFF_F8_FA_FC,
        });
        let media = MediaState {
            title: "Track".to_string(),
            artist: "Artist".to_string(),
            is_playing: true,
            has_session: true,
            cover: Some(cover),
        };
        let audio = AudioBands {
            bars: [0.8, 0.6, 0.5, 0.3, 0.9, 0.7, 0.6, 0.4, 0.5, 0.4, 0.3, 0.2],
            active: true,
        };

        render_skin(
            &mut surface,
            &skin,
            &samples,
            &[],
            &media,
            &audio,
            Some(2),
            1.0,
            &mut cache,
        );
        assert!(cache.cover_bmp.is_some());
    }
}
