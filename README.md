# Retrace

**Fast, zero-FPS-loss Windows 10/11 Instant Replay (`Alt+F10`) built with Rust, GPUI, D3D11/NVENC/HMFT, WASAPI, and LGPL FFmpeg.**

> Günlük kullanımda zahmetsiz, arayüzde Discord Phoenix (Rust + GPUI) hızında, ayar derinliği ve kararlılıkta OBS Studio kalitesinde, **oyun dışında da kendi kendine kapanmayan** bir Windows Instant Replay uygulaması.

---

## Highlights (V1)

- **Zero-Copy GPU Capture & HDR → SDR:** Single-monitor capture via `DXGI Desktop Duplication` (`DuplicateOutput1` FP16/BGRA8) with `Windows.Graphics.Capture` fallback, automatic HLSL HDR→SDR tone-mapping (`DISPLAYCONFIG_GET_SDR_WHITE_LEVEL` + ACES Filmic), `ID3D11VideoProcessor` NV12 scaling, and **Hybrid/Optimus laptop** cross-adapter support (tested target: **NVIDIA RTX 5060 Laptop**).
- **Two-Tier GPU Hardware Encoding:**
  - **V1 Universal Baseline:** Windows Media Foundation Hardware MFT (`HMFT`) — supports **NVIDIA, AMD, and Intel** out of the box with zero extra drivers.
  - **V1 Native NVIDIA NVENC:** Direct D3D11 (`nvEncodeAPI64.dll`, zero CUDA context) with **H.264 / HEVC / AV1**, presets P1–P7, Tuning, Multipass, Lookahead, Spatial/Temporal AQ, B-frames, CQP/VBR/CBR.
  - **V1.1 Roadmap ([docs/ROADMAP.md](docs/ROADMAP.md)):** Native **AMD AMF** (`amfrt64.dll`) and Native **Intel oneVPL/QSV** (`libvpl`).
- **Zero Idle SSD Wear & Crash Safety:** Compressed video/audio stays purely in a GOP-aligned RAM Ring Buffer (`Arc<[u8]>`). Disk writes happen only on save (`Alt+F10`) using crash-safe Fragmented MP4 (`frag_keyframe+empty_moov+default_base_moof`) or MKV written atomically via `.retrace.tmp`.
- **Anti-Cheat Safe & Unobtrusive:** Zero DLL injection, zero process memory hooks. Global hotkeys use `RegisterHotKey` (+ conflict warning) and `WM_INPUT` fallback. Save confirmation uses a click-through, non-activating corner toast pill + soft audio chime.
- **0% UI GPU Usage in Tray:** Two isolated processes (`retrace-engine.exe` + on-demand `retrace-ui.exe` powered by `gpui-kit` on DirectX 11). Closing the UI window exits `retrace-ui.exe` completely while background replay stays active.
- **Flexible Audio:** Defaults to a **Single Mixed Track** (System + Mic → AAC-LC 48 kHz 192 kbps). Switch to **OBS Multi-Track (up to 6 tracks)** in Settings, with **WASAPI Process Loopback** (Windows 10 Build 20348+ / Win11) to include specific apps or exclude a process tree (e.g., Spotify) from desktop audio.
- **Clip Gallery, Player & Lossless Trimmer:** In-app library (SQLite WAL + cached thumbnails), D3D11VA hardware-accelerated playback (no Microsoft Store HEVC/AV1 extensions required), live multi-track audio toggles, instant GOP-aligned lossless trimming (keep tracks separate or downmix to Discord-ready stereo AAC), and `CF_HDROP` clipboard copy.
- **Per-User Windows Setup:** Inno Setup 6 installer (`%LocalAppData%\Programs\Retrace`, no UAC required) preserving `%UserProfile%\Videos\Retrace` on uninstall.

---

## Workspace Structure

```text
crates/
├── retrace-core/         # Platform-agnostic traits, ClockUs, packets, errors, canonical device types
├── retrace-config/       # OBS-grade TOML schema (Simple/Advanced), validation, atomic persistence
├── retrace-buffer/       # GOP-aligned dual-limit RAM Ring Buffer & O(1) Arc snapshots
├── retrace-ipc/          # Named Pipe (Windows) / UDS (Unix) length-prefixed JSON IPC
├── retrace-media/        # LGPL FFmpeg muxer (fMP4/MKV), D3D11VA decoder, lossless trimmer, thumbnails
├── retrace-gallery/      # SQLite WAL clip index, directory scanner, cached JPEG thumbnails
├── retrace-capture-win/  # DXGI DDA1, WGC fallback, HLSL HDR->SDR, VideoProcessor, Optimus bridge
├── retrace-encode-win/   # GPU prober, MF HMFT, Native NVENC, V1.1 AMF/oneVPL stubs
├── retrace-audio-win/    # WASAPI capture, Build 20348+ Process Loopback, 6-track mixer, MF AAC
├── retrace-engine/       # Headless daemon, tray icon, global hotkeys, toast pill, chime
└── retrace-ui/           # GPUI desktop app (Dashboard, Clips/Player/Trimmer, Settings)
installer/                # Inno Setup 6 script, LGPL DLL bundler & compliance auditor
docs/                     # Design spec, implementation plan, and V1.1/V2 roadmap
```

---

## Building & Testing

### Linux (Core, Media, Gallery, Mock E2E & Headless UI Tests)

```bash
cargo fmt --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

### Windows 10/11 (Release Build & Installer)

Pre-built **`Retrace-Setup-0.1.0-x64.exe`** artifacts are produced by [`.github/workflows/ci.yml`](.github/workflows/ci.yml) on `windows-latest`.

To package locally on Windows with Inno Setup 6, LLVM, and a BtbN **LGPL shared** FFmpeg 7.1 build:

```powershell
pwsh -NoProfile -ExecutionPolicy Bypass -File installer/bundle-windows.ps1 `
  -FfmpegBinDir "C:\path\to\ffmpeg-n7.1-win64-lgpl-shared\bin" `
  -RequireImportScan
```

---

## License

- **Retrace source code:** Dual-licensed under MIT or Apache-2.0.
- **Bundled FFmpeg DLLs:** Dynamically linked **LGPL-2.1+** only (`--disable-gpl --disable-nonfree`; no `libx264`/`libx265`/`libxvid`). License text is shipped at [`installer/LICENSES/FFMPEG-LGPL-2.1.txt`](installer/LICENSES/FFMPEG-LGPL-2.1.txt).
