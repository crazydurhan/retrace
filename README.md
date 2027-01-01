<p align="center">
  <img src="docs/assets/banner.png" alt="Retrace, instant replay for Windows" width="100%" />
</p>

<p align="center">
  <a href="https://github.com/crazydurhan/retrace/releases/latest"><img src="https://img.shields.io/github/v/release/crazydurhan/retrace?style=flat-square&label=download&labelColor=1f2625&color=f2c230" alt="Download the latest release" /></a>
  <a href="https://github.com/crazydurhan/retrace/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/crazydurhan/retrace/ci.yml?branch=main&style=flat-square&label=build&labelColor=1f2625" alt="Build status" /></a>
</p>

**Retrace** keeps the last moments of your screen and audio in memory and saves them as a clip when you press a shortcut. It is written in **Rust**, with a GPU-accelerated interface built on **GPUI**.

<p align="center">
  <img src="docs/assets/dashboard.png" alt="Dashboard with the memory strip, the save button, and recent clips" width="100%" />
</p>

The yellow strip is the recording held in memory, with the present at the right edge. Choose how far back it reaches, then save it with one key.

## Features

**Recording**

- Captures the monitor you choose, in a game, a browser, or on the desktop.
- Can record only while a game runs.
- Has separate shortcuts for the last 30 seconds, minute, and 5 minutes.
- Keeps video and audio in memory. Nothing is written to disk until you save a clip, unless you turn on match recording.
- Encodes on the graphics card in H.264, HEVC, or AV1, depending on what the card supports.
- Works on laptops that combine integrated and dedicated graphics.
- Converts HDR to SDR, so clips from an HDR monitor keep natural colors.
- Records system audio and microphone to one track, or up to six tracks with per-app routing.

**Matches**

- Can record whole matches to the disk while a game runs. It is off by default, and saving clips works as before.
- Press `Ctrl+Alt+K` in any game to mark a moment, and jump from mark to mark when you watch the match.
- Splits Counter-Strike 2 and Dota 2 into matches without the menus, and marks your kills there and in League of Legends.
- Cut clips from a match without a loss of quality.
- Set how much space matches may take. The oldest are deleted first.

**Clips**

- Can save your multi-kills in Counter-Strike 2, Dota 2, and League of Legends without a key press. The games report them themselves, and their memory is not read.

- Browse clips by day as a list or a grid, sort them, and find them by app or name.
- Play and trim clips in the app, from quarter to double speed. Trimming keeps the original quality, or re-encodes the video to start at the exact frame. It shows its progress, and closing the window does not lose it.
- Choose which audio tracks to export, combined or separate.
- Make a copy under 20 MB for Discord with one press. It is on the clipboard when it is ready.
- Share a clip by link. Retrace uploads it to your own Google Drive, and the link plays inside Discord and in the browser. You choose how large the upload may be, or keep it lossless. Retrace can only see files that it uploaded.
- Join several clips into one, even if they differ in size or format.
- Drag clips into a chat, or copy and paste them.
- Give a clip a name. Its file gets the same name.
- Select several clips to copy, keep, or delete together. For 8 seconds you can bring deleted clips back, and after that they are in the Recycle Bin.
- Work with the keyboard. The keys are listed in the settings under Shortcuts.
- Set a space limit, and the oldest clips are deleted as new ones arrive. It is off by default, and clips you keep are never deleted.

**Everyday use**

- The installer asks how you want to record, or installs with the recommended settings. Then you save a test clip.
- Saves settings as you change them, and you can undo each change.
- Says what to do when a file is missing, the drive is full, or the engine is off.
- Speaks English and Turkish, in the window, the tray, and the notifications.

**Background use**

- Closing the window ends the interface. A separate engine keeps recording from the system tray.
- Uses Windows capture APIs. It does not inject code into games or hook their memory.
- Checks your shortcuts for conflicts with other apps.
- Tells you about new versions, downloads them, and installs them when you say so. It asks GitHub when you open the window, and you can turn that off.

## Screenshots

<p align="center">
  <img src="docs/assets/grid.png" alt="Clips by day in the grid, with three of them selected" width="100%" />
</p>

<p align="center">
  <img src="docs/assets/clips.png" alt="Clips page with a trimmed range on the timeline" width="100%" />
</p>

<p align="center">
  <img src="docs/assets/matches.png" alt="A recorded match with marks for kills and moments on the timeline" width="100%" />
</p>

<p align="center">
  <img src="docs/assets/settings.png" alt="Encoder settings in Simple mode" width="100%" />
</p>

<sub>Screenshots show the development version with sample data and generated test clips. Released versions may look different.</sub>

## Installation

1. Download the installer from the [latest release](https://github.com/crazydurhan/retrace/releases/latest).
2. Run it and choose **Install**. Administrator rights are not required. If its window does not open correctly, run it with `/CLASSIC=1` for the plain installer.
3. Open **Retrace** from the Start menu or system tray.
4. Press the save shortcut to save a clip. The default is `Ctrl+Alt+R` (`Alt+F10` in v0.1.0), and you can change it in the settings.

Uninstalling Retrace does not delete your saved clips. It asks whether to delete your settings.

### Reporting a problem

Retrace writes log files to `%AppData%\Retrace\logs` and keeps the last seven days. They stay on your computer. If something goes wrong, open an [issue](https://github.com/crazydurhan/retrace/issues) and attach the newest `retrace-engine` file. Logs can contain folder paths and app names, so check them before you share them.

### System requirements

| | Requirement |
| :--- | :--- |
| **Operating system** | 64-bit Windows 11, or Windows 10 version 2004 (build 19041) or later |
| **Graphics** | A graphics card with hardware video encoding and up-to-date drivers |
| **Per-app audio** | Windows build 20348 or later |

## Building from source

On Windows, clone the repository and run `dev` in its folder. It offers to install missing tools, gets the latest changes and FFmpeg, builds, and starts Retrace:

```powershell
git clone https://github.com/crazydurhan/retrace.git
cd retrace
.\dev
```

Later runs only rebuild what changed. `.\dev -Test` also runs the tests, `.\dev -Installer` builds the setup program, and `.\dev -Measure` shows how much of the computer the running Retrace uses.

To build by hand, you need Rust 1.100 or later, the MSVC build tools, LLVM (for `libclang`), and an LGPL shared build of FFmpeg 8.1. `scripts/get-ffmpeg.ps1` downloads the FFmpeg build that Retrace ships. Set `FFMPEG_DIR` to the FFmpeg folder and add its `bin` folder to `PATH`, then run in PowerShell:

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
- [Design](docs/DESIGN.md)

## License

Retrace is licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. It dynamically links to FFmpeg libraries licensed under [LGPL-2.1 or later](installer/LICENSES/FFMPEG-LGPL-2.1.txt). The interface uses the Barlow typeface under the [SIL Open Font License](crates/retrace-ui/assets/fonts/OFL.txt).
