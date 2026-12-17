# FastMeter

Ultra-fast, lightweight desktop widget & live wallpaper engine for Windows, written in pure Rust (`std` + Win32 / GDI+ / D3D11 / DirectComposition / WASAPI) with **zero third-party crate dependencies**.

---

## Highlights

- **Fast Cold Boot & Low Footprint**:
  - Single native `.exe` using raw Win32/GDI+/D3D11 with no third-party crates; use `--bench` on your hardware to measure startup latency and working-set RAM.
  - Per-Monitor V2 DPI-aware (`WS_EX_LAYERED` anti-aliased glassmorphic cards with per-monitor clamping and `WM_DPICHANGED` live rescaling).
- **Built-in Desktop Widgets** (`assets/skins/`):
  - **Clock**: Digital time, date, uptime, and FastMeter startup latency.
  - **System**: Live CPU graph, RAM, C:\ disk usage, network speeds (`↓` / `↑`), connection type (`Wi-Fi`, `Ethernet`, `USB Tethering`), and live SSID / adapter name.
  - **Devices**: iPhone-style circular battery rings with device icons (PC, Bluetooth headphones, phones, mice, keyboards, controllers) scanned on a background thread.
  - **Media**: Now-playing track info (`WinRT GSMTC`), rounded **album cover art**, **adaptive cover-colored transport buttons** (`Prev`, `Play/Pause`, `Next`), and a minimalist real-time **WASAPI loopback sound-wave visualizer** separated into **`BASS` · `VOICE` · `OTHERS`** (reacts to active system audio regardless of media player session state).
- **Hardware-Accelerated Live Wallpapers**:
  - Supports **Windows 11 24H2+ `RaisedDesktop`** (`Progman` child under `SHELLDLL_DefView`) as well as classic **`WorkerW`**.
  - **4 built-in 60 FPS reactive HLSL shaders**: `Aurora.hlsl`, `Nebula.hlsl`, `Starfield.hlsl`, `CyberGrid.hlsl`.
  - **GPU-decoded video & GIF loops** (`.mp4`, `.mkv`, `.webm`, `.mov`, `.gif`) via Windows Media Foundation (muted, gapless looping).
  - Automatically pauses when a fullscreen/maximized app or game is active, and throttles (`24 FPS`) or pauses on battery.
- **FastMeter Control Center (`Ctrl + Alt + O` or tray left-click)**:
  - Allocates on demand and frees memory when closed (`Esc` or `×`) — zero impact on boot speed.
  - **Wallpapers**: 2-column visual gallery, pause/power toggles, open `wallpapers\` folder.
  - **Widgets**: Toggle widgets on/off, toggle click-through, lock drag, cycle snap grid (`12px` / `20px` / `Off`), 1-click **Auto-Align**, resize (`85%` / `100%` / `115%` / `130%`), reload skins.
  - **Widget Alignment Grid**: Dragging a widget shows a subtle transient grid + magnetic edge/spacing guide lines (hold `Alt` while dragging for free micro-placement).
  - **System & Keys**: Windows boot startup toggles, shortcut cheatsheet, live boot/RAM stats, and 1-click **Check Updates / Install** (WinHTTP + SHA-256 verification).

---

## Install & Use (For Friends / End Users)

1. Download **`FastMeter-Setup-0.1.0.exe`** (or unzip the portable archive) from [Releases](https://github.com/fahadsy0d/fastmeter/releases).
2. Run the installer (per-user `%LOCALAPPDATA%\Programs\FastMeter`, no admin prompt required).
   - If Windows SmartScreen appears on unsigned early builds, click **More info → Run anyway**.
3. Widgets appear immediately on the desktop.
4. **Controls & Shortcuts**:
   - **`Ctrl + Alt + O`** or **left-click the tray icon**: Open **Control Center**
   - **`Ctrl + Alt + W`** (or **`Alt + Shift + W`**): Quick-Peek widgets above all windows
   - **`Ctrl + Alt + H`**: Hide / Show all widgets
   - **`Ctrl + Alt + P`**: Pause / Resume live wallpaper
   - Drag any unlocked widget to move it (`X`/`Y` saves automatically); right-click a widget or tray icon for quick options.

### Updating
- **Automatic check & 1-click install**: FastMeter checks GitHub Releases silently 5 seconds after boot (zero boot slowdown) and shows a tray toast + **Install Update** option in the tray menu and **Control Center (`Ctrl + Alt + O`) → System & Keys**. Clicking **Install** downloads `FastMeter-Setup-*.exe`, verifies SHA-256, closes cleanly, upgrades in place keeping custom skins/wallpapers, and relaunches.
- **Manual**: Double-clicking any newer `FastMeter-Setup-*.exe` upgrades in place automatically without overwriting custom skins or wallpapers.

---

## Architecture

| Module | Purpose |
|---|---|
| `src/main.rs` | Single-instance mutex, Per-Monitor V2 DPI setup, CLI flags, Win32 message loop |
| `src/win32.rs` | Raw zero-crate Win32, GDI+, D3D11, DXGI, DirectComposition, MF, and WinHTTP FFI bindings |
| `src/desktop_host.rs` | Desktop wallpaper Z-order attachment (`RaisedDesktop` / `WorkerW`) and fullscreen/battery checks |
| `src/wallpaper.rs` | D3D11 + DirectComposition + HLSL + Media Foundation video wallpaper renderer |
| `src/skin.rs` & `src/ini.rs` | Skin model, default `.ini` skin templates, Rainmeter-style `.ini` parser and in-place key updater |
| `src/metrics.rs` & `src/devices.rs` | Native Win32 CPU, RAM, disk, network/Wi-Fi SSID, and Bluetooth/PC device battery telemetry |
| `src/media.rs` | WinRT GSMTC session reader, album thumbnail decoding, and vibrant cover-palette extraction |
| `src/audio.rs` | Lazy WASAPI loopback capture and 1024-pt FFT separated into `BASS`, `VOICE`, `OTHERS` |
| `src/renderer.rs` | Per-pixel alpha GDI+ widget renderer (cards, graphs, dials, cover art, waveform, dynamic buttons) |
| `src/control_center.rs` | On-demand GDI+ Control Center dashboard UI |
| `src/grid.rs` | Snap-to-grid math, smart widget alignment guides, auto-arrange, and transient drag overlay |
| `src/updater.rs` | WinHTTP `version.json` checker, pure-Rust SHA-256 verifier, and silent installer runner |
| `src/app.rs` | Window manager, adaptive animation timers, system tray, global hotkeys, and startup helpers |

---

## Build from Source

Prerequisites: Windows 10/11, Rust 1.85+ (`rustup`, Edition 2024 MSVC toolchain), Visual Studio C++ Build Tools, and optionally [Inno Setup 6](https://jrsoftware.org/isinfo.php) for packaging `.exe` setups.

```powershell
cargo test
cargo test -- --ignored   # also run GPU / audio / desktop explorer integration tests locally
cargo build --release
```

Run startup benchmark or live diagnostics:
```powershell
.\target\release\fastmeter.exe --bench | Out-String
.\target\release\fastmeter.exe --probe | Out-String
.\target\release\fastmeter.exe --probe-desktop | Out-String
```

Publish a new release automatically via GitHub Actions (builds `FastMeter-Setup-<ver>.exe`, `fastmeter.exe`, portable `.zip`, and `version.json`):
```powershell
git tag v0.1.1
git push origin v0.1.1
```

Or build the local installer/zip package offline into `C:\Dev\fastmeter-share\`:
```powershell
.\scripts\release.ps1 -Version 0.1.1 -Notes "Your release notes"
```

---

## CLI Options

- `--settings`, `--ui` — Open the FastMeter Control Center window (wakes the running instance if already open)
- `--skins <dir>` — Custom skins directory
- `--wallpapers <dir>` — Custom wallpapers directory (`.hlsl`, `.mp4`, `.mkv`, `.webm`, `.mov`, `.gif`)
- `--wallpaper <file>` — Activate a wallpaper file for this launch (runtime override; does not modify `wallpaper.ini`)
- `--no-wallpaper` — Disable live wallpaper for this launch (runtime override; does not modify `wallpaper.ini`)
- `--bench` — Boot, render first widget frame, print per-phase latency & working set RAM, exit
- `--probe` — Print live network, media, and device battery readings
- `--probe-desktop` — Inspect Windows desktop host mode and wallpaper list
- `--enable-startup` / `--disable-startup` — Manage HKCU Run Windows startup entry
- `--enable-logon-task` / `--disable-logon-task` — Manage Task Scheduler `ONLOGON` startup task
- `--startup-status` — Print startup configuration status
- `--check-update` — Query `UpdateUrl` for a newer release
- `--version`, `-v` — Print FastMeter version
- `--multi` — Allow multiple instances
- `--help`, `-h` — Print usage
