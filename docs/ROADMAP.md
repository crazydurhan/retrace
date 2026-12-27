# Roadmap

This document describes the current feature set and planned work. Plans may change.

## V1: Windows foundation (current)

- **Capture:** Continuous single-monitor recording with automatic recovery, HDR to SDR conversion, and hybrid graphics support.
- **Encoding:** Hardware-accelerated H.264, HEVC, and AV1 through a native backend where available, with a universal backend for all major graphics cards.
- **Audio:** A single mixed track by default, or up to six tracks with per-app capture and exclusion.
- **Replay buffer:** RAM-based buffering with duration and memory limits, plus crash-safe MP4 and MKV writing. It can follow your games, save fixed lengths with their own shortcuts, and keep the clips within a space limit.
- **Interface:** Dashboard, clip gallery, player, lossless and frame-accurate trimming, first-time setup, and appearance options, in English and Turkish.
- **Installer:** Per-user installation without administrator rights.

## V1.1: Broader native encoding

- **More native encoder backends:** Extend direct hardware encoding, including advanced quality and rate-control options, to more graphics cards. These cards already work through the universal backend.
- **Opus audio:** Add Opus as an alternative to AAC.
- **Optional elevated mode:** Let global hotkeys work while an application running as administrator is in focus. The interface will continue to run without elevated rights, and access to the engine will remain limited to the signed-in user.

## V2: New platforms and formats

- **Linux support:** Screen and per-app audio capture through PipeWire and desktop portals, with hardware encoding on Wayland and X11.
- **Native 10-bit HDR:** HDR recording and playback with HEVC Main10 and 10-bit AV1.
