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

The one animation is the flyback: when a clip is saved, a white line runs across the memory strip from the present to the start of the clip. It follows the system setting for reduced motion.

## Writing

Sentence case, plain verbs, and short sentences. Buttons name what happens and how much: "Save last 60 s", "Trim to 00:15". Do not use emoji, symbols as icons, or uppercase labels.
