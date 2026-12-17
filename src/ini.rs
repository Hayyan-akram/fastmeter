//! Fast, zero-dependency Rainmeter-compatible `.ini` skin parser and updater.

use crate::skin::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Read an `.ini` file cleanly with UTF-8 BOM, UTF-16 LE BOM, and UTF-16 BE BOM support.
pub fn read_text_with_bom(path: &Path) -> std::io::Result<String> {
    let raw = std::fs::read(path)?;
    Ok(decode_text_bytes_with_bom(&raw))
}

pub fn decode_text_bytes_with_bom(raw: &[u8]) -> String {
    if let Some(rest) = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        String::from_utf8_lossy(rest).into_owned()
    } else if let Some(rest) = raw.strip_prefix(&[0xFF, 0xFE]) {
        let u16s: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        String::from_utf16_lossy(&u16s)
    } else if let Some(rest) = raw.strip_prefix(&[0xFE, 0xFF]) {
        let u16s: Vec<u16> = rest
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        String::from_utf16_lossy(&u16s)
    } else {
        String::from_utf8_lossy(raw).into_owned()
    }
}

pub fn write_text_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("temp.ini");
    let tmp = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
    std::fs::write(&tmp, content.as_bytes())?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Parse all `.ini` skins found in `skins_dir` (one folder deep or direct `.ini` files).
pub fn load_skins_from_dir(skins_dir: &Path) -> Vec<SkinConfig> {
    let mut paths = Vec::new();
    collect_ini_files(skins_dir, 0, &mut paths);
    paths.sort();

    let mut skins = Vec::with_capacity(paths.len());
    for path in paths {
        if let Ok(content) = read_text_with_bom(&path) {
            let name = skin_display_name(skins_dir, &path);
            let skin = parse_skin_ini(&name, &path, &content);
            skins.push(skin);
        }
    }
    skins
}

fn collect_ini_files(dir: &Path, depth: u8, out: &mut Vec<PathBuf>) {
    if depth > 2 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect_ini_files(&path, depth + 1, out);
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("ini"))
        {
            out.push(path);
        }
    }
}

fn skin_display_name(base: &Path, file: &Path) -> String {
    if let Ok(rel) = file.strip_prefix(base) {
        if let Some(parent) = rel.parent().filter(|p| !p.as_os_str().is_empty()) {
            let stem = file.file_stem().and_then(|s| s.to_str()).unwrap_or("Skin");
            let p_str = parent.to_string_lossy();
            if p_str.eq_ignore_ascii_case(stem) {
                return stem.to_string();
            }
            return format!("{}/{}", p_str.replace('\\', "/"), stem);
        }
    }
    file.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Skin")
        .to_string()
}

struct Section {
    name: String,
    kv: HashMap<String, String>,
}

pub fn parse_skin_ini(name: &str, path: &Path, input: &str) -> SkinConfig {
    let clean = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut sections: Vec<Section> = Vec::new();

    for raw_line in clean.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') && line.len() >= 2 {
            let sec_name = line[1..line.len() - 1].trim().to_string();
            sections.push(Section {
                name: sec_name,
                kv: HashMap::new(),
            });
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if let Some(sec) = sections.last_mut() {
                sec.kv
                    .insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
            }
        }
    }

    let mut cfg = SkinConfig {
        name: name.to_string(),
        path: path.to_path_buf(),
        ..SkinConfig::default()
    };

    for sec in &sections {
        let lower = sec.name.to_ascii_lowercase();
        if lower == "rainmeter" || lower == "widget" {
            apply_widget_section(&mut cfg, &sec.kv);
        } else if sec.kv.contains_key("measure") {
            if let Some(m) = parse_measure(&sec.name, &sec.kv) {
                cfg.measures.push(m);
            }
        } else if sec.kv.contains_key("meter") {
            if let Some(m) = parse_meter(&sec.kv) {
                cfg.meters.push(m);
            }
        }
    }

    cfg
}

fn get_str<'a>(kv: &'a HashMap<String, String>, key: &str) -> Option<&'a str> {
    kv.get(key).map(|s| s.as_str())
}

fn get_f32(kv: &HashMap<String, String>, key: &str) -> Option<f32> {
    kv.get(key)?.trim().parse::<f32>().ok()
}

fn get_i32(kv: &HashMap<String, String>, key: &str) -> Option<i32> {
    kv.get(key)?.trim().parse::<i32>().ok()
}

fn get_bool(kv: &HashMap<String, String>, key: &str) -> Option<bool> {
    let v = kv.get(key)?.trim().to_ascii_lowercase();
    match v.as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn apply_widget_section(cfg: &mut SkinConfig, kv: &HashMap<String, String>) {
    if let Some(v) = kv.get("update").and_then(|s| s.parse::<u32>().ok()) {
        cfg.update_ms = v.max(100);
    }
    if let Some(v) = get_i32(kv, "x") {
        cfg.x = v;
    }
    if let Some(v) = get_i32(kv, "y") {
        cfg.y = v;
    }
    if let Some(v) = get_i32(kv, "width").or_else(|| get_i32(kv, "w")) {
        cfg.width = v.max(24);
    }
    if let Some(v) = get_i32(kv, "height").or_else(|| get_i32(kv, "h")) {
        cfg.height = v.max(24);
    }
    if let Some(v) = get_f32(kv, "scale") {
        cfg.scale = v.clamp(0.5, 2.5);
    }
    if let Some(c) = get_str(kv, "backgroundcolor").and_then(Color::parse) {
        cfg.background_color = c;
    }
    if let Some(v) = get_f32(kv, "cornerradius") {
        cfg.corner_radius = v.max(0.0);
    }
    if let Some(c) = get_str(kv, "bordercolor").and_then(Color::parse) {
        cfg.border_color = c;
    }
    if let Some(v) = get_f32(kv, "borderwidth") {
        cfg.border_width = v.max(0.0);
    }
    if let Some(p) = get_str(kv, "position") {
        cfg.position = PositionMode::parse(p);
    }
    if let Some(b) = get_bool(kv, "draggable") {
        cfg.draggable = b;
    }
    if let Some(b) = get_bool(kv, "clickthrough") {
        cfg.click_through = b;
    }
    if let Some(b) = get_bool(kv, "enabled") {
        cfg.enabled = b;
    }
}

fn parse_measure(name: &str, kv: &HashMap<String, String>) -> Option<MeasureDef> {
    let kind_str = get_str(kv, "measure")?.trim().to_ascii_lowercase();
    let kind = match kind_str.as_str() {
        "time" => MeasureKind::Time {
            format: get_str(kv, "format").unwrap_or("%H:%M:%S").to_string(),
        },
        "cpu" => MeasureKind::Cpu,
        "ram" | "memory" => {
            let field = match get_str(kv, "type")
                .unwrap_or("Percent")
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "usedgb" | "used" => RamField::UsedGB,
                "totalgb" | "total" => RamField::TotalGB,
                "freegb" | "free" => RamField::FreeGB,
                _ => RamField::Percent,
            };
            MeasureKind::Ram { field }
        }
        "disk" | "freespace" => {
            let drive = get_str(kv, "drive").unwrap_or("C:\\").to_string();
            let field = match get_str(kv, "type")
                .unwrap_or("Percent")
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "usedgb" | "used" => DiskField::UsedGB,
                "freegb" | "free" => DiskField::FreeGB,
                "totalgb" | "total" => DiskField::TotalGB,
                _ => DiskField::Percent,
            };
            MeasureKind::Disk { drive, field }
        }
        "netin" => MeasureKind::NetIn {
            unit: parse_net_unit(get_str(kv, "unit")),
        },
        "netout" => MeasureKind::NetOut {
            unit: parse_net_unit(get_str(kv, "unit")),
        },
        "nettype" => MeasureKind::NetType,
        "netname" => MeasureKind::NetName,
        "mediatitle" => MeasureKind::MediaTitle,
        "mediaartist" => MeasureKind::MediaArtist,
        "mediastatus" => MeasureKind::MediaStatus,
        "battery" => {
            let field = match get_str(kv, "type")
                .unwrap_or("Percent")
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "status" => BatteryField::Status,
                _ => BatteryField::Percent,
            };
            MeasureKind::Battery { field }
        }
        "uptime" => MeasureKind::Uptime,
        "boottime" => MeasureKind::BootTime,
        "appmemory" => MeasureKind::AppMemory,
        _ => return None,
    };

    Some(MeasureDef {
        name: name.to_string(),
        kind,
        min_value: kv.get("minvalue").and_then(|s| s.parse::<f64>().ok()),
        max_value: kv.get("maxvalue").and_then(|s| s.parse::<f64>().ok()),
    })
}

fn parse_net_unit(s: Option<&str>) -> NetUnit {
    match s.unwrap_or("Auto").trim().to_ascii_lowercase().as_str() {
        "bits" | "autobits" | "bps" | "kbps" => NetUnit::Bits,
        "mbps" => NetUnit::Mbps,
        "kb" | "kbs" => NetUnit::KB,
        "mb" | "mbs" => NetUnit::MB,
        _ => NetUnit::Auto,
    }
}

fn parse_meter(kv: &HashMap<String, String>) -> Option<MeterDef> {
    let kind_str = get_str(kv, "meter")?.trim().to_ascii_lowercase();
    let x = get_f32(kv, "x").unwrap_or(0.0);
    let y = get_f32(kv, "y").unwrap_or(0.0);
    let w = get_f32(kv, "w").or_else(|| get_f32(kv, "width")).unwrap_or(100.0);
    let h = get_f32(kv, "h").or_else(|| get_f32(kv, "height")).unwrap_or(24.0);

    let kind = match kind_str.as_str() {
        "string" => MeterKind::String {
            text: get_str(kv, "text").unwrap_or("").to_string(),
            font_face: get_str(kv, "fontface").unwrap_or("Segoe UI").to_string(),
            font_size: get_f32(kv, "fontsize").unwrap_or(12.0).max(4.0),
            font_weight: get_str(kv, "fontweight")
                .or_else(|| get_str(kv, "fontstyle"))
                .map(FontWeight::parse)
                .unwrap_or(FontWeight::Regular),
            font_color: get_str(kv, "fontcolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(240, 244, 255, 255)),
            h_align: get_str(kv, "stringalign")
                .map(Align::parse)
                .unwrap_or(Align::Near),
            v_align: get_str(kv, "verticalalign")
                .map(Align::parse)
                .unwrap_or(Align::Near),
            dynamic_color: get_bool(kv, "dynamiccolor").unwrap_or(false),
        },
        "bar" => MeterKind::Bar {
            measure_name: get_str(kv, "measurename").unwrap_or("").to_string(),
            bar_color: get_str(kv, "barcolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(56, 189, 248, 255)),
            back_color: get_str(kv, "backcolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(255, 255, 255, 24)),
            corner_radius: get_f32(kv, "cornerradius").unwrap_or(3.0).max(0.0),
            orientation: get_str(kv, "orientation")
                .map(Orientation::parse)
                .unwrap_or(Orientation::Horizontal),
        },
        "roundline" => MeterKind::Roundline {
            measure_name: get_str(kv, "measurename").unwrap_or("").to_string(),
            start_angle: get_f32(kv, "startangle").unwrap_or(135.0),
            rotation_angle: get_f32(kv, "rotationangle").unwrap_or(270.0),
            line_width: get_f32(kv, "linewidth").unwrap_or(6.0).max(1.0),
            line_color: get_str(kv, "linecolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(56, 189, 248, 255)),
            back_color: get_str(kv, "backcolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(255, 255, 255, 24)),
        },
        "graph" | "histogram" => MeterKind::Graph {
            measure_name: get_str(kv, "measurename").unwrap_or("").to_string(),
            line_color: get_str(kv, "linecolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(56, 189, 248, 255)),
            fill_color: get_str(kv, "fillcolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(56, 189, 248, 45)),
            back_color: get_str(kv, "backcolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(255, 255, 255, 10)),
            line_width: get_f32(kv, "linewidth").unwrap_or(1.6).max(0.5),
            history_size: get_i32(kv, "historysize").unwrap_or(60).clamp(4, 300) as usize,
            auto_scale: get_bool(kv, "autoscale").unwrap_or(false),
        },
        "rectangle" | "shape" => MeterKind::Rectangle {
            fill_color: get_str(kv, "fillcolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(255, 255, 255, 20)),
            stroke_color: get_str(kv, "strokecolor")
                .and_then(Color::parse)
                .unwrap_or(Color::TRANSPARENT),
            stroke_width: get_f32(kv, "strokewidth").unwrap_or(0.0).max(0.0),
            corner_radius: get_f32(kv, "cornerradius").unwrap_or(0.0).max(0.0),
        },
        "devicebatteries" | "devices" => MeterKind::DeviceBatteries {
            cols: get_i32(kv, "cols").unwrap_or(4).clamp(1, 8) as usize,
            max_devices: get_i32(kv, "maxdevices").unwrap_or(4).clamp(1, 16) as usize,
            ring_width: get_f32(kv, "linewidth").unwrap_or(5.0).max(1.5),
            track_color: get_str(kv, "backcolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(255, 255, 255, 26)),
            text_color: get_str(kv, "fontcolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(241, 245, 249, 255)),
            sub_color: get_str(kv, "subcolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(148, 163, 184, 220)),
        },
        "button" => MeterKind::Button {
            action: get_str(kv, "action")
                .map(ButtonAction::parse)
                .unwrap_or(ButtonAction::PlayPause),
            icon: get_str(kv, "icon")
                .or_else(|| get_str(kv, "text"))
                .map(ButtonIcon::parse)
                .unwrap_or(ButtonIcon::PlayPause),
            fill_color: get_str(kv, "fillcolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(255, 255, 255, 22)),
            hover_color: get_str(kv, "hovercolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(255, 255, 255, 48)),
            icon_color: get_str(kv, "iconcolor")
                .or_else(|| get_str(kv, "fontcolor"))
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(241, 245, 249, 255)),
            corner_radius: get_f32(kv, "cornerradius").unwrap_or(8.0).max(0.0),
            dynamic_color: get_bool(kv, "dynamiccolor")
                .or_else(|| get_bool(kv, "covertint"))
                .unwrap_or(false),
        },
        "coverart" | "albumart" => MeterKind::CoverArt {
            corner_radius: get_f32(kv, "cornerradius").unwrap_or(10.0).max(0.0),
            back_color: get_str(kv, "backcolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(255, 255, 255, 14)),
            border_color: get_str(kv, "bordercolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(255, 255, 255, 34)),
            border_width: get_f32(kv, "borderwidth").unwrap_or(1.0).max(0.0),
            dynamic_border: get_bool(kv, "dynamicborder").unwrap_or(true),
        },
        "audiobands" | "spectrum" | "soundwave" => MeterKind::AudioBands {
            back_color: get_str(kv, "backcolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(255, 255, 255, 8)),
            bass_color: get_str(kv, "basscolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(56, 189, 248, 220)),
            voice_color: get_str(kv, "voicecolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(125, 211, 252, 240)),
            others_color: get_str(kv, "otherscolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(224, 242, 254, 225)),
            label_color: get_str(kv, "labelcolor")
                .and_then(Color::parse)
                .unwrap_or(Color::from_rgba(148, 163, 184, 175)),
            dynamic_color: get_bool(kv, "dynamiccolor").unwrap_or(true),
            show_labels: get_bool(kv, "showlabels").unwrap_or(true),
        },
        _ => return None,
    };

    Some(MeterDef {
        x,
        y,
        w,
        h,
        kind,
    })
}

/// Update key/value pairs inside the `[Rainmeter]` / `[Widget]` section in-place,
/// preserving comments, ordering, and other sections.
pub fn update_widget_keys_in_ini(path: &Path, updates: &[(&str, String)]) -> std::io::Result<()> {
    let content = read_text_with_bom(path)?;
    let lines: Vec<String> = content.lines().map(|l| l.to_string()).collect();

    let mut in_widget_sec = false;
    let mut found_sec = false;
    let mut updated = vec![false; updates.len()];
    let mut new_lines: Vec<String> = Vec::with_capacity(lines.len() + updates.len());
    let mut insert_at = lines.len();

    for line in lines {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_widget_sec {
                insert_at = new_lines.len();
                in_widget_sec = false;
            }
            let sec_name = trimmed[1..trimmed.len() - 1].trim();
            if sec_name.eq_ignore_ascii_case("rainmeter")
                || sec_name.eq_ignore_ascii_case("widget")
            {
                in_widget_sec = true;
                found_sec = true;
            }
            new_lines.push(line);
            continue;
        }
        if in_widget_sec {
            if let Some((k, _)) = trimmed.split_once('=') {
                let k_trim = k.trim();
                let mut matched_idx = None;
                for (idx, (uk, _)) in updates.iter().enumerate() {
                    if k_trim.eq_ignore_ascii_case(uk) {
                        matched_idx = Some(idx);
                        break;
                    }
                }
                if let Some(idx) = matched_idx {
                    if !updated[idx] {
                        updated[idx] = true;
                        new_lines.push(format!("{}={}", updates[idx].0, updates[idx].1));
                    }
                    // Drop any duplicate occurrences of updated keys cleanly.
                    continue;
                }
            }
        }
        new_lines.push(line);
    }

    if in_widget_sec {
        insert_at = new_lines.len();
    }

    if found_sec {
        while insert_at > 0 && new_lines[insert_at - 1].trim().is_empty() {
            insert_at -= 1;
        }
        for (idx, (uk, uv)) in updates.iter().enumerate() {
            if !updated[idx] {
                new_lines.insert(insert_at, format!("{uk}={uv}"));
                insert_at += 1;
            }
        }
    } else if !updates.is_empty() {
        new_lines.push("[Rainmeter]".to_string());
        for (uk, uv) in updates {
            new_lines.push(format!("{uk}={uv}"));
        }
    }

    let mut out = new_lines.join("\r\n");
    if content.ends_with('\n') || !out.is_empty() {
        out.push_str("\r\n");
    }
    write_text_atomic(path, &out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skin::Color;

    #[test]
    fn parse_skin_basic() {
        let ini = r#"
; Comment line
[Rainmeter]
Update=500
X=-300
Y=24
Width=260
Height=140
BackgroundColor=#10121AD0
Position=Topmost

[MeasureCpu]
Measure=CPU

[MeterCpu]
Meter=String
X=10
Y=12
W=200
H=24
Text=CPU %MeasureCpu%%
FontSize=14
FontWeight=Bold
StringAlign=Right
"#;
        let cfg = parse_skin_ini("TestSkin", Path::new("TestSkin.ini"), ini);
        assert_eq!(cfg.update_ms, 500);
        assert_eq!(cfg.x, -300);
        assert_eq!(cfg.y, 24);
        assert_eq!(cfg.width, 260);
        assert_eq!(cfg.height, 140);
        assert_eq!(cfg.scale, 1.0);
        assert_eq!(cfg.background_color, Color::from_rgba(0x10, 0x12, 0x1A, 0xD0));
        assert_eq!(cfg.position, PositionMode::Topmost);
        assert_eq!(cfg.measures.len(), 1);
        assert_eq!(cfg.meters.len(), 1);
    }

    #[test]
    fn parse_media_and_button_skin() {
        let ini = r#"
[Rainmeter]
Scale=1.15
Width=264
Height=114

[MeasureTitle]
Measure=MediaTitle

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

[MeterBtn]
Meter=Button
Action=Next
Icon=Next
X=10
Y=20
W=46
H=28
DynamicColor=1
"#;
        let cfg = parse_skin_ini("Media", Path::new("Media.ini"), ini);
        assert!((cfg.scale - 1.15).abs() < 0.001);
        assert_eq!(cfg.measures.len(), 1);
        assert_eq!(cfg.meters.len(), 3);
        assert!(matches!(cfg.meters[0].kind, MeterKind::CoverArt { dynamic_border: true, .. }));
        assert!(matches!(cfg.meters[1].kind, MeterKind::AudioBands { dynamic_color: true, .. }));
        assert!(matches!(
            cfg.meters[2].kind,
            MeterKind::Button {
                action: ButtonAction::Next,
                icon: ButtonIcon::Next,
                dynamic_color: true,
                ..
            }
        ));
    }

    #[test]
    fn update_widget_keys_preserves_other_sections() {
        let dir = std::env::temp_dir().join("fastmeter_test_ini");
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("test.ini");
        let original = "; header\r\n[Rainmeter]\r\nX=10\r\nY=20\r\nX=999\r\n\r\n[MeasureCpu]\r\nMeasure=CPU\r\n";
        std::fs::write(&file, original).unwrap();

        update_widget_keys_in_ini(&file, &[("X", "150".into()), ("Enabled", "0".into())]).unwrap();
        let updated = std::fs::read_to_string(&file).unwrap();
        assert!(updated.contains("; header"));
        assert_eq!(updated.matches("X=").count(), 1);
        assert!(updated.contains("X=150"));
        assert!(updated.contains("Y=20"));
        assert!(updated.contains("Enabled=0"));
        assert!(updated.contains("[MeasureCpu]\r\nMeasure=CPU"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bom_utf8_and_utf16_ini_parsing() {
        let dir = std::env::temp_dir().join("fastmeter_test_bom_ini");
        let _ = std::fs::create_dir_all(&dir);

        let body = "[Rainmeter]\r\nWidth=220\r\nHeight=110\r\nEnabled=1\r\n";
        let utf8_bom = [b"\xEF\xBB\xBF", body.as_bytes()].concat();
        assert!(decode_text_bytes_with_bom(&utf8_bom).starts_with("[Rainmeter]"));

        let mut utf16le = vec![0xFFu8, 0xFEu8];
        for u in body.encode_utf16() {
            utf16le.extend_from_slice(&u.to_le_bytes());
        }
        let p = dir.join("utf16.ini");
        std::fs::write(&p, &utf16le).unwrap();
        let decoded = read_text_with_bom(&p).unwrap();
        let cfg = parse_skin_ini("Utf16", &p, &decoded);
        assert_eq!(cfg.width, 220);
        assert_eq!(cfg.height, 110);

        let _ = std::fs::remove_dir_all(&dir);
    }
}

