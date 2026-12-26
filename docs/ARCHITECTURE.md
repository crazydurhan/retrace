# Architecture

Retrace runs as two separate processes:

- **`retrace-engine.exe`** runs in the background. It captures, encodes, buffers, and saves clips, and it owns the system tray icon and global hotkeys.
- **`retrace-ui.exe`** starts on demand. It provides the dashboard, clip gallery, player, trimmer, and settings.

Closing the window ends the interface process and frees its resources. A problem in the interface does not stop the engine from recording.

```mermaid
flowchart LR
    subgraph Engine["retrace-engine.exe"]
        CAP["Screen capture"] --> PROC["HDR to SDR conversion<br/>and scaling"]
        PROC --> ENC["Hardware video encoder"]
        ENC --> BUF["RAM replay buffer"]
        AUD["Audio capture<br/>and mixing"] --> BUF
        BUF -- "Save hotkey" --> MUX["MP4 / MKV writer"]
    end
    subgraph UI["retrace-ui.exe"]
        DASH["Dashboard"]
        CLIPS["Gallery, player,<br/>and trimmer"]
        SET["Settings"]
    end
    UI <-- "Named pipe" --> Engine
```

## Recording pipeline

1. **Capture:** The engine records one monitor through DXGI Desktop Duplication, with Windows Graphics Capture as a fallback. It restarts capture after display changes and similar interruptions.
2. **Processing:** HDR frames are tone-mapped to SDR, the mouse cursor is drawn if enabled, and the result is scaled and converted to NV12 on the GPU. On hybrid graphics systems, frames are transferred between adapters when capture and encoding use different ones.
3. **Encoding:** Retrace detects the available hardware encoders. It uses a native backend where one is available and otherwise falls back to the universal Windows Media Foundation backend.
4. **Audio:** WASAPI sources are mixed into one to six tracks and encoded as AAC.
5. **Buffering:** Encoded packets are kept in a RAM ring buffer limited by both duration and memory use.
6. **Saving:** The hotkey takes a snapshot of the buffer. A background task writes it to a temporary file, then renames it when the clip is complete.

## Recovery

If the encoder keeps rejecting frames for a second, or produces nothing for five, the engine rebuilds the capture and encoding pipeline. Compatible recording already in memory is kept. The status stays at "Recovering" until new video arrives, and the user is alerted when several attempts in a row fail.

Both processes write daily log files to `%AppData%\Retrace\logs`.

## Workspace

| Crate | Responsibility |
| :--- | :--- |
| `retrace-core` | Shared types, clocks, traits, and errors |
| `retrace-config` | Settings schema, validation, and storage |
| `retrace-buffer` | RAM ring buffer and snapshots |
| `retrace-ipc` | Communication between the engine and interface |
| `retrace-capture-win` | Screen capture, HDR conversion, and recovery |
| `retrace-encode-win` | Encoder detection, selection, and hardware backends |
| `retrace-audio-win` | Audio capture, mixing, and encoding |
| `retrace-media` | Clip writing, decoding, trimming, and thumbnails |
| `retrace-gallery` | Clip indexing, search, and metadata |
| `retrace-engine` | Background process, tray, hotkeys, and notifications |
| `retrace-ui` | Desktop interface |
