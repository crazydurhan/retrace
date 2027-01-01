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

1. **Capture:** The engine records one monitor through DXGI Desktop Duplication, with Windows Graphics Capture as a fallback. While the chosen monitor is not connected, it records the primary one.
2. **Processing:** HDR frames are tone-mapped to SDR, the mouse cursor is drawn if enabled, and the result is scaled and converted to NV12 on the GPU. The recording keeps its size when a game lowers the screen resolution, and a screen of another shape is centered on black. On hybrid graphics systems, frames are transferred between adapters when capture and encoding use different ones.
3. **Encoding:** Retrace detects the available hardware encoders. It uses a native backend where one is available and otherwise falls back to the universal Windows Media Foundation backend.
4. **Audio:** WASAPI sources are mixed into one to six tracks and encoded as AAC.
5. **Buffering:** Encoded packets are kept in a RAM ring buffer limited by both duration and memory use. A pause of more than five seconds, such as a locked screen or sleep, is cut out.
6. **Saving:** The hotkey takes a snapshot of the buffer. A background task writes it to a temporary file, then renames it when the clip is complete. Clips are written one at a time. If the chosen folder cannot be written to, the clip goes to `Videos\Retrace` or, failing that, to `Retrace Clips` in the user folder.

## Idle load

The engine runs all day, so a thread that has nothing to do sleeps until something happens. No thread looks for clicks, shortcuts, or crashes on a timer. The sound mixer wakes once per block, 47 times a second. A missing microphone is tried less and less often, and at once when Windows reports a new device. Encoders are probed once per set of GPUs. `.\dev -Measure` shows what a running Retrace uses.

## Recovery

If the encoder keeps rejecting frames for a second, does not answer for two, or produces nothing for five, the engine rebuilds the capture and encoding pipeline. Compatible recording already in memory is kept. The status stays at "Recovering" until new video arrives.

After a display change, only the capture is opened again. While Windows is locked or shows a UAC prompt, no program may record the screen, so the engine does not try. It asks Windows twice a second whether the screen is available, which costs next to nothing.

Sound is kept apart from the video (`sound_keeper.rs`). When it fails, or when its settings change, only the sound is opened again, and the video goes on.

The user is told when nothing could be recorded for ten seconds or several attempts in a row have failed, and again when recording is back. The same goes for sound, and for a change to the primary monitor and back. Time with a locked screen does not count.

### After a crash

When the engine crashes, for example inside a graphics driver, it starts a new engine before it ends (`crash_restart.rs`). No second program watches it. The new engine waits for the old one to be gone, records again if the old one did, and tells the user. The log names the file that crashed. An engine that crashes within its first minute is not started again. A muted microphone stays muted, after an update too.

At start, the engine checks `gallery.db`. A damaged one is renamed to `gallery.db.damaged`, and the list is built again from the clip files, which are never changed. None of those clips is deleted automatically afterwards. The engine also removes `.retrace.tmp` files older than an hour from the clips folder.

Both processes write daily log files to `%AppData%\Retrace\logs`.

## Settings and language

The interface writes the settings file as soon as something changes, then tells the engine to load it. A value that is not valid is left out and explained, and the other changes are still saved. If the engine cannot use the file when it starts, it runs with the defaults, keeps a copy as `config.toml.bak`, and tells the user.

Every text for the user is written next to its Turkish translation, with `tr("Undo", "Geri al")` or the `tr!` macro for text with values. The language comes from Windows unless the user chooses one. Logs are always in English, so that they can be read in a report.

## Trimming

The interface trims in the background and writes to a temporary file, which gets its name when it is complete. Cancelling deletes it. Closing the window during a trim keeps it open until the clip is complete, unless the user discards the clip.

A copy for Discord is an H.264 MP4 with one audio track. Its length decides the bit rate, and the bit rate decides how far the picture and frame rate are reduced (`fit.rs`). A file that is still too large is made again with a lower rate.

Joining clips encodes them again as one MP4, because they can differ in codec, size, and frame rate. The most detailed clip decides the size of the picture, and clips of another shape get black edges. All audio tracks of a clip are mixed into one (`join.rs`).

A name that the user gives a clip is the name of its file. The gallery changes its entry and the file in one step, so the clip stays the same one and keeps its marks.

## Sharing by link

The interface uploads a clip to the user's own Google Drive (`drive/`). The link opens a page of ours, a Cloudflare Worker (`web/player`), which tells Discord that there is a video and plays it in the browser. Videos do not pass through the Worker: it sends Discord on to the file in Drive, and browsers use the Drive API with a key that works only on that page (the secret `KEY`). Google sometimes refuses this, because it takes the viewer for a robot; the page then shows Drive's own player. Our player (`player.mjs`) follows the rules of the app in `DESIGN.md`. It shows only videos with the property `retrace`, which Retrace sets when it uploads, so that nobody uses it for other files. The Worker also serves the home page and the privacy policy that Google asks for (`texts.mjs`). It is published by hand with `npx wrangler deploy`.

The user signs in with their browser, which brings a code to a port on `127.0.0.1` (`login.rs`). Retrace asks only for `drive.file`, the access to files that it created. The token that keeps the connection is in `google-drive.bin`, encrypted by Windows for that user.

What goes up is a copy of the marked part, as H.264 and below the size in the setting `sharing.max_mb`, because browsers and Discord do not play everything that Retrace records (`copy.rs`). A file that already fits is uploaded as it is. If the setting is lossless, the video is only copied into an MP4 that begins with its index, because browsers wait long for the recorded ones. The copy is deleted afterwards.

A clip goes up in pieces. After a lost connection, Google says how much has arrived and the upload goes on from there. Then the clip is shared with anyone who has the link. Closing the window during an upload keeps it open until the upload is done, unless the user stops it.

Google gives desktop apps a client secret. The build reads it from `RETRACE_GOOGLE_CLIENT_SECRET`, and without it there is no sharing by link in the interface.

## Installation

A double click on the installer opens a window of Retrace in place of the pages of Inno Setup. A small card stands in for it until it is unpacked. The installer unpacks `retrace-ui.exe` to a temporary folder, runs it as `retrace-setup.exe --setup`, and waits. The window runs the same installer again without pages. That one installs the files and writes each step to a report file, from which the window draws the progress and any problem. Then the window opens the app and closes. The first time, the answers are written to the settings file before the installation, because the engine starts at its end. Starting with Windows and the desktop icon are tasks of the installer.

If the window ends with an error or does not appear within 20 seconds, the installer shows its own pages. `/CLASSIC=1` asks for them directly. Silent runs, such as updates, never open the window. If the window ends while files are being copied, the installer waits for that and opens the app itself.

Only the first installation can be cancelled, as an update cannot bring the old files back. Inno Setup does not stop halfway in a silent run, so it skips the remaining files and uninstalls the rest. The installer keeps its own log in `installer.log` next to the other logs, and the window offers it when something went wrong.

Windows removes Retrace through the same kind of window. The uninstaller copies `retrace-ui.exe` to a temporary folder, runs it with `--uninstall`, and waits for the answer. Clips are never deleted, and the settings only on request. `unins000.exe` without arguments asks in the windows of Inno Setup.

## Updates

The window asks GitHub for the newest release and downloads its installer in the background. Each release has a short description with the version, size, and checksum of the installer. It is signed with a private key, either in the release workflow or before it by `installer/sign-update.sh`, and `installer/update-key.pub` is the other half, built into the app. An installer that does not fit a signed description of the offered version is deleted. The file is checked again right before it runs.

The installer closes Retrace, waits for a clip that is being saved, and starts again what ran before, also when the installation failed. The user starts it from the window. If they want updates installed by themselves, the engine has `retrace-ui --install-update` do it when it starts or quits, so no recording is lost. That is tried once per download. Before the installer changes a file, it checks the free space and that every file can be replaced. The window notes the version in `installing.txt` next to the download, and the next window tells from it whether the update worked.

## Workspace

| Crate | Responsibility |
| :--- | :--- |
| `retrace-core` | Shared types, clocks, traits, errors, and translation |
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
