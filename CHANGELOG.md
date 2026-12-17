# Changelog

All notable changes to **FastMeter** are documented in this file.

## [Unreleased] — Review Remediation & Hardening (since `b108aeb`)

This update addresses the code review findings across memory safety, self-update security, UI responsiveness, multi-monitor DPI handling, audio/telemetry correctness, installer behavior, and CI automation.

### Fixed — Memory Safety & Window Lifecycle
- Eliminated raw `*mut WidgetInstance` / `WidgetLink` window-pointer aliasing in [src/app.rs](src/app.rs); widget windows now resolve indices by `HWND` (`widget_index_by_hwnd`) with disjoint field borrows on `AppState`.
- Deferred `Reload` button/menu actions via `WM_RELOAD_SKINS` so `reload_skins` cannot destroy an active widget window mid-message inside `widget_wnd_proc`.
- Unified drag completion (`finish_widget_drag`) across `WM_LBUTTONUP` and `WM_CAPTURECHANGED`, clearing active capture and drag overlays cleanly on reload.
- Added `SWP_FRAMECHANGED` after toggling `WS_EX_TRANSPARENT` click-through, `WM_NULL` posting after `TrackPopupMenu` for reliable menu dismissal, and `PositionMode` Z-order preservation when un-hiding or un-peeking widgets.
- Recorded failed `RegisterHotKey` registrations in `AppState` and surfaced conflicts in Control Center.

### Changed & Hardened — Updater, Installer & Desktop Host
- Enforced `https://`-only update feed and installer URLs (`WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP`) in [src/updater.rs](src/updater.rs), required valid 64-character hex `sha256` digests, added `WinHttpCrackUrl` buffer-growth retry and `Content-Length` bounds checks, streamed verified downloads to `%LOCALAPPDATA%\FastMeter\updates\` via `create_new` `.part` files, replaced ad-hoc manifest parsing/versioning with strict JSON top-level string parsing (`\uXXXX` & surrogates) and SemVer 2.0 comparison, and serialized concurrent checks/installs with an atomic in-flight guard.
- Added `spawn_silent_update_helper` (passing PID/paths strictly through environment variables) to wait for process exit before silent Inno Setup installation and relaunch, paired with `RegisterApplicationRestart` in [src/main.rs](src/main.rs).
- Removed tracked `assets/update.ini` with hardcoded upstream URL, added [assets/update.ini.example](assets/update.ini.example), and switched [scripts/release.ps1](scripts/release.ps1) and [.github/workflows/release.yml](.github/workflows/release.yml) to generate `update.ini` only in staging artifacts.
- Updated [installer/fastmeter.iss](installer/fastmeter.iss) (`RestartApplications=yes`, `AppMutex`, `onlyifdoesntexist` for optional `update.ini`, and targeted `{app}\fastmeter.exe` close on uninstall).
- Updated [.github/workflows/release.yml](.github/workflows/release.yml) to pass workflow inputs via environment variables, validate SemVer tags, and publish `SHA256SUMS.txt`.
- Replaced `SPI_SETDESKWALLPAPER(NULL)` inside `restore_desktop_wallpaper()` ([src/desktop_host.rs](src/desktop_host.rs)) with `RedrawWindow` on the desktop owner window, and added read-only `probe_desktop_host_readonly()` for `--probe-desktop`.

### Improved — Control Center, Caching, DPI/Multi-Monitor & Threading
- [src/control_center.rs](src/control_center.rs): Clipped scrollable content (`GdipSetClipRect`) and `HitBox` vertical bounds (`push_hit_box`) below sticky headers, added scrollbars, wrapped long update/error text, surfaced wallpaper errors and hotkey conflicts, and updated hover hit-testing on mouse-wheel scroll.
- [src/app.rs](src/app.rs) & [src/devices.rs](src/devices.rs): Cached startup task/registry checks instead of spawning `schtasks.exe` on Control Center hover, moved PnP/Bluetooth battery scanning off the UI thread onto background `DeviceWatcher`, stopped unused `media_watcher`/`device_watcher`/`audio_watcher` threads on skin reload, and ran `sampler.tick_shared` inside `refresh_all_widgets_now`.
- [src/audio.rs](src/audio.rs): Decoupled WASAPI loopback capture from GSMTC `is_playing` so any active system audio drives the equalizer bars, checked default audio endpoint switches periodically during playback, and joined the worker thread cleanly on `Drop`.
- [assets/fastmeter.manifest](assets/fastmeter.manifest), [build.rs](build.rs), [src/grid.rs](src/grid.rs), [src/app.rs](src/app.rs): Embedded a Per-Monitor V2 + `longPathAware` application manifest, added `WM_DPICHANGED` live rescaling for widget and Control Center windows, per-monitor placement/clamping, monitor-following drag overlays, per-monitor `auto_align_widgets`, and cursor-monitor Control Center centering.

### Fixed — Renderer, Telemetry, Video & Config/CLI
- [src/renderer.rs](src/renderer.rs): Switched `RenderCache` brush and font eviction from `clear()` to single-entry FIFO eviction so concurrent brush handles inside a draw call remain valid.
- [src/devices.rs](src/devices.rs): Guarded `BluetoothFindFirstDevice` against `INVALID_HANDLE_VALUE` (`-1`) and validated `DEVPROP_TYPE` tags in `CM_Get_DevNode_PropertyW` readers.
- [src/metrics.rs](src/metrics.rs): Fixed `wlan_interface_matches` (`&&` instead of `||`), tracked primary-interface byte deltas with QPC elapsed time, and reset baselines when active interfaces switch.
- [src/media.rs](src/media.rs) & [src/wallpaper.rs](src/wallpaper.rs): Replaced polling sleeps / busy `spin_loop` with `park_timeout` / `sleep` + thread join on drop, paired `RoInitialize`/`MFStartup` teardown checks, used aligned row stride on Media Foundation video frame uploads, and surfaced shader/video load errors to Control Center.
- [src/ini.rs](src/ini.rs) & [src/skin.rs](src/skin.rs): Added UTF-8/UTF-16 BOM decoding, atomic temp-file `.ini` writes, and single-source `include_str!` embedding from `assets/`.
- [src/main.rs](src/main.rs): Dynamically resolved `SetProcessDpiAwarenessContext`, validated CLI flag arguments strictly, treated `--wallpaper` and `--no-wallpaper` as non-mutating runtime overrides, and added a short tray-window lookup retry for single-instance handoff.

### Added — CI, Tests & Docs
- Added [.github/workflows/ci.yml](.github/workflows/ci.yml) running Clippy (`-D warnings` with Win32 FFI naming allowlist), pure unit tests, and release builds on `windows-latest`.
- Separated GPU/WASAPI/Explorer integration tests under `#[ignore]` and added regression tests for JSON escapes, SemVer 2.0, BOM `.ini` files, scrolled Control Center hit-boxes, WLAN matching, and secondary-monitor snapping/auto-align (`27 passed` pure unit tests, `3 passed` `-- --ignored` local integration tests).
- Updated [README.md](README.md) with accurate CLI override behavior, toolchain notes, `--bench` guidance, and removed the dead external video link.

---

## Earlier Milestones (`v0.1.0` History)

- `b108aeb` — Keep desktop widgets visible across `Win + D` Show Desktop via desktop shell owner attachment (`Progman` / `SHELLDLL_DefView` `WorkerW`).
- `aa57ebd` — Added widget snap-to-grid (`12px` / `20px` / `Off`), magnetic alignment guides (`Alt` bypass), and 1-click Auto-Align.
- `eda2ecf` — Added background update checks and GitHub Actions release workflow.
- `2b832df` — Linked walkthrough video notes in README.
- `6be048a` — Added on-demand Control Center (`Ctrl + Alt + O`), album cover-art palette extraction, minimalist `BASS | VOICE | OTHERS` WASAPI visualizer, WinHTTP self-updater, and release packaging script.
- `31ebb52` — Added per-user Inno Setup installer ([installer/fastmeter.iss](installer/fastmeter.iss)).
- `1959ca8` — Switched default wallpaper config to bundled HLSL shader wallpaper.
- `345285c` — Added default skins (`Clock`, `System`, `Devices`, `Media`) and built-in HLSL shaders (`Aurora`, `Nebula`, `Starfield`, `CyberGrid`).
- `ceea61e` — Initial FastMeter early test build.
