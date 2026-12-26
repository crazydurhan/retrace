<p align="center">
  <img src="docs/assets/banner.jpg" alt="Retrace" width="100%" />
</p>

<h3 align="center">
  Fast, lightweight instant replay for Windows 10 and 11.
</h3>

<p align="center">
  <a href="https://github.com/crazydurhan/retrace/releases/latest"><img src="https://img.shields.io/badge/Download-Windows%20x64-5865f2?style=for-the-badge" alt="Download the latest release" /></a>
  <a href="https://github.com/crazydurhan/retrace/releases/latest"><img src="https://img.shields.io/github/v/release/crazydurhan/retrace?style=for-the-badge&label=Release&color=23a55a" alt="Latest release" /></a>
  <a href="https://github.com/crazydurhan/retrace/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/crazydurhan/retrace/ci.yml?branch=main&style=for-the-badge&label=CI" alt="CI status" /></a>
</p>

---

**Retrace** keeps the last moments of your screen and audio in memory and saves them as a clip when you press a hotkey. It is written in **Rust**, with a GPU-accelerated interface built on **GPUI**.

## Features

- **Records everywhere:** Captures your chosen monitor continuously, whether you are in a game, a browser, or on the desktop.
- **No idle disk writes:** Video and audio stay in a RAM buffer. Nothing is recorded to disk until you save a clip.
- **Hardware encoding on all major graphics cards:** H.264, HEVC, and AV1, depending on what your graphics card supports.
- **Hybrid graphics support:** Works on laptops that combine integrated and dedicated graphics.
- **Automatic HDR to SDR conversion:** Clips recorded from an HDR display keep natural colors.
- **Flexible audio:** Record system audio and microphone on a single track, or use up to six tracks with per-app routing and exclusion.
- **Built-in gallery, player, and trimmer:** Browse clips, toggle audio tracks, trim without re-encoding the video, and copy clips to the clipboard.
- **Lightweight in the background:** Closing the window exits the interface completely while a separate engine keeps recording from the system tray.
- **No game injection:** Uses Windows capture APIs and does not inject code into games or hook their memory.
- **Customizable:** Set your own hotkeys with conflict detection, and adjust the theme, accent color, density, and layout.

## Preview

<sub>*Illustrative previews. Details may differ from the current release. Releases up to v0.1.1 have a Turkish interface; later releases are in English.*</sub>

### Dashboard

Check the buffer status, change the replay length, and open recent clips.

<p align="center">
  <img src="docs/assets/dashboard.jpg" alt="Retrace dashboard" width="100%" />
</p>

### Clips and trimmer

Search and play your clips, then trim them with audio tracks combined for sharing or kept separate.

<p align="center">
  <img src="docs/assets/clips.jpg" alt="Retrace clip gallery and trimmer" width="100%" />
</p>

### Settings

Use **Simple** mode for everyday recording or **Advanced** mode for full control over encoding, audio, and buffering.

<p align="center">
  <img src="docs/assets/settings.jpg" alt="Retrace encoder settings" width="100%" />
</p>

## Installation

1. Download the installer from the [latest release](https://github.com/crazydurhan/retrace/releases/latest).
2. Run it. Administrator rights are not required.
3. Open **Retrace** from the Start menu or system tray.
4. Press the save hotkey to save a clip. The default is `Ctrl+Alt+R` (`Alt+F10` in v0.1.0), and you can change it in the settings.

Uninstalling Retrace does not delete your saved clips.

### System requirements

| | Requirement |
| :--- | :--- |
| **Operating system** | 64-bit Windows 11, or Windows 10 version 2004 (build 19041) or later |
| **Graphics** | A graphics card with hardware video encoding and up-to-date drivers |
| **Per-app audio** | Windows build 20348 or later |

## Building from source

You need the stable Rust toolchain, the MSVC build tools, LLVM (for `libclang`), and an LGPL shared build of FFmpeg 8.1. Set `FFMPEG_DIR` to the FFmpeg folder and add its `bin` folder to `PATH`, then run in PowerShell:

```powershell
$env:RUSTFLAGS = "-C link-arg=/STACK:16777216"
$env:RUST_MIN_STACK = "16777216"
cargo build --release --workspace
cargo test --workspace
```

To build the installer, install Inno Setup 6 and run `installer/bundle-windows.ps1`. The [CI workflow](.github/workflows/ci.yml) shows the complete setup for Windows and Linux.

## Documentation

- [Architecture](docs/ARCHITECTURE.md)
- [Roadmap](docs/ROADMAP.md)

## License

Retrace is licensed under MIT or Apache-2.0, at your option. It dynamically links to FFmpeg libraries licensed under [LGPL-2.1 or later](installer/LICENSES/FFMPEG-LGPL-2.1.txt).
