# Contributing & Build Ruleset — FastMeter

> **Product Vision:** Customizing your Windows laptop or desktop must look and behave like a native, practical, and reliable tool — **never a bloated gimmick**.

---

## 1. Non-Negotiable Product & Engineering Rules

### Product Design ("Anti-Gimmick") Rules
1. **Glanceability over decoration**: Crisp typography, legible contrast, restrained glassmorphism, subtle 1px borders. Reject distracting visual noise, fake animations, or unnecessary popups.
2. **Zero interruption**: Widgets must survive `Win + D` (desktop shell ownership) and never steal focus (`WS_EX_NOACTIVATE`). Live wallpapers must pause cleanly on fullscreen apps or battery when configured.
3. **Zero idle waste**: No busy-wait loops (`spin_loop`), no heavy work when minimized/hidden, and on-demand UI (`Control Center`) frees its GDI+ surface memory when closed (`Esc` / `×`).
4. **Always reversible & safe**: Broken skins, missing `.ini` keys, bad `.hlsl` shaders, or bad video files must degrade safely with an inline error—never crash the app or clear Windows' wallpaper (`SPI_SETDESKWALLPAPER(NULL)` is strictly forbidden).
5. **Respect user customizations**: Installer upgrades and CLI flags (`--wallpaper`, `--no-wallpaper`) must never silently overwrite user skins, wallpapers, or `update.ini`.

### Hard Technical Rules (PR Gates)
1. **Zero external Cargo crates**: Keep `[dependencies]` empty in `Cargo.toml` unless approved by the Project Lead. All Win32/GDI+/D3D11/MF/WASAPI/WinHTTP FFI goes cleanly into [src/win32.rs](src/win32.rs).
2. **Never block the UI thread**: No `http`, `schtasks.exe`, PnP/Bluetooth scans, or video/audio decoding on the Win32 message thread (`src/app.rs`). Use background worker threads that unpark and `join()` cleanly on `Drop`.
3. **Safe window-proc state**: Never store raw mutable widget pointers inside `GWLP_USERDATA`. Store `*mut AppState` and resolve widgets by `HWND` (`widget_index_by_hwnd`) + field-disjoint borrows. Defer destructive reloads (`reload_skins`) out of `widget_wnd_proc` via `WM_RELOAD_SKINS`.
4. **Per-Monitor V2 DPI correctness**: Every window must respect `GetDpiForWindow`, `WM_DPICHANGED`, and `MonitorFromPoint`/`MonitorFromWindow` (`rcMonitor` / `rcWork`) rather than `SM_CXSCREEN`/`SM_CYSCREEN`.
5. **Strict OTA security**: Updater only permits `https://` URLs (`WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP`), requires a 64-char hex `sha256`, and stages downloads under `%LOCALAPPDATA%\FastMeter\updates\` via `create_new` before launching the installer.
6. **Clean repository hygiene**: Never commit `assets/update.ini` (use `assets/update.ini.example` locally if needed), copyrighted `.mp4` videos, private signing keys, or `target*/` outputs.

---

## 2. 4-Person Team Ownership Boundaries

Only touch files outside your lane in tiny, pre-agreed prep PRs:

| Role | Owned Files | Focus & Key Invariants |
|---|---|---|
| **1. Core Engine & Lead** | `src/main.rs`, `src/app.rs`, `src/win32.rs`, `src/desktop_host.rs`, `build.rs`, `assets/fastmeter.manifest` | Message loop, hotkeys, tray, `Win + D` desktop ownership, DPI resizing, PR approval |
| **2. Graphics & Wallpaper** | `src/wallpaper.rs`, `assets/wallpapers/` | D3D11 + DirectComposition, HLSL shaders, Media Foundation video decoding, GPU NV12 / proxy optimization |
| **3. Widgets, UI & Layout** | `src/renderer.rs`, `src/control_center.rs`, `src/grid.rs`, `src/skin.rs`, `src/ini.rs`, `assets/skins/` | GDI+ rendering, `RenderCache` FIFO bounds, Control Center scroll/clipping, multi-monitor snap/Auto-Align, BOM-safe atomic `.ini` I/O |
| **4. Telemetry, Audio & Release** | `src/metrics.rs`, `src/devices.rs`, `src/media.rs`, `src/audio.rs`, `src/updater.rs`, `installer/`, `scripts/`, `.github/` | Background `DeviceWatcher`, network/SSID metrics, GSMTC + WASAPI FFT bands, HTTPS/SHA-256 OTA updater, Inno Setup, CI/Releases |

---

## 3. Git Ruleset (Day-to-Day Workflow)

Never commit directly to `main`. All changes go through feature branches and Pull Requests gated by **`check-windows`** CI + **1 approval**:

```powershell
# 1. Start from latest main
git switch main
git pull --rebase origin main

# 2. Branch using your role prefix (core/ gfx/ ui/ telemetry/)
git switch -c ui/add-theme-preset

# 3. Verify locally before pushing (see Section 4)
# 4. Rebase onto main if needed, push, and open a PR (Squash & merge)
git fetch origin
git rebase origin/main
git push -u origin ui/add-theme-preset
```

---

## 4. How to Properly Build, Test & Update the App

### Step A — Local Quality Gates (Run Before Every PR)
From `c:\Dev\fastmeter` (or your clone root):

```powershell
# 1. Format check
cargo fmt --all

# 2. Clippy lint gate (matches CI)
cargo clippy --all-targets --locked -- -A clippy::collapsible_if -A clippy::too_many_arguments -A clippy::vec_box -A clippy::manual_range_contains -A clippy::type_complexity -A clippy::needless_range_loop -A clippy::field_reassign_with_default -A clippy::manual_unwrap_or_default -D warnings

# 3. Pure unit tests (runs cleanly headless & in CI)
cargo test --locked

# 4. Local hardware / GPU / Explorer integration tests
cargo test --locked -- --ignored
```

### Step B — Testing & Measuring Your Local Release Build
> **Important:** If FastMeter is currently running from `target\release\fastmeter.exe`, Windows locks that `.exe`. Stop it before rebuilding in place (or run `scripts\release.ps1`, which automatically builds to `target_pkg\` when locked):

```powershell
# Close running instance cleanly if rebuilding target\release\fastmeter.exe
Get-Process -Name fastmeter -ErrorAction SilentlyContinue | Stop-Process
Start-Sleep -Milliseconds 300

# Build optimized release binary (~500 KB)
cargo build --release --locked

# Verify startup speed, working set RAM, and desktop host compatibility
.\target\release\fastmeter.exe --version | Out-String
.\target\release\fastmeter.exe --bench | Out-String
.\target\release\fastmeter.exe --probe-desktop | Out-String
```

---

## 5. How to Ship a New Version (GitHub Release + OTA Auto-Update)

Choose a numeric **SemVer** version (`X.Y.Z`, e.g. `0.1.1`) so both Rust (`Cargo.toml`), Inno Setup (`VersionInfoVersion`), and the self-updater (`parse_semver`) parse it cleanly.

### Option 1 — Automated Release via GitHub Actions *(Recommended)*
1. Merge all target PRs into `main` and confirm CI (`check-windows`) is green.
2. Update `CHANGELOG.md` with user-facing notes in a PR merged to `main`.
3. Create and push an annotated or lightweight `vX.Y.Z` tag from `main`:
   ```powershell
   git switch main
   git pull origin main
   git tag v0.1.1
   git push origin v0.1.1
   ```
4. [.github/workflows/release.yml](.github/workflows/release.yml) automatically runs on `windows-latest` and handles everything:
   - Updates `Cargo.toml` and `installer/fastmeter.iss` versions for the build
   - Runs `cargo test --locked`
   - Bakes `FASTMETER_UPDATE_URL=https://github.com/fahadsy0d/fastmeter/releases/latest/download/version.json`
   - Packages & publishes on GitHub Releases:
     - `FastMeter-Setup-0.1.1.exe` (Inno Setup 6 installer)
     - `fastmeter.exe` (standalone executable)
     - `FastMeter-v0.1.1-portable.zip` (exe + skins + shader wallpapers + `update.ini`)
     - `version.json` (version, HTTPS setup URL, lowercase SHA-256, notes)
     - `SHA256SUMS.txt`

### Option 2 — Local Offline Package (`scripts/release.ps1`)
Requires **Inno Setup 6** installed locally:

```powershell
.\scripts\release.ps1 -Version 0.1.1 -Notes "Summary of fixes"
```

Outputs `FastMeter-Setup-0.1.1.exe`, `FastMeter-v0.1.1-portable.zip`, and `version.json` to `C:\Dev\fastmeter-share\` (override destination with `-ShareDir`). Remember to commit updated `Cargo.toml` / `installer/fastmeter.iss` version bumps only via PR if using `-Version`.

### How End-User Auto-Updates Work
1. 5.5 seconds after boot (and every 4 hours), FastMeter queries `https://.../version.json`.
2. If a newer SemVer is found with a valid `https://` setup URL and 64-hex `sha256`, it notifies the user via tray toast + Control Center (`Ctrl+Alt+O` → **System & Keys**).
3. Clicking **Install Update** streams the installer to `%LOCALAPPDATA%\FastMeter\updates\*.part`, checks PE `MZ` header and SHA-256, spawns a hidden PowerShell helper (`FM_PID`/`FM_SETUP`/`FM_EXE` passed via env vars), posts `PostQuitMessage(0)` so FastMeter unlocks its `.exe` and mutex cleanly, runs `FastMeter-Setup-*.exe /SP- /SILENT /CLOSEAPPLICATIONS`, and relaunches FastMeter on exit code `0`.
4. User skins, wallpapers, and custom `update.ini` files (`onlyifdoesntexist`) are preserved across upgrades.
