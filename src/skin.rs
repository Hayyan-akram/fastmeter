//! Skin data model, color parsing, measure/meter definitions, and default skins.

use std::path::{Path, PathBuf};

/// ARGB color packed as `0xAARRGGBB` for GDI+.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Color(pub u32);

impl Color {
    pub const TRANSPARENT: Color = Color(0x0000_0000);

    #[inline]
    pub const fn from_rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Color(((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32))
    }

    #[inline]
    pub const fn argb(self) -> u32 {
        self.0
    }

    #[inline]
    pub const fn alpha(self) -> u8 {
        (self.0 >> 24) as u8
    }

    #[inline]
    pub const fn with_alpha(self, a: u8) -> Self {
        Color(((a as u32) << 24) | (self.0 & 0x00FF_FFFF))
    }

    /// Parse `"R,G,B[,A]"` or `"#RRGGBB[AA]"` color strings.
    pub fn parse(s: &str) -> Option<Self> {
        let s = s.trim();
        if let Some(hex) = s.strip_prefix('#') {
            if hex.len() == 6 {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                return Some(Self::from_rgba(r, g, b, 255));
            } else if hex.len() == 8 {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                return Some(Self::from_rgba(r, g, b, a));
            }
            return None;
        }

        let mut parts = s.split(',').map(|p| p.trim().parse::<u8>().ok());
        let r = parts.next()??;
        let g = parts.next()??;
        let b = parts.next()??;
        let a = match parts.next() {
            Some(v) => v?,
            None => 255,
        };
        Some(Self::from_rgba(r, g, b, a))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PositionMode {
    Desktop,
    Normal,
    Topmost,
}

impl PositionMode {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "topmost" | "alwaysontop" | "1" | "2" => Self::Topmost,
            "normal" | "0" => Self::Normal,
            _ => Self::Desktop,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    Near,
    Center,
    Far,
}

impl Align {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "center" | "middle" => Self::Center,
            "right" | "bottom" | "far" => Self::Far,
            _ => Self::Near,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontWeight {
    Regular,
    Bold,
    Italic,
}

impl FontWeight {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "bold" | "semibold" | "700" | "600" => Self::Bold,
            "italic" => Self::Italic,
            _ => Self::Regular,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    Horizontal,
    Vertical,
}

impl Orientation {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "vertical" | "v" => Self::Vertical,
            _ => Self::Horizontal,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RamField {
    Percent,
    UsedGB,
    TotalGB,
    FreeGB,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiskField {
    Percent,
    UsedGB,
    FreeGB,
    TotalGB,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryField {
    Percent,
    Status,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetUnit {
    Auto,
    Bits,
    Mbps,
    KB,
    MB,
}

#[derive(Clone, Debug)]
pub enum MeasureKind {
    Time { format: String },
    Cpu,
    Ram { field: RamField },
    Disk { drive: String, field: DiskField },
    NetIn { unit: NetUnit },
    NetOut { unit: NetUnit },
    NetType,
    NetName,
    MediaTitle,
    MediaArtist,
    MediaStatus,
    Battery { field: BatteryField },
    Uptime,
    BootTime,
    AppMemory,
}

#[derive(Clone, Debug)]
pub struct MeasureDef {
    pub name: String,
    pub kind: MeasureKind,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonAction {
    Prev,
    PlayPause,
    Next,
    Peek,
    Reload,
}

impl ButtonAction {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "prev" | "previous" | "back" => Self::Prev,
            "next" | "skip" => Self::Next,
            "peek" => Self::Peek,
            "reload" => Self::Reload,
            _ => Self::PlayPause,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ButtonIcon {
    Prev,
    PlayPause,
    Next,
    Text(String),
}

impl ButtonIcon {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "prev" | "previous" => Self::Prev,
            "next" | "skip" => Self::Next,
            "playpause" | "play" | "pause" => Self::PlayPause,
            other => Self::Text(other.to_string()),
        }
    }
}

#[derive(Clone, Debug)]
pub enum MeterKind {
    String {
        text: String,
        font_face: String,
        font_size: f32,
        font_weight: FontWeight,
        font_color: Color,
        h_align: Align,
        v_align: Align,
        dynamic_color: bool,
    },
    Bar {
        measure_name: String,
        bar_color: Color,
        back_color: Color,
        corner_radius: f32,
        orientation: Orientation,
    },
    Roundline {
        measure_name: String,
        start_angle: f32,
        rotation_angle: f32,
        line_width: f32,
        line_color: Color,
        back_color: Color,
    },
    Graph {
        measure_name: String,
        line_color: Color,
        fill_color: Color,
        back_color: Color,
        line_width: f32,
        history_size: usize,
        auto_scale: bool,
    },
    Rectangle {
        fill_color: Color,
        stroke_color: Color,
        stroke_width: f32,
        corner_radius: f32,
    },
    DeviceBatteries {
        cols: usize,
        max_devices: usize,
        ring_width: f32,
        track_color: Color,
        text_color: Color,
        sub_color: Color,
    },
    Button {
        action: ButtonAction,
        icon: ButtonIcon,
        fill_color: Color,
        hover_color: Color,
        icon_color: Color,
        corner_radius: f32,
        dynamic_color: bool,
    },
    CoverArt {
        corner_radius: f32,
        back_color: Color,
        border_color: Color,
        border_width: f32,
        dynamic_border: bool,
    },
    AudioBands {
        back_color: Color,
        bass_color: Color,
        voice_color: Color,
        others_color: Color,
        label_color: Color,
        dynamic_color: bool,
        show_labels: bool,
    },
}

#[derive(Clone, Debug)]
pub struct MeterDef {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub kind: MeterKind,
}

#[derive(Clone, Debug)]
pub struct SkinConfig {
    pub name: String,
    pub path: PathBuf,
    pub enabled: bool,
    pub update_ms: u32,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub scale: f32,
    pub background_color: Color,
    pub corner_radius: f32,
    pub border_color: Color,
    pub border_width: f32,
    pub position: PositionMode,
    pub draggable: bool,
    pub click_through: bool,
    pub measures: Vec<MeasureDef>,
    pub meters: Vec<MeterDef>,
}

impl Default for SkinConfig {
    fn default() -> Self {
        Self {
            name: String::from("Widget"),
            path: PathBuf::new(),
            enabled: true,
            update_ms: 1000,
            x: 40,
            y: 40,
            width: 264,
            height: 120,
            scale: 1.0,
            background_color: Color::from_rgba(16, 18, 26, 215),
            corner_radius: 14.0,
            border_color: Color::from_rgba(255, 255, 255, 28),
            border_width: 1.0,
            position: PositionMode::Desktop,
            draggable: true,
            click_through: false,
            measures: Vec::new(),
            meters: Vec::new(),
        }
    }
}

/// Write sleek default Rainmeter-like skins when missing.
pub fn ensure_default_skins(skins_dir: &Path) -> std::io::Result<()> {
    let clock_dir = skins_dir.join("Clock");
    let sys_dir = skins_dir.join("System");
    let dev_dir = skins_dir.join("Devices");
    let media_dir = skins_dir.join("Media");

    if !skins_dir.exists() {
        std::fs::create_dir_all(&clock_dir)?;
        std::fs::create_dir_all(&sys_dir)?;
        std::fs::create_dir_all(&dev_dir)?;
        std::fs::create_dir_all(&media_dir)?;

        std::fs::write(clock_dir.join("Clock.ini"), DEFAULT_CLOCK_SKIN)?;
        std::fs::write(sys_dir.join("System.ini"), DEFAULT_SYSTEM_SKIN)?;
        std::fs::write(dev_dir.join("Devices.ini"), DEFAULT_DEVICES_SKIN)?;
        std::fs::write(media_dir.join("Media.ini"), DEFAULT_MEDIA_SKIN)?;
    } else {
        if !dev_dir.exists() {
            std::fs::create_dir_all(&dev_dir)?;
            std::fs::write(dev_dir.join("Devices.ini"), DEFAULT_DEVICES_SKIN)?;
        }
        let media_ini = media_dir.join("Media.ini");
        if !media_dir.exists() {
            std::fs::create_dir_all(&media_dir)?;
            std::fs::write(&media_ini, DEFAULT_MEDIA_SKIN)?;
        } else if let Ok(existing) = std::fs::read_to_string(&media_ini) {
            // Upgrade the original pre-cover-art Media.ini template while preserving user X/Y/Scale/Enabled.
            if !existing.contains("Meter=CoverArt") && existing.contains("[MeterMediaHeader]") {
                let mut preserved: Vec<(&str, String)> = Vec::new();
                for line in existing.lines() {
                    let t = line.trim();
                    if let Some((k, v)) = t.split_once('=') {
                        let kl = k.trim();
                        for want in ["X", "Y", "Scale", "Enabled", "ClickThrough", "Position"] {
                            if kl.eq_ignore_ascii_case(want) {
                                if let Some(slot) = preserved.iter_mut().find(|(pk, _)| *pk == want) {
                                    slot.1 = v.trim().to_string();
                                } else {
                                    preserved.push((want, v.trim().to_string()));
                                }
                            }
                        }
                    }
                }
                std::fs::write(&media_ini, DEFAULT_MEDIA_SKIN)?;
                if !preserved.is_empty() {
                    let _ = crate::ini::update_widget_keys_in_ini(&media_ini, &preserved);
                }
            }
        }
    }
    Ok(())
}

const DEFAULT_CLOCK_SKIN: &str = include_str!("../assets/skins/Clock/Clock.ini");
const DEFAULT_SYSTEM_SKIN: &str = include_str!("../assets/skins/System/System.ini");
const DEFAULT_DEVICES_SKIN: &str = include_str!("../assets/skins/Devices/Devices.ini");
const DEFAULT_MEDIA_SKIN: &str = include_str!("../assets/skins/Media/Media.ini");
