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
| Delete confirmation | `#C8463A` |

- Signal yellow marks recording held in memory and nothing else. It is never a button color.
- Red appears for errors and for the step that confirms a delete, not for the first Delete button.
- The Black and Slate surfaces change the panel colors only. Users can also change the signal color. All values are in `crates/retrace-ui/src/theme.rs`.

## Type

Archivo at regular, medium, and semibold weights. Archivo Expanded semibold is for the product name and page headings. Digits have equal width, so running counters stay still.

## Components

Shared controls are in `crates/retrace-ui/src/views/widgets.rs`.

- **Main key:** bone with dark text, one per view.
- **Key:** grey, for other actions. Both kinds have a two-pixel lower edge that moves to the top while pressed.
- **Text key:** no background, for minor actions.
- **Option group:** a recessed row in which the selected option is bone.
- **Settings row:** label and description on the left, control on the right, separated by a line. No cards.

## Motion

The flyback is a white line that runs from right to left. When a clip is saved, it crosses the memory strip from the present to the start of the clip. In the corner notification it uncovers the message and then writes the logo, which ends in the status color.

All other motion answers an action and takes less than a quarter of a second. It is in `crates/retrace-ui/src/views/motion.rs`.

- The highlight of a tab, settings section, or option moves to the new choice.
- A new page fades in. A clip opens from its thumbnail.
- Notices push the page down as they appear, and a new clip fades in at its place.
- The memory strip grows and shrinks smoothly, and the full-screen controls slide.

Nothing repeats, so an idle window draws nothing extra. Motion is off while the window is in the background and when "Animation effects" is off in the Windows settings.

## Layout

Sizes follow the window. The rules are in `crates/retrace-ui/src/layout.rs`.

- The video takes the space the controls leave and has no bars around it. Its options stand below it, or beside it where that does not make the video much smaller.
- The dashboard shows as many recent clips as fit, and the memory strip grows with the window.
- Settings stay at most 1080 pixels wide, so a label is never far from its control.
- Check changes at 920×620, 1120×740, 1920×1040, and 2560×1400, and with 21:9 and 4:3 clips.

## Notification

The corner notification has the logo in a dark cell, a title, and one line of detail, up to three for errors. It is drawn at the display's scale in `crates/retrace-engine/src/toast_art.rs`. This command plays it without Windows:

```sh
cargo run -p retrace-engine --example toast_preview -- 2 > toast.bgra
ffplay -f rawvideo -pixel_format bgra -video_size 540x132 -framerate 60 toast.bgra
```

## Sound

Three struck notes, G, D, and G: the melody goes back and returns to where it started. Quiet tape noise runs from the right to the left ear with the line on screen. `scripts/make-chime.py` makes the sound file.

## Writing

Sentence case, plain verbs, and short sentences. Buttons name what happens and how much: "Save last 60 s", "Trim to 00:15". Do not use emoji, symbols as icons, or uppercase labels.
