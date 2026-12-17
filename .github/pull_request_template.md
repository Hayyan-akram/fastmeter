## What Changed
-

## Ownership / Scope Check
- [ ] Only touched files in my assigned role (or coordinated shared-file prep PR)
- [ ] Zero third-party crates added to `Cargo.toml`
- [ ] No blocking I/O, `schtasks`, PnP scans, or HTTP calls added to the Win32 UI thread (`src/app.rs`)
- [ ] No committed `assets/update.ini` or unlicensed video files

## Local Verification
- [ ] `cargo fmt --all`
- [ ] `cargo clippy --all-targets --locked -- -A clippy::collapsible_if -A clippy::too_many_arguments -A clippy::vec_box -A clippy::manual_range_contains -A clippy::type_complexity -A clippy::needless_range_loop -A clippy::field_reassign_with_default -A clippy::manual_unwrap_or_default -D warnings`
- [ ] `cargo test --locked`
- [ ] Tested on Windows (`fastmeter.exe --bench` / multi-monitor DPI check if UI changed)
