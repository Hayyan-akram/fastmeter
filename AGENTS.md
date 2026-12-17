# AGENTS.md — FastMeter AI Project Context & Engineering State

Read this file before modifying any code in this repository. It summarizes everything built, refactored, and enforced up through the current `main` baseline (`df90970`, version `0.1.0`).

---

## 1. Project Overview & Founder Vision

**FastMeter** is an ultra-lightweight, zero-dependency Windows desktop widget and live wallpaper engine written in pure Rust (`edition = "2024"`, `windows_subsystem = "windows"`, **zero third-party Cargo crates**).

- **Target Vision:** Customizing Windows must feel **practical, cohesive, and reliable**—not a slow, flashy gimmick.
- **Core Stack:** Rust `std` + direct Win32/GDI+/D3D11/DXGI/DirectComposition/Media Foundation/WinRT/WASAPI/WinHTTP FFI (`src/win32.rs`).
- **Build Target:** `x86_64-pc-windows-msvc` (Rust 1.85+ / tested on Rust 1.100.1).

---

## 2. Hard Invariants (Do Not Violate)

1. **Zero dependencies in `Cargo.toml`**: Never add crates to `Cargo.toml` without explicit founder/lead sign-off.
2. **Never block the Win32 message thread (`src/app.rs`)**:
   - Network HTTP runs in `updater.rs` background threads.
   - PnP/Bluetooth battery scans run in `devices::DeviceWatcher` (never synchronous in `tick_shared`).
   - WinRT GSMTC session/cover reading runs in `media::MediaWatcher`.
   - WASAPI loopback FFT runs in `audio::AudioWatcher`.
   - D3D11/DirectComposition/Video decoding runs on the `WallpaperManager` worker thread.
   - Control Center startup-status toggles cache `schtasks` / Registry results in `AppState` (`refresh_startup_cache`), refreshed only on CC/menu open or toggle—never on hover repaints.
3. **Safe `HWND` / pointer discipline in `src/app.rs`**:
   - Widget windows store `*mut AppState` in `GWLP_USERDATA` (never `*mut WidgetInstance`).
   - All `widget_wnd_proc` events resolve `widget_index_by_hwnd(hwnd)` and borrow `self` disjointly (`let Self { widgets, sampler, .. } = self;`).
   - Destructive skin reloads (`ButtonAction::Reload`, menu hide/toggle/scale) defer via `PostMessageW(self.tray_hwnd, WM_RELOAD_SKINS, 0, 0)` instead of destroying `hwnd` mid-`wnd_proc`.
4. **Never wipe Windows wallpaper**: `restore_desktop_wallpaper()` uses `RedrawWindow` on the desktop owner—never re-introduce `SPI_SETDESKWALLPAPER` with `NULL`.
5. **Updater strictness (`src/updater.rs`)**: Only `https://` URLs (`WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP`), mandatory 64-hex `sha256`, `create_new` staging inside `%LOCALAPPDATA%\FastMeter\updates\`, strict top-level JSON parsing & SemVer 2.0 comparison, and env-var-isolated update helper relaunch. Do not commit `assets/update.ini` to git.
6. **Per-Monitor V2 DPI & `Win + D` correctness**: Manifest is embedded via `build.rs` + `assets/fastmeter.manifest`; windows handle `WM_DPICHANGED`, `MonitorFromPoint`/`MonitorFromWindow`, and desktop shell ownership (`desktop_host::find_desktop_owner()`).

---

## 3. Repository & Module Map

| Path | Responsibility | Notes / Recent Fixes |
|---|---|---|
| `src/main.rs` | Entry point, single-instance mutex (`Local\FastMeterSingleInstance`), dynamic `SetProcessDpiAwarenessContext`, `RegisterApplicationRestart`, CLI modes (`--bench`, `--probe`, `--probe-desktop`, `--wallpaper`, `--no-wallpaper`, `--settings`) | Runtime-only wallpaper CLI flags; non-mutating `--probe-desktop`; 5×25ms tray-window retry on duplicate launch |
| `src/win32.rs` | Raw Win32/COM/DX/GDI+/MF/WinHTTP FFI types & RAII `LayeredSurface` / `GdiplusGuard` | `#![allow(non_snake_case, non_camel_case_types, dead_code, clippy::upper_case_acronyms)]`; packed `WAVEFORMATEX`/`WAVEFORMATEXTENSIBLE` |
| `src/app.rs` | `AppState`, `WidgetInstance`, `widget_wnd_proc`, `cc_wnd_proc`, `tray_wnd_proc`, global hotkeys, drag persistence | `HWND`-indexed lookups, deferred `WM_RELOAD_SKINS`, `SWP_FRAMECHANGED`, `WM_NULL` menu dismiss, `finish_widget_drag`, per-monitor `auto_align_widgets`, `WM_DPICHANGED` |
| `src/desktop_host.rs` | Win11 24H2+ `RaisedDesktop` (`Progman`) / classic `WorkerW` hosting, `Win + D` shell owner, fullscreen/battery pause checks | `probe_desktop_host_readonly()` for CLI; `RedrawWindow` restore; per-monitor fullscreen work-area check |
| `src/wallpaper.rs` | D3D11 + DirectComposition renderer, HLSL compiler, Media Foundation RGB32 `VideoDecoder`, wallpaper config/worker | Uses `include_str!("../assets/wallpapers/*.hlsl")`, atomic INI config saves, runtime overrides, aligned video row stride, paired COM/MF cleanup, surfaced `last_error()` |
| `src/skin.rs` & `src/ini.rs` | Rainmeter-like skin structs (`MeasureKind`, `MeterKind`, `PositionMode`), `.ini` parser & in-place key updater | Single-source `include_str!("../assets/skins/...")`, UTF-8/UTF-16 BOM decoding, atomic temp-file writes |
| `src/renderer.rs` | GDI+ card renderer: strings, bars, graphs, device battery rings, album art, `BASS\|VOICE\|OTHERS` waveform, cover-colored buttons | `RenderCache` uses single-entry FIFO eviction (`VecDeque`) on brushes/fonts so concurrent handles inside a draw call never dangle |
| `src/control_center.rs` | On-demand dashboard (`Wallpapers`, `Widgets`, `System & Keys`) | `GdipSetClipRect` + `push_hit_box` viewport clipping, scrollbar rendering, multi-line error wrapping, hotkey-conflict display |
| `src/grid.rs` | Snap-to-grid math, magnetic guide lines, Auto-Align, transient drag overlay | Monitor-specific `rcWork`/`rcMonitor` helpers; overlay recreates cleanly when dragging across monitors |
| `src/metrics.rs` | CPU, RAM, disk, uptime, primary-interface net speeds (QPC `dt`), WLAN SSID lookup | Fixed `wlan_interface_matches` (`&&`); baseline resets cleanly on active adapter switches; synchronous devices scan split to `--probe` only |
| `src/devices.rs` | PC + PnP (`BTHENUM`/`BTHLE`/`HID`) + classic Bluetooth connected battery enumeration + `DeviceWatcher` | Guards `BluetoothFindFirstDevice` against `0` and `-1`; validates `DEVPROP_TYPE` tags; `DeviceWatcher` parks/unparks & joins on `Drop` |
| `src/media.rs` | WinRT GSMTC current session + cover art decoding + HSV vibrant/dark palette extraction (`MediaWatcher`) | `park_timeout` + `unpark` nudge + thread join on `Drop` |
| `src/audio.rs` | WASAPI shared loopback capture + 1024-pt radix-2 FFT into 12 bars (`BASS`, `VOICE`, `OTHERS`) | Runs independently of GSMTC `is_playing` when `AudioBands` widget is enabled; periodic endpoint-change detection (~750 ms); thread joins on `Drop` |
| `src/updater.rs` | WinHTTP `version.json` client, pure-Rust streaming `Sha256`, SemVer 2.0, silent update helper | Strict `https://`, mandatory 64-hex SHA-256, unique `.part` staging under `%LOCALAPPDATA%\FastMeter\updates\`, env-var PowerShell relaunch helper |
| `build.rs` & `assets/fastmeter.manifest` | Embeds Per-Monitor V2 + `longPathAware` + Windows 10/11 compatibility manifest on MSVC | Rebuilt cleanly when manifest changes |
| `installer/fastmeter.iss`, `scripts/release.ps1`, `.github/workflows/` | Inno Setup 6 per-user installer, offline share packager, CI (`ci.yml`), and tag Release workflow (`release.yml`) | `ci.yml` gates PRs via `check-windows`; `release.yml` validates SemVer tags and publishes setup, exe, zip, `version.json`, `SHA256SUMS.txt` |

---

## 4. What Was Recently Completed (Review Remediation Summary)

All Critical (`C1`–`C2`), High (`H1`–`H10`), and Medium (`M1`–`M26`) issues from the initial architecture code review were fixed and pushed to `main` in commit `df90970`:
- Eliminated widget reload UAF & `&mut` aliasing UB (`app.rs`).
- Hardened updater (`https://`, mandatory SHA-256, streaming disk staging, SemVer 2.0, strict JSON parsing, silent exit-wait/relaunch helper, removed committed `assets/update.ini`).
- Fixed `restore_desktop_wallpaper()` (`SPI_SETDESKWALLPAPER(NULL)` replaced with `RedrawWindow`).
- Added Control Center viewport clipping, scrollbar, error wrapping, startup-check caching, background `DeviceWatcher`, un-gated WASAPI `AudioWatcher`, proper watcher teardown on skin reload, embedded Per-Monitor V2 manifest + `WM_DPICHANGED` + multi-monitor placement/snap/Auto-Align.
- Added [.github/workflows/ci.yml](.github/workflows/ci.yml) (`check-windows` passed on `df90970`) and [CHANGELOG.md](CHANGELOG.md).

---

## 5. Standard Commands & Verification Status

Verified on commit `df90970`:
- **Clippy gate (`0` warnings):**
  ```powershell
  cargo clippy --all-targets --locked -- -A clippy::collapsible_if -A clippy::too_many_arguments -A clippy::vec_box -A clippy::manual_range_contains -A clippy::type_complexity -A clippy::needless_range_loop -A clippy::field_reassign_with_default -A clippy::manual_unwrap_or_default -D warnings
  ```
- **Pure unit tests (`27 passed, 3 ignored`):**
  ```powershell
  cargo test --locked
  ```
- **Hardware / GPU / Explorer integration tests (`3 passed` locally):**
  ```powershell
  cargo test --locked -- --ignored
  ```
- **Release packaging (when `fastmeter.exe` may already be running):**
  ```powershell
  .\scripts\release.ps1 -Notes "Your notes"
  ```

---

## 6. Known Limitations & High-Value Next Improvements

1. **4K MP4 Video Wallpaper Memory (~675–770 MB working set):**  
   `VideoDecoder` (`src/wallpaper.rs`) currently decodes via Media Foundation into CPU `RGB32` (`UpdateSubresource`) instead of zero-copy GPU NV12 (`IMFDXGIDeviceManager` + NV12-to-RGB pixel shader) or generating display-sized background H.264 proxies. **Priority improvement for Role 2.**
2. **Authenticode Code Signing:**  
   Releases are currently unsigned (users click Windows SmartScreen *More info → Run anyway*). Keep `update.json` SHA-256 verification mandatory and do not gate self-updates on `WinVerifyTrust` unless an Authenticode signing pipeline is configured.
3. **Licensing Integration:**  
   A separate experimental licensing crate exists outside this repo; do not couple network telemetry or paid gates here unless explicitly planned by the Lead.
