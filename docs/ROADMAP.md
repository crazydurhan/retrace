# Retrace Roadmap

This document tracks the release milestones for **Retrace**, separating V1 foundation deliverables from mandatory **V1.1** hardware/privilege upgrades and **V2** cross-platform & HDR expansions.

---

## V1 — Windows Desktop Foundation (Current Scope)

- **Zero-FPS-Loss Single-Monitor Capture:** DXGI `DuplicateOutput1` (SDR BGRA8 & HDR scRGB FP16) + Windows Graphics Capture (WGC) fallback, automatic HLSL HDR→SDR tone-mapping (`DISPLAYCONFIG_GET_SDR_WHITE_LEVEL`), D3D11 `VideoProcessor` NV12 scaling, Optimus/hybrid-GPU cross-adapter bridging, and continuous supervisor recovery across DRM/HDCP, Alt+Tab, UAC, and display mode changes.
- **Universal 3-Vendor GPU Encoding + Native NVIDIA NVENC:**
  - Universal **Windows Media Foundation Hardware MFT (HMFT)** baseline supporting NVIDIA, AMD, and Intel GPUs out of the box (zero-copy D3D11 via `IMFDXGIDeviceManager`).
  - **Native NVIDIA NVENC (`nvEncodeAPI64.dll`, D3D11 zero-copy)** supporting H.264, HEVC, and AV1 with full hardware tuning knobs (P1–P7 presets, tuning, multipass, lookahead, spatial/temporal AQ, B-frames, CQP/VBR/CBR), validated on RTX 5060 Laptop (Blackwell / Optimus).
  - Clean `VideoEncoder` trait boundaries and stub modules (`AmfStubEncoder`, `OneVplStubEncoder`) ready for V1.1 activation.
- **Flexible WASAPI Audio:** Default single mixed stereo AAC-LC track (System + Mic) plus Retrace Multi-Track mode (up to 6 tracks, unlimited `PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE` app sources, and up to 1 `PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE` desktop exclusion on Windows 10 21H2+ Build 20348+).
- **Zero-Idle-SSD-Wear RAM Ring Buffer & Crash-Safe Muxing:** GOP-aligned dual-limit (duration + RAM cap) ring buffer with `O(1)` `Arc` snapshots, crash-safe LGPL FFmpeg Fragmented MP4 / MKV writer with atomic temp-file rename.
- **On-Demand GPUI App (`retrace-ui.exe`) & Headless Tray Engine (`retrace-engine.exe`):** 0% UI GPU usage during gameplay, Clip Gallery with SQLite index, D3D11VA hardware player, multi-track live audio toggles, and instant lossless GOP-aligned trimmer (keep tracks separate or share-ready stereo downmix).
- **Per-User Windows Installer:** Non-admin (Medium Integrity, no UAC) Inno Setup package with LGPL-2.1+ FFmpeg dynamic libraries.

---

## V1.1 — Mandatory Post-V1 Release

The following items are **mandatory** V1.1 deliverables deferred from V1 strictly so each backend/security flow can be validated on real hardware and privilege boundaries without delaying V1 delivery:

### 1. Native AMD AMF Hardware Encoder (`amfrt64.dll`)
- **Trait / Backend:** Implement `retrace_core::VideoEncoder` under `EncoderBackendKind::AmfNative` in `crates/retrace-encode-win/src/amf.rs`, replacing the V1 `AmfStubEncoder` (`RetraceError::DeferredToV1_1`).
- **Capabilities:** Direct D3D11 zero-copy surface submission for H.264, HEVC, and AV1 with full AMD tuning knobs (Quality / Balanced / Speed presets, Pre-Analysis, VBAQ, High Motion Quality Boost, CQP/VBR/CBR, B-frames).
- **Validation:** Live hardware verification on AMD Radeon RDNA2/RDNA3/RDNA4 GPUs. *(AMD GPUs continue to work in V1 via Media Foundation HMFT.)*

### 2. Native Intel oneVPL / Quick Sync Video Hardware Encoder (`libvpl`)
- **Trait / Backend:** Implement `retrace_core::VideoEncoder` under `EncoderBackendKind::OneVplNative` in `crates/retrace-encode-win/src/onevpl.rs`, replacing the V1 `OneVplStubEncoder` (`RetraceError::DeferredToV1_1`).
- **Capabilities:** Direct D3D11 zero-copy surface submission for H.264, HEVC, and AV1 with full Intel QSV tuning knobs (Target Usage TU1–TU7, ICQ / LA_ICQ / VBR / CBR / CQP, Low-Power/VDENC mode, Lookahead, B-frames).
- **Validation:** Live hardware verification on Intel Arc dGPU and Core Ultra iGPU hardware. *(Intel GPUs continue to work in V1 via Media Foundation HMFT.)*

### 3. Optional Elevated Admin Task Scheduler Mode + Named Pipe DACL + UI De-Elevation
- **Problem:** In V1's default Medium Integrity model, Windows UIPI prevents non-elevated processes from receiving low-level global hotkey events when a foreground game is explicitly launched as Administrator.
- **Design:**
  - Opt-in "Elevated Hotkey Compatibility Mode" installed via a Windows Task Scheduler logon task (no recurring UAC prompt at boot).
  - Explicit **Named Pipe DACL** on `\\.\pipe\retrace-ipc` granting the signed-in user's Medium-integrity `retrace-ui.exe` safe IPC access to the High-integrity `retrace-engine.exe` without exposing cross-user privileges.
  - **UI De-Elevation:** When the elevated tray engine spawns `retrace-ui.exe`, de-elevate it via the Explorer shell token so `retrace-ui.exe` stays Medium Integrity and preserves Windows Explorer and app drag-and-drop.

---

## V2 — Future Major Release

### 1. Linux Platform Support (PipeWire / VAAPI / NVENC)
- Implement `retrace_core::{FrameSource, VideoEncoder, AudioCapturePipeline}` for Linux desktop environments (Wayland & X11):
  - Screen and per-app audio capture via XDG Desktop Portal + PipeWire.
  - Hardware video encoding via VAAPI, Vulkan Video Encode, and Linux NVENC (`libnvidia-encode.so.1`) with DMA-BUF zero-copy handoff.
  - Reuse existing platform-independent crates (`retrace-core`, `retrace-config`, `retrace-buffer`, `retrace-ipc`, `retrace-media`, `retrace-gallery`, `retrace-ui`).

### 2. Native 10-bit HDR Recording & Playback (P010 / PQ / BT.2020)
- Extend the capture and encode pipeline beyond V1's automatic HDR→SDR tone-mapping to support true end-to-end 10-bit HDR recording:
  - scRGB FP16 → P010 10-bit conversion with SMPTE ST 2084 (PQ) transfer and Rec. 2020 primaries.
  - 10-bit hardware encoding (HEVC Main10 / AV1 10-bit) with full mastering display & content light level metadata written to fMP4/MKV.
  - HDR-aware D3D11VA hardware decoding and presentation in the built-in Retrace clip player.

### 3. Frame-Accurate GPU Re-Encode Trimming
- Add an optional frame-accurate trimming mode alongside V1's instant lossless GOP-aligned stream-copy trimmer:
  - Smart-render (re-encode only the boundary GOPs on the GPU while stream-copying interior GOPs) or full hardware-accelerated re-encode for exact millisecond cut points.
