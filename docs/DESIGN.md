# Design

Retrace is named after the return of a CRT beam to the start of a line. The identity comes from that motion and from tape and broadcast equipment: flat panels, keys with a visible edge, and one signal color.

## Logo

Three scan bars joined by thin return strokes. The last bar is unfinished, and its yellow end marks the present moment.

| File | Use |
| :--- | :--- |
| `crates/retrace-ui/assets/mark.svg` | Mark for dark backgrounds, used in the app |
| `assets/brand/icon.svg` | Mark on its plate, source of the app icon |
| `assets/brand/retrace.ico` | Windows executables and installer |
| `crates/retrace-engine/src/brand.rs` | Same shape drawn for the tray and the corner notification |
| `docs/assets/social-preview.png` | GitHub social preview, 1280×640 |

In the tray, the end of the mark shows the status: yellow while recording, orange when something needs attention, and grey when stopped.

## Color

| Role | Value |
| :--- | :--- |
| Window | `#1F2625` |
| Panel | `#2A3332` |
| Key | `#3C4745` |
| Well (inputs, option groups, video) | `#151A19` |
| Text | `#E6E9E1` |
| Secondary text | `#A3AEA7` |
| Bone (main action, selected option) | `#D9DDD3` |
| Signal yellow | `#F2C230` |
| Error text | `#F0897D` |

- Signal yellow marks recording held in memory and nothing else. It is never a button color.
- Red appears only for errors. Deleting is not red, because it can be undone.
- The Black and Slate surfaces change the panel colors only. Users can also change the signal color. All values are in `crates/retrace-ui/src/theme.rs`.

## Type

Barlow at regular, medium, and semibold weights. It is narrow, so text is one step larger than usual: 14 pixels for descriptions and 15 for controls. Digits have equal width, so running counters stay still.

## Components

Shared controls are in `crates/retrace-ui/src/views/widgets.rs`.

- **Main key:** bone with dark text, one per view.
- **Key:** grey, for other actions. Both kinds have a two-pixel lower edge that moves to the top while pressed.
- **Text key:** no background, for minor actions.
- **Option group:** a recessed row in which the selected option is bone.
- **Settings row:** label and description on the left, control on the right, separated by a line. No cards. There is no save button: a change applies at once, and Undo stays in the top bar for a few seconds.
- **Notice:** what happened, what to do, and the key that does it. It leaves by itself once the problem is gone.
- **Progress:** a line that fills in place of the key that started the work, with Cancel next to it.
- **Selecting:** a box on each clip, shown under the pointer and on all clips once one is selected. The bar for selected clips has the actions.

Deleting does not ask first. The clip disappears at once, and Undo stays in the top bar for 8 seconds while its line runs out.

Frequent actions on the Clips page have a key. The tooltip of the button names it, and the settings list all of them.

## Motion

The flyback is a white line that runs from right to left. When a clip is saved, it crosses the memory strip from the present to the start of the clip. In the corner notification it uncovers the message and then writes the logo, which ends in the status color.

All other motion answers an action, starts fast, and comes to rest slowly within 0.4 seconds. It is in `crates/retrace-ui/src/views/motion.rs`.

- A page comes from the side of its tab, and a settings section from above or below, as in the list.
- The highlight of a tab, section, option, or clip moves to the new choice and stretches on its way.
- A clip's thumbnail grows into the player from where it was clicked. Full screen grows from the page.
- Clips move to their new places when others are added, deleted, or sorted.
- The bar for selected clips comes up from the bottom, and the way back after deleting comes down from the top.
- Notices push the page down as they appear and let it back up as they leave.
- The mouse wheel moves pages and lists smoothly (`views/scroll.rs`). Touchpads already do.
- A thumbnail comes closer under the pointer. A click on the video shows whether it plays.

The marks on the memory strip are the only motion that repeats. They move away from the present together with the recording, at 30 frames a second. All motion is off while the window is in the background, so a game never pays for it, and when "Animation effects" is off in the Windows settings.

Do not ask the disk for anything while rendering. A frame takes 1 to 3 milliseconds on the processor in a release build, with 3,000 clips in the grid at 1920×1040. Keep it under 4, so that 240 Hz displays get every frame.

## Layout

Sizes follow the window. The rules are in `crates/retrace-ui/src/layout.rs`.

- The video takes the space the controls leave and has no bars around it. Its options stand below it, or beside it where that does not make the video much smaller.
- The dashboard shows as many recent clips as fit, and the memory strip grows with the window.
- The Clips page opens with the grid, or with the list if the user chose it in the settings.
- Clips on the Clips page are grouped by day while they are sorted by date, and the heading of the day stays at the top. Only the clips on screen are built, so thousands of clips cost no more than a few.
- Settings stay at most 1080 pixels wide, so a label is never far from its control.
- Check changes at 920×620, 1120×740, 1920×1040, and 2560×1400, and with 21:9 and 4:3 clips.

## Setup

The installer opens a window of its own with the mark beside one main key. While Retrace is being installed, the mark is drawn stroke by stroke, and its yellow end appears last. Cancelling and uninstalling take the strokes back.

**Install** uses the recommended answers. **Choose my settings** asks on three pages: what to record, where clips go, and how Retrace runs. Every question has an answer already, and settings of an earlier installation are kept as the answers. The microphone is off unless the user turns it on.

The first window of the app then asks for one thing, a test clip. The memory strip above it is already recording. If another program has the shortcut, it can be changed there. The settings can open the page again.

## Notification

The corner notification has the logo in a dark cell, a title, and one line of detail, up to three for errors. It is drawn at the display's scale in `crates/retrace-engine/src/toast_art.rs`. This command plays it without Windows:

```sh
cargo run -p retrace-engine --example toast_preview -- 2 > toast.bgra
ffplay -f rawvideo -pixel_format bgra -video_size 540x132 -framerate 60 toast.bgra
```

## Sound

Three struck notes, G, D, and G: the melody goes back and returns to where it started. Quiet tape noise runs from the right to the left ear with the line on screen. When something goes wrong, two lower notes on the same bars fall and do not return, so a player who cannot see the notification still knows. `scripts/make-chime.py` makes both files.

## Writing

Sentence case, plain verbs, and short sentences. Buttons name what happens and how much: "Save last 60 s", "Trim to 00:15". Do not use emoji, symbols as icons, or uppercase labels.

A message about a problem says what to do about it. Technical details go to the log.

Text is in English and Turkish. The Turkish text speaks to the user informally and is written for its place, not translated word for word. Check both at 920×620, because Turkish labels are often longer.
