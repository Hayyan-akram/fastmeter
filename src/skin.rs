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

const DEFAULT_CLOCK_SKIN: &str = r#"[Rainmeter]
Update=1000
X=-284
Y=16
Width=264
Height=98
Scale=1.0
BackgroundColor=15,18,27,214
CornerRadius=14
BorderColor=255,255,255,30
BorderWidth=1
Position=Desktop
Draggable=1
ClickThrough=0
Enabled=1

[MeasureTime]
Measure=Time
Format=%I:%M

[MeasureSec]
Measure=Time
Format=:%S %p

[MeasureDate]
Measure=Time
Format=%A, %b %d

[MeasureUptime]
Measure=Uptime

[MeasureBoot]
Measure=BootTime

[MeterTime]
Meter=String
X=16
Y=8
W=148
H=44
Text=%MeasureTime%
FontFace=Segoe UI
FontSize=32
FontWeight=Bold
FontColor=244,247,255,255
StringAlign=Left

[MeterSec]
Meter=String
X=160
Y=22
W=88
H=24
Text=%MeasureSec%
FontFace=Segoe UI
FontSize=13
FontWeight=Bold
FontColor=125,211,252,235
StringAlign=Left

[MeterDate]
Meter=String
X=18
Y=51
W=228
H=19
Text=%MeasureDate%
FontFace=Segoe UI
FontSize=11.5
FontColor=186,196,218,225
StringAlign=Left

[MeterDivider]
Meter=Rectangle
X=16
Y=72
W=232
H=1
FillColor=255,255,255,22

[MeterMeta]
Meter=String
X=16
Y=76
W=130
H=16
Text=UP  %MeasureUptime%
FontFace=Segoe UI
FontSize=9
FontColor=148,163,184,210
StringAlign=Left

[MeterBoot]
Meter=String
X=146
Y=76
W=102
H=16
Text=BOOT  %MeasureBoot%
FontFace=Segoe UI
FontSize=9
FontColor=52,211,153,230
StringAlign=Right
"#;

const DEFAULT_SYSTEM_SKIN: &str = r#"[Rainmeter]
Update=1000
X=-284
Y=124
Width=264
Height=226
Scale=1.0
BackgroundColor=15,18,27,214
CornerRadius=14
BorderColor=255,255,255,30
BorderWidth=1
Position=Desktop
Draggable=1
ClickThrough=0
Enabled=1

[MeasureCpu]
Measure=CPU

[MeasureRamPct]
Measure=RAM
Type=Percent

[MeasureRamUsed]
Measure=RAM
Type=UsedGB

[MeasureRamTotal]
Measure=RAM
Type=TotalGB

[MeasureDiskPct]
Measure=Disk
Drive=C:\
Type=Percent

[MeasureDiskFree]
Measure=Disk
Drive=C:\
Type=FreeGB

[MeasureNetIn]
Measure=NetIn
Unit=Auto

[MeasureNetOut]
Measure=NetOut
Unit=Auto

[MeasureNetType]
Measure=NetType

[MeasureNetName]
Measure=NetName

[MeasureAppMem]
Measure=AppMemory

[MeterTitle]
Meter=String
X=16
Y=10
W=130
H=18
Text=SYSTEM
FontFace=Segoe UI
FontSize=10
FontWeight=Bold
FontColor=148,163,184,225
StringAlign=Left

[MeterAppMem]
Meter=String
X=148
Y=10
W=100
H=18
Text=FM %MeasureAppMem%
FontFace=Segoe UI
FontSize=9
FontColor=148,163,184,185
StringAlign=Right

[MeterCpuRing]
Meter=Roundline
MeasureName=MeasureCpu
X=16
Y=34
W=54
H=54
StartAngle=135
RotationAngle=270
LineWidth=5.5
LineColor=56,189,248,255
BackColor=255,255,255,24

[MeterCpuVal]
Meter=String
X=16
Y=47
W=54
H=20
Text=%MeasureCpu%%
FontFace=Segoe UI
FontSize=11
FontWeight=Bold
FontColor=241,245,249,255
StringAlign=Center

[MeterCpuSub]
Meter=String
X=16
Y=70
W=54
H=14
Text=CPU
FontFace=Segoe UI
FontSize=8.5
FontColor=148,163,184,210
StringAlign=Center

[MeterCpuGraph]
Meter=Graph
MeasureName=MeasureCpu
X=80
Y=36
W=168
H=50
LineColor=56,189,248,245
FillColor=56,189,248,42
BackColor=255,255,255,10
LineWidth=1.6
HistorySize=50
AutoScale=0

[MeterRamLabel]
Meter=String
X=16
Y=95
W=76
H=16
Text=MEMORY
FontFace=Segoe UI
FontSize=9.5
FontWeight=Bold
FontColor=186,196,218,225
StringAlign=Left

[MeterRamVal]
Meter=String
X=92
Y=95
W=156
H=16
Text=%MeasureRamUsed% / %MeasureRamTotal% GB (%MeasureRamPct%%)
FontFace=Segoe UI
FontSize=9.5
FontColor=226,232,240,235
StringAlign=Right

[MeterRamBar]
Meter=Bar
MeasureName=MeasureRamPct
X=16
Y=114
W=232
H=6
BarColor=167,139,250,255
BackColor=255,255,255,22
CornerRadius=3

[MeterDiskLabel]
Meter=String
X=16
Y=130
W=76
H=16
Text=DISK C:
FontFace=Segoe UI
FontSize=9.5
FontWeight=Bold
FontColor=186,196,218,225
StringAlign=Left

[MeterDiskVal]
Meter=String
X=92
Y=130
W=156
H=16
Text=%MeasureDiskFree% GB free (%MeasureDiskPct%%)
FontFace=Segoe UI
FontSize=9.5
FontColor=226,232,240,235
StringAlign=Right

[MeterDiskBar]
Meter=Bar
MeasureName=MeasureDiskPct
X=16
Y=149
W=232
H=6
BarColor=52,211,153,255
BackColor=255,255,255,22
CornerRadius=3

[MeterNetDivider]
Meter=Rectangle
X=16
Y=166
W=232
H=1
FillColor=255,255,255,20

[MeterNetConn]
Meter=String
X=16
Y=173
W=232
H=18
Text=%MeasureNetType%  •  %MeasureNetName%
FontFace=Segoe UI
FontSize=9.5
FontWeight=Bold
FontColor=186,196,218,235
StringAlign=Left

[MeterNetDownLabel]
Meter=String
X=16
Y=195
W=114
H=20
Text=↓  %MeasureNetIn%
FontFace=Segoe UI
FontSize=10.5
FontWeight=Bold
FontColor=56,189,248,245
StringAlign=Left

[MeterNetUpLabel]
Meter=String
X=134
Y=195
W=114
H=20
Text=↑  %MeasureNetOut%
FontFace=Segoe UI
FontSize=10.5
FontWeight=Bold
FontColor=251,146,60,245
StringAlign=Right
"#;

const DEFAULT_DEVICES_SKIN: &str = r#"[Rainmeter]
Update=3000
X=-284
Y=360
Width=264
Height=116
Scale=1.0
BackgroundColor=15,18,27,214
CornerRadius=14
BorderColor=255,255,255,30
BorderWidth=1
Position=Desktop
Draggable=1
ClickThrough=0
Enabled=1

[MeterDevicesTitle]
Meter=String
X=16
Y=10
W=232
H=18
Text=DEVICES & BATTERY
FontFace=Segoe UI
FontSize=10
FontWeight=Bold
FontColor=148,163,184,225
StringAlign=Left

[MeterDevicesGrid]
Meter=DeviceBatteries
X=12
Y=31
W=240
H=78
Cols=4
MaxDevices=4
LineWidth=4.5
BackColor=255,255,255,26
FontColor=241,245,249,255
SubColor=148,163,184,220
"#;

const DEFAULT_MEDIA_SKIN: &str = r#"[Rainmeter]
Update=800
X=-284
Y=486
Width=264
Height=150
Scale=1.0
BackgroundColor=15,18,27,214
CornerRadius=14
BorderColor=255,255,255,30
BorderWidth=1
Position=Desktop
Draggable=1
ClickThrough=0
Enabled=1

[MeasureMediaTitle]
Measure=MediaTitle

[MeasureMediaArtist]
Measure=MediaArtist

[MeasureMediaStatus]
Measure=MediaStatus

[MeterCover]
Meter=CoverArt
X=14
Y=12
W=54
H=54
CornerRadius=10
BackColor=255,255,255,14
BorderColor=255,255,255,34
BorderWidth=1
DynamicBorder=1

[MeterMediaHeader]
Meter=String
X=78
Y=12
W=94
H=16
Text=NOW PLAYING
FontFace=Segoe UI
FontSize=8.5
FontWeight=Bold
FontColor=148,163,184,215
StringAlign=Left

[MeterMediaState]
Meter=String
X=174
Y=12
W=76
H=16
Text=%MeasureMediaStatus%
FontFace=Segoe UI
FontSize=8.5
FontWeight=Bold
FontColor=56,189,248,235
DynamicColor=1
StringAlign=Right

[MeterTrackTitle]
Meter=String
X=78
Y=29
W=172
H=20
Text=%MeasureMediaTitle%
FontFace=Segoe UI
FontSize=10.5
FontWeight=Bold
FontColor=244,247,255,255
StringAlign=Left

[MeterTrackArtist]
Meter=String
X=78
Y=48
W=172
H=16
Text=%MeasureMediaArtist%
FontFace=Segoe UI
FontSize=9
FontColor=168,180,204,215
StringAlign=Left

[MeterAudioWave]
Meter=AudioBands
X=14
Y=74
W=236
H=30
BackColor=255,255,255,8
BassColor=56,189,248,220
VoiceColor=125,211,252,240
OthersColor=224,242,254,225
LabelColor=148,163,184,175
DynamicColor=1
ShowLabels=1

[MeterBtnPrev]
Meter=Button
Action=Prev
Icon=Prev
X=44
Y=111
W=46
H=28
FillColor=255,255,255,18
HoverColor=255,255,255,44
IconColor=226,232,240,245
CornerRadius=9
DynamicColor=1

[MeterBtnPlay]
Meter=Button
Action=PlayPause
Icon=PlayPause
X=102
Y=111
W=60
H=28
FillColor=56,189,248,225
HoverColor=56,189,248,255
IconColor=15,18,27,255
CornerRadius=9
DynamicColor=1

[MeterBtnNext]
Meter=Button
Action=Next
Icon=Next
X=174
Y=111
W=46
H=28
FillColor=255,255,255,18
HoverColor=255,255,255,44
IconColor=226,232,240,245
CornerRadius=9
DynamicColor=1
"#;
