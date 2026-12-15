# FastMeter (early test build)

A tiny, fast desktop widget engine for Windows, written in Rust. No installer, no background services.

## Run it
1. Unzip the folder anywhere (not inside Program Files).
2. Double-click `fastmeter.exe`. Cards appear on your desktop; first run creates a `skins` folder next to it.
3. Drag cards to move them. Right-click a card or the tray icon for options.
4. To quit: tray icon -> Exit. To uninstall: quit, then delete the folder.

If Windows SmartScreen warns you, it's because this early build isn't code-signed yet: click "More info" then "Run anyway".

## Feedback wanted
- Did it start instantly? How long until the cards appeared?
- Anything look wrong on your screen size or scaling?
- What would you actually use it for? What's missing?
- Would you pay for extra themes? How much feels fair?

## Build from source
Install Rust and the Visual Studio C++ Build Tools, then `cargo build --release`.
