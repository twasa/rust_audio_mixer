> 🌐 **English** | [繁體中文](README.zh-TW.md)

# Rust Audio Mixer

A lightweight, native Windows system-tray audio volume mixer and output device switcher written in pure Rust (`Win32` + `Direct2D` / `DirectWrite` / `DirectComposition` + `WASAPI`), inspired by EarTrumpet.

## Highlights

- **Zero External Runtime**: Single native executable (`< 2 MB`) with low idle memory footprint (`< 15–20 MB`).
- **Windows 11 Fluent Design (with Windows 10 Fallback)**: Native Mica/Acrylic backdrop, rounded corners, Per-Monitor V2 DPI scaling, and automatic dark/light theme synchronization.
- **Fast Multi-Device & Per-App Volume Control**:
  - Click the system-tray icon to open the taskbar-anchored flyout showing the current default playback device and its active applications (including Win32 apps, UWP/Store apps with native icons, and System Sounds).
  - Click the top chevron to expand all active playback devices and scroll through long lists.
  - Click any device header to switch the Windows default playback device across `Console`, `Multimedia`, and `Communications` roles simultaneously.
- **Tray Context Menu**: Toggle **Start with Windows** (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`), open **Windows Sound Settings** (`ms-settings:sound`), or **Exit** cleanly.

## Architecture

The codebase follows **Clean Architecture** with dependencies pointing strictly inward toward `src/domain/`:

- `src/domain/` — Pure Rust models (`DeviceId`, `SessionId`, `Volume`, `AudioSnapshot`), commands/events (`AudioCommand`, `AudioEvent`), and flyout state machine (`FlyoutState`). Zero Win32 imports.
- `src/audio/` — Dedicated MTA COM worker thread for WASAPI device/session enumeration, real-time callbacks, and `IPolicyConfig` default-device switching.
- `src/platform/` — System tray icon & Win32 context menu, autostart registry integration, Win32/UWP icon resolution, and DWM theme/backdrop detection.
- `src/ui/` — Borderless Win32 flyout window, Direct2D/DirectWrite/DirectComposition renderer, Fluent theme palette, and declarative layout/hit-testing.
- `src/app/` — Composition root wiring the STA UI loop, tray, and MTA audio worker.

## Building from Source

### Prerequisites
- Windows 10 (1903+) or Windows 11
- [Rust toolchain](https://rustup.rs/) (`x86_64-pc-windows-msvc`)

### Commands

```powershell
# Format check
cargo fmt --all -- --check

# Lint
cargo clippy --all-targets -- -D warnings

# Unit tests
cargo test

# Release build
cargo build --release
```

## License

Licensed under the [MIT License](LICENSE).
