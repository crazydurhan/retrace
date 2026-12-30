//! Cross-platform global hotkey chord parser and Windows anti-cheat-safe hotkey listener.
//!
//! On Windows (`#[cfg(windows)]`), `GlobalHotkeyService` runs a dedicated Medium-Integrity
//! message-only window (`HWND_MESSAGE`) using Win32 `RegisterHotKey` (zero DLL injection,
//! zero `WH_KEYBOARD_LL` hooks), explicitly detects `ERROR_HOTKEY_ALREADY_REGISTERED` to emit
//! [`HotkeyEvent::Conflict`], and optionally listens to `WM_INPUT` Raw Input (`RIDEV_INPUTSINK`)
//! as a fallback.

use std::fmt;

use retrace_core::RetraceError;

/// Logical engine action bound to a global hotkey.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyAction {
    /// Save the active replay ring buffer to disk.
    SaveReplay,
    /// Save only the given number of seconds.
    SaveLast(u32),
    /// Toggle background capture and replay buffering on/off.
    ToggleBuffer,
    /// Toggle microphone mute state.
    ToggleMicMute,
    /// Mark the present moment in the recording of a match.
    MarkMoment,
}

impl fmt::Display for HotkeyAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SaveReplay => write!(f, "save_replay"),
            Self::SaveLast(secs) => write!(f, "save_last_{secs}"),
            Self::ToggleBuffer => write!(f, "toggle_buffer"),
            Self::ToggleMicMute => write!(f, "toggle_mic_mute"),
            Self::MarkMoment => write!(f, "mark_moment"),
        }
    }
}

/// Modifier key mask for a [`HotkeyChord`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HotkeyModifiers {
    /// Alt (`MOD_ALT`) modifier.
    pub alt: bool,
    /// Control (`MOD_CONTROL`) modifier.
    pub ctrl: bool,
    /// Shift (`MOD_SHIFT`) modifier.
    pub shift: bool,
    /// Windows / Super (`MOD_WIN`) modifier.
    pub win: bool,
}

impl HotkeyModifiers {
    /// Returns `true` if no modifier keys are set.
    #[inline]
    pub const fn is_empty(self) -> bool {
        !self.alt && !self.ctrl && !self.shift && !self.win
    }
}

/// Primary (non-modifier) key in a parsed [`HotkeyChord`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyKey {
    /// Function key `F1`..=`F24`.
    Function(u8),
    /// Uppercase ASCII letter `'A'`..=`'Z'`.
    Letter(char),
    /// Top-row digit `'0'`..=`'9'`.
    Digit(u8),
    /// Numpad digit `0`..=`9`.
    Numpad(u8),
    /// Named special or punctuation key (e.g. `"PrintScreen"`, `"Space"`, `"Insert"`).
    Named(&'static str),
}

/// Parsed, validated global hotkey chord with canonical Win32 Virtual-Key code (`VK_*`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeyChord {
    /// Required modifier flags.
    pub modifiers: HotkeyModifiers,
    /// Primary key identifier.
    pub key: HotkeyKey,
    /// Standard Windows Virtual-Key code (`VK_*`).
    pub vk_code: u32,
    /// Original trimmed hotkey string as configured.
    pub raw: String,
}

impl fmt::Display for HotkeyChord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.raw)
    }
}

/// Asynchronous event emitted by the global hotkey service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// User pressed the bound hotkey chord for `action`.
    Triggered(HotkeyAction),
    /// OS rejected global hotkey registration (e.g. `ERROR_HOTKEY_ALREADY_REGISTERED`).
    Conflict {
        /// Action whose hotkey registration conflicted.
        action: HotkeyAction,
        /// Configured hotkey chord string (e.g. `"Alt+F10"`).
        hotkey: String,
        /// Human-readable diagnostic reason.
        reason: String,
    },
}

/// Parses a human-readable hotkey chord string (such as `"Alt+F10"`, `"Ctrl+Shift+F9"`, or
/// `"Win+Alt+S"`) into a [`HotkeyChord`].
///
/// Rejects empty strings, empty `+`-delimited tokens, modifier-only chords, duplicate primary
/// keys, and unrecognized key names.
pub fn parse_hotkey_chord(input: &str) -> Result<HotkeyChord, RetraceError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(RetraceError::InvalidArgument(
            "hotkey chord must not be empty".to_string(),
        ));
    }

    let mut modifiers = HotkeyModifiers::default();
    let mut primary: Option<(HotkeyKey, u32)> = None;

    for raw_token in trimmed.split('+') {
        let token = raw_token.trim();
        if token.is_empty() {
            return Err(RetraceError::InvalidArgument(format!(
                "hotkey chord '{input}' contains an empty token"
            )));
        }

        let upper = token.to_ascii_uppercase();
        match upper.as_str() {
            "ALT" => modifiers.alt = true,
            "CTRL" | "CONTROL" => modifiers.ctrl = true,
            "SHIFT" => modifiers.shift = true,
            "WIN" | "SUPER" | "META" => modifiers.win = true,
            _ => {
                if primary.is_some() {
                    return Err(RetraceError::InvalidArgument(format!(
                        "hotkey chord '{input}' specifies more than one primary key"
                    )));
                }
                primary = Some(parse_primary_key(&upper, input)?);
            }
        }
    }

    let Some((key, vk_code)) = primary else {
        return Err(RetraceError::InvalidArgument(format!(
            "hotkey chord '{input}' must include a non-modifier primary key"
        )));
    };

    Ok(HotkeyChord {
        modifiers,
        key,
        vk_code,
        raw: trimmed.to_string(),
    })
}

fn parse_primary_key(upper: &str, original: &str) -> Result<(HotkeyKey, u32), RetraceError> {
    // Function keys F1..=F24 -> VK_F1 (0x70) ..= VK_F24 (0x87).
    if let Some(num_str) = upper.strip_prefix('F')
        && !num_str.is_empty()
        && num_str.bytes().all(|b| b.is_ascii_digit())
    {
        let num = num_str.parse::<u8>().map_err(|_| {
            RetraceError::InvalidArgument(format!(
                "invalid function key '{upper}' in hotkey '{original}'"
            ))
        })?;
        if (1..=24).contains(&num) {
            return Ok((HotkeyKey::Function(num), 0x6F + u32::from(num)));
        }
        return Err(RetraceError::InvalidArgument(format!(
            "function key '{upper}' out of supported range F1..=F24 in hotkey '{original}'"
        )));
    }

    // Numpad digits NUM0..=NUM9 or NUMPAD0..=NUMPAD9 -> VK_NUMPAD0 (0x60) ..= VK_NUMPAD9 (0x69).
    if let Some(num_str) = upper
        .strip_prefix("NUMPAD")
        .or_else(|| upper.strip_prefix("NUM"))
        && num_str.len() == 1
        && let Some(d) = num_str.chars().next().and_then(|c| c.to_digit(10))
    {
        return Ok((HotkeyKey::Numpad(d as u8), 0x60 + d));
    }

    // Single ASCII letter or digit.
    if upper.len() == 1 {
        let ch = upper.chars().next().expect("len == 1");
        if ch.is_ascii_uppercase() {
            return Ok((HotkeyKey::Letter(ch), ch as u32));
        }
        if ch.is_ascii_digit() {
            let d = (ch as u8) - b'0';
            return Ok((HotkeyKey::Digit(d), ch as u32));
        }
    }

    let named = match upper {
        "SPACE" => ("Space", 0x20),
        "ENTER" | "RETURN" => ("Enter", 0x0D),
        "TAB" => ("Tab", 0x09),
        "ESC" | "ESCAPE" => ("Escape", 0x1B),
        "BACKSPACE" | "BKSP" => ("Backspace", 0x08),
        "INSERT" | "INS" => ("Insert", 0x2D),
        "DELETE" | "DEL" => ("Delete", 0x2E),
        "HOME" => ("Home", 0x24),
        "END" => ("End", 0x23),
        "PAGEUP" | "PGUP" => ("PageUp", 0x21),
        "PAGEDOWN" | "PGDN" => ("PageDown", 0x22),
        "UP" => ("Up", 0x26),
        "DOWN" => ("Down", 0x28),
        "LEFT" => ("Left", 0x25),
        "RIGHT" => ("Right", 0x27),
        "PRINTSCREEN" | "PRTSC" | "SNAPSHOT" => ("PrintScreen", 0x2C),
        "SCROLLLOCK" | "SCRLK" => ("ScrollLock", 0x91),
        "PAUSE" => ("Pause", 0x13),
        "MINUS" | "-" => ("Minus", 0xBD),
        "EQUAL" | "EQUALS" | "=" => ("Equal", 0xBB),
        "BRACKETLEFT" | "[" => ("BracketLeft", 0xDB),
        "BRACKETRIGHT" | "]" => ("BracketRight", 0xDD),
        "BACKSLASH" | "\\" => ("Backslash", 0xDC),
        "SEMICOLON" | ";" => ("Semicolon", 0xBA),
        "QUOTE" | "APOSTROPHE" | "'" => ("Quote", 0xDE),
        "COMMA" | "," => ("Comma", 0xBC),
        "PERIOD" | "." => ("Period", 0xBE),
        "SLASH" | "/" => ("Slash", 0xBF),
        "GRAVE" | "BACKQUOTE" | "`" | "~" => ("Grave", 0xC0),
        "NUMPADADD" | "ADD" => ("NumpadAdd", 0x6B),
        "NUMPADSUBTRACT" | "SUBTRACT" => ("NumpadSubtract", 0x6D),
        "NUMPADMULTIPLY" | "MULTIPLY" => ("NumpadMultiply", 0x6A),
        "NUMPADDIVIDE" | "DIVIDE" => ("NumpadDivide", 0x6F),
        "NUMPADDECIMAL" | "DECIMAL" => ("NumpadDecimal", 0x6E),
        _ => {
            return Err(RetraceError::InvalidArgument(format!(
                "unrecognized key '{upper}' in hotkey '{original}'"
            )));
        }
    };

    Ok((HotkeyKey::Named(named.0), named.1))
}

impl HotkeyChord {
    /// How many more modifiers are held than the chord needs, or `None` if this key press does
    /// not mean the chord. People hold Shift or Ctrl to run or crouch while they save a clip.
    fn extra_modifiers(&self, held: HotkeyModifiers) -> Option<usize> {
        let need = self.modifiers;
        if (need.ctrl && !held.ctrl) || (need.shift && !held.shift) {
            return None;
        }
        // Alt and the Windows key make another shortcut out of most keys, such as Alt+F4.
        if need.alt != held.alt || need.win != held.win {
            return None;
        }
        // So does Ctrl with a key that types, and AltGr looks like Ctrl+Alt.
        let types = !matches!(self.key, HotkeyKey::Function(_) | HotkeyKey::Numpad(_));
        let extra_ctrl = held.ctrl && !need.ctrl;
        if extra_ctrl && types {
            return None;
        }
        Some(usize::from(extra_ctrl) + usize::from(held.shift && !need.shift))
    }
}

/// Index of the chord that a press of `vk_code` means. An exact match wins.
pub fn find_chord<'a>(
    chords: impl IntoIterator<Item = &'a HotkeyChord>,
    vk_code: u32,
    held: HotkeyModifiers,
) -> Option<usize> {
    chords
        .into_iter()
        .enumerate()
        .filter(|(_, chord)| chord.vk_code == vk_code)
        .filter_map(|(index, chord)| Some((chord.extra_modifiers(held)?, index)))
        .min()
        .map(|(_, index)| index)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Which of `chords` the press of `pressed` means.
    fn meant<'a>(chords: &[&'a str], pressed: &str) -> Option<&'a str> {
        let parsed: Vec<_> = chords
            .iter()
            .map(|chord| parse_hotkey_chord(chord).unwrap())
            .collect();
        let pressed = parse_hotkey_chord(pressed).unwrap();
        find_chord(&parsed, pressed.vk_code, pressed.modifiers).map(|index| chords[index])
    }

    #[test]
    fn a_shortcut_works_while_running_or_crouching() {
        let save = "Ctrl+Alt+R";
        assert_eq!(meant(&[save], "Ctrl+Alt+R"), Some(save));
        assert_eq!(meant(&[save], "Ctrl+Alt+Shift+R"), Some(save));
        assert_eq!(meant(&["F9"], "Ctrl+Shift+F9"), Some("F9"));
        assert_eq!(meant(&["Alt+F10"], "Ctrl+Alt+F10"), Some("Alt+F10"));
    }

    #[test]
    fn an_exact_match_wins() {
        let chords = ["F9", "Shift+F9", "Ctrl+Shift+F9"];
        for chord in chords {
            assert_eq!(meant(&chords, chord), Some(chord));
        }
        assert_eq!(
            meant(&["F9", "Shift+F9"], "Ctrl+Shift+F9"),
            Some("Shift+F9")
        );
    }

    #[test]
    fn other_shortcuts_and_typing_save_no_clip() {
        assert_eq!(meant(&["Ctrl+Alt+R"], "Ctrl+R"), None);
        assert_eq!(meant(&["Ctrl+Alt+R"], "Ctrl+Alt+T"), None);
        assert_eq!(meant(&["F4"], "Alt+F4"), None);
        assert_eq!(meant(&["F4"], "Win+F4"), None);
        assert_eq!(meant(&["S"], "Ctrl+S"), None);
        // AltGr+Q types @ on a Turkish keyboard.
        assert_eq!(meant(&["Alt+Q"], "Ctrl+Alt+Q"), None);
    }
}

#[cfg(windows)]
mod win_impl {
    use std::collections::{HashMap, HashSet};
    use std::ffi::OsStr;
    use std::mem::{offset_of, size_of};
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, mpsc as std_mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use retrace_config::HotkeyConfig;
    use retrace_core::{RetraceError, tr};
    use tokio::sync::mpsc;
    use windows::Win32::Foundation::{
        ERROR_HOTKEY_ALREADY_REGISTERED, GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
        MOD_WIN, RegisterHotKey, UnregisterHotKey, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::Input::{
        GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RAWKEYBOARD,
        RID_INPUT, RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEKEYBOARD, RegisterRawInputDevices,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA,
        GetMessageW, GetWindowLongPtrW, HWND_MESSAGE, MSG, PostMessageW, PostQuitMessage,
        RegisterClassExW, SetWindowLongPtrW, TranslateMessage, UnregisterClassW, WINDOW_EX_STYLE,
        WINDOW_STYLE, WM_DESTROY, WM_HOTKEY, WM_INPUT, WM_USER, WNDCLASSEXW,
    };
    use windows::core::PCWSTR;

    use super::{
        HotkeyAction, HotkeyChord, HotkeyEvent, HotkeyModifiers, find_chord, parse_hotkey_chord,
    };

    static HOTKEY_CLASS_SEQ: AtomicU64 = AtomicU64::new(0);

    const HOTKEY_ID_SAVE_REPLAY: i32 = 1;
    const HOTKEY_ID_TOGGLE_BUFFER: i32 = 2;
    const HOTKEY_ID_TOGGLE_MIC_MUTE: i32 = 3;
    const HOTKEY_ID_MARK_MOMENT: i32 = 4;
    /// IDs of the `save_last` hotkeys start here.
    const HOTKEY_ID_SAVE_LAST: i32 = 100;

    const WM_APP_RELOAD: u32 = WM_USER + 101;
    const WM_APP_QUIT: u32 = WM_USER + 102;

    /// Win32 Raw Input keyboard `RI_KEY_BREAK` flag indicating key release.
    const RI_KEY_BREAK_FLAG: u16 = 0x0001;

    /// Minimum interval between triggers of the same action to prevent double-firing when
    /// both `RegisterHotKey` and `WM_INPUT` raw-input fallback observe the same keypress.
    const TRIGGER_DEBOUNCE: Duration = Duration::from_millis(250);

    #[derive(Debug, Clone)]
    struct BoundHotkey {
        id: i32,
        action: HotkeyAction,
        chord: HotkeyChord,
        registered_with_os: bool,
    }

    struct HotkeyWindowState {
        pending_config: Arc<Mutex<HotkeyConfig>>,
        event_tx: mpsc::UnboundedSender<HotkeyEvent>,
        bindings: Vec<BoundHotkey>,
        raw_input_enabled: bool,
        raw_input_registered: bool,
        pressed_vkeys: HashSet<u32>,
        last_triggered: HashMap<HotkeyAction, Instant>,
    }

    impl HotkeyWindowState {
        fn apply_config(&mut self, hwnd: HWND) {
            self.unregister_all(hwnd);

            let cfg = self
                .pending_config
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();

            self.raw_input_enabled = cfg.use_raw_input_fallback;

            let mut entries: Vec<(i32, HotkeyAction, Option<&str>)> = vec![
                (
                    HOTKEY_ID_SAVE_REPLAY,
                    HotkeyAction::SaveReplay,
                    Some(cfg.save_replay.as_str()),
                ),
                (
                    HOTKEY_ID_TOGGLE_BUFFER,
                    HotkeyAction::ToggleBuffer,
                    cfg.toggle_buffer.as_deref(),
                ),
                (
                    HOTKEY_ID_TOGGLE_MIC_MUTE,
                    HotkeyAction::ToggleMicMute,
                    cfg.toggle_mic_mute.as_deref(),
                ),
                (
                    HOTKEY_ID_MARK_MOMENT,
                    HotkeyAction::MarkMoment,
                    Some(cfg.mark_moment.as_str()),
                ),
            ];
            entries.extend(
                (HOTKEY_ID_SAVE_LAST..)
                    .zip(&cfg.save_last)
                    .map(|(id, entry)| {
                        (
                            id,
                            HotkeyAction::SaveLast(entry.secs),
                            Some(entry.hotkey.as_str()),
                        )
                    }),
            );

            for (id, action, maybe_raw) in entries {
                let Some(raw) = maybe_raw.map(str::trim).filter(|s| !s.is_empty()) else {
                    continue;
                };

                let chord = match parse_hotkey_chord(raw) {
                    Ok(c) => c,
                    Err(err) => {
                        let reason = format!("invalid hotkey syntax: {err}");
                        tracing::warn!(%action, hotkey = raw, reason, "skipping invalid hotkey");
                        let _ = self.event_tx.send(HotkeyEvent::Conflict {
                            action,
                            hotkey: raw.to_string(),
                            reason,
                        });
                        continue;
                    }
                };

                let mods = to_win32_modifiers(chord.modifiers) | MOD_NOREPEAT;
                let reg_res = unsafe { RegisterHotKey(Some(hwnd), id, mods, chord.vk_code) };
                match reg_res {
                    Ok(()) => {
                        tracing::info!(%action, hotkey = %chord, "registered global hotkey");
                        self.bindings.push(BoundHotkey {
                            id,
                            action,
                            chord,
                            registered_with_os: true,
                        });
                    }
                    Err(err) => {
                        let last_err = unsafe { GetLastError() };
                        let is_conflict = last_err == ERROR_HOTKEY_ALREADY_REGISTERED
                            || err.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult();
                        let reason = if is_conflict {
                            "ERROR_HOTKEY_ALREADY_REGISTERED (already registered by another application)".to_string()
                        } else {
                            format!("RegisterHotKey failed: {err}")
                        };
                        tracing::warn!(
                            %action,
                            hotkey = %chord,
                            reason,
                            raw_input_fallback = self.raw_input_enabled,
                            "global hotkey registration conflict detected"
                        );
                        let _ = self.event_tx.send(HotkeyEvent::Conflict {
                            action,
                            hotkey: chord.raw.clone(),
                            reason,
                        });
                        // Retain binding so optional WM_INPUT raw-input fallback can still service it.
                        self.bindings.push(BoundHotkey {
                            id,
                            action,
                            chord,
                            registered_with_os: false,
                        });
                    }
                }
            }

            if self.raw_input_enabled && !self.raw_input_registered {
                self.raw_input_registered = register_keyboard_raw_input(hwnd);
            } else if !self.raw_input_enabled && self.raw_input_registered {
                unregister_keyboard_raw_input();
                self.raw_input_registered = false;
            }
        }

        fn unregister_all(&mut self, hwnd: HWND) {
            for binding in self.bindings.drain(..) {
                if binding.registered_with_os {
                    unsafe {
                        let _ = UnregisterHotKey(Some(hwnd), binding.id);
                    }
                }
            }
            self.pressed_vkeys.clear();
        }

        fn cleanup_on_destroy(&mut self, hwnd: HWND) {
            self.unregister_all(hwnd);
            if self.raw_input_registered {
                unregister_keyboard_raw_input();
                self.raw_input_registered = false;
            }
        }

        fn emit_debounced(&mut self, action: HotkeyAction) {
            let now = Instant::now();
            if let Some(prev) = self.last_triggered.get(&action)
                && now.duration_since(*prev) < TRIGGER_DEBOUNCE
            {
                return;
            }
            self.last_triggered.insert(action, now);
            let _ = self.event_tx.send(HotkeyEvent::Triggered(action));
        }

        fn handle_wm_hotkey(&mut self, id: i32) {
            if let Some(action) = self.bindings.iter().find(|b| b.id == id).map(|b| b.action) {
                self.emit_debounced(action);
            }
        }

        fn handle_wm_input(&mut self, lparam: LPARAM) {
            if !self.raw_input_enabled || self.bindings.is_empty() {
                return;
            }

            let hraw = HRAWINPUT(lparam.0 as *mut core::ffi::c_void);
            let mut size: u32 = 0;
            let header_size = size_of::<RAWINPUTHEADER>() as u32;
            let rc = unsafe { GetRawInputData(hraw, RID_INPUT, None, &mut size, header_size) };
            let min_kb_bytes = offset_of!(RAWINPUT, data) + size_of::<RAWKEYBOARD>();
            if rc != 0 || (size as usize) < min_kb_bytes {
                return;
            }

            let mut buf = vec![0u8; size as usize];
            let read = unsafe {
                GetRawInputData(
                    hraw,
                    RID_INPUT,
                    Some(buf.as_mut_ptr().cast()),
                    &mut size,
                    header_size,
                )
            };
            if read == u32::MAX || (read as usize) < min_kb_bytes {
                return;
            }

            // Read header + RAWKEYBOARD explicitly rather than requiring full size_of::<RAWINPUT>()
            // (which is larger due to RAWMOUSE on x64 and would otherwise reject 40-byte keyboard packets).
            let header: RAWINPUTHEADER = unsafe { std::ptr::read_unaligned(buf.as_ptr().cast()) };
            if header.dwType != RIM_TYPEKEYBOARD.0 {
                return;
            }

            let kb: RAWKEYBOARD = unsafe {
                std::ptr::read_unaligned(buf.as_ptr().add(offset_of!(RAWINPUT, data)).cast())
            };
            let vkey = u32::from(kb.VKey);
            let is_key_up = (kb.Flags & RI_KEY_BREAK_FLAG) != 0;

            if is_key_up {
                self.pressed_vkeys.remove(&vkey);
                return;
            }

            // Edge-trigger: ignore auto-repeat keydown messages while key remains held.
            if !self.pressed_vkeys.insert(vkey) {
                return;
            }

            let current_mods = current_async_modifiers();
            let chords = self.bindings.iter().map(|b| &b.chord);
            let matched_action =
                find_chord(chords, vkey, current_mods).map(|index| self.bindings[index].action);

            if let Some(action) = matched_action {
                self.emit_debounced(action);
            }
        }
    }

    fn to_win32_modifiers(mods: HotkeyModifiers) -> HOT_KEY_MODIFIERS {
        let mut out = HOT_KEY_MODIFIERS(0);
        if mods.alt {
            out |= MOD_ALT;
        }
        if mods.ctrl {
            out |= MOD_CONTROL;
        }
        if mods.shift {
            out |= MOD_SHIFT;
        }
        if mods.win {
            out |= MOD_WIN;
        }
        out
    }

    fn current_async_modifiers() -> HotkeyModifiers {
        let is_down = |vk: u16| unsafe { (GetAsyncKeyState(i32::from(vk)) as u16 & 0x8000) != 0 };
        HotkeyModifiers {
            alt: is_down(VK_MENU.0),
            ctrl: is_down(VK_CONTROL.0),
            shift: is_down(VK_SHIFT.0),
            win: is_down(VK_LWIN.0) || is_down(VK_RWIN.0),
        }
    }

    fn register_keyboard_raw_input(hwnd: HWND) -> bool {
        let device = RAWINPUTDEVICE {
            usUsagePage: 0x01, // HID_USAGE_PAGE_GENERIC
            usUsage: 0x06,     // HID_USAGE_GENERIC_KEYBOARD
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: hwnd,
        };
        if let Err(err) =
            unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) }
        {
            tracing::warn!(
                error = %err,
                "RegisterRawInputDevices(RIDEV_INPUTSINK) failed; continuing with RegisterHotKey only"
            );
            false
        } else {
            true
        }
    }

    fn unregister_keyboard_raw_input() {
        let device = RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x06,
            dwFlags: RIDEV_REMOVE,
            hwndTarget: HWND::default(),
        };
        unsafe {
            let _ = RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32);
        }
    }

    fn wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    unsafe extern "system" fn hotkey_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_HOTKEY => {
                let ptr =
                    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut HotkeyWindowState;
                if !ptr.is_null() {
                    unsafe { (*ptr).handle_wm_hotkey(wparam.0 as i32) };
                }
                LRESULT(0)
            }
            WM_INPUT => {
                let ptr =
                    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut HotkeyWindowState;
                if !ptr.is_null() {
                    unsafe { (*ptr).handle_wm_input(lparam) };
                }
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_APP_RELOAD => {
                let ptr =
                    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut HotkeyWindowState;
                if !ptr.is_null() {
                    unsafe { (*ptr).apply_config(hwnd) };
                }
                LRESULT(0)
            }
            WM_APP_QUIT => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                let ptr =
                    unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut HotkeyWindowState;
                if !ptr.is_null() {
                    unsafe {
                        (*ptr).cleanup_on_destroy(hwnd);
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                        drop(Box::from_raw(ptr));
                    }
                }
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    /// Windows Medium-Integrity global hotkey listener backed by a dedicated `HWND_MESSAGE`
    /// thread using `RegisterHotKey` with optional `WM_INPUT` (`RIDEV_INPUTSINK`) fallback.
    pub struct GlobalHotkeyService {
        hwnd_raw: usize,
        pending_config: Arc<Mutex<HotkeyConfig>>,
        thread: Option<JoinHandle<()>>,
    }

    impl GlobalHotkeyService {
        /// Starts the background Win32 hotkey message-only window thread and registers the
        /// hotkeys specified in `cfg`.
        pub fn start(
            cfg: &HotkeyConfig,
        ) -> Result<(Self, mpsc::UnboundedReceiver<HotkeyEvent>), RetraceError> {
            let (event_tx, event_rx) = mpsc::unbounded_channel();
            let pending_config = Arc::new(Mutex::new(cfg.clone()));
            let thread_cfg = Arc::clone(&pending_config);
            let (ready_tx, ready_rx) = std_mpsc::sync_channel::<Result<usize, RetraceError>>(1);

            let thread = thread::Builder::new()
                .name("retrace-hotkey".to_string())
                .spawn(move || {
                    run_hotkey_thread(thread_cfg, event_tx, ready_tx);
                })
                .map_err(|e| {
                    RetraceError::Io(std::io::Error::other(format!(
                        "failed to spawn retrace-hotkey thread: {e}"
                    )))
                })?;

            let hwnd_raw = ready_rx.recv().map_err(|_| {
                RetraceError::Unsupported(
                    "retrace-hotkey thread exited before completing initialization".into(),
                )
            })??;

            Ok((
                Self {
                    hwnd_raw,
                    pending_config,
                    thread: Some(thread),
                },
                event_rx,
            ))
        }

        /// Dynamically unregisters old bindings and registers updated hotkeys from `cfg`.
        pub fn update_config(&self, cfg: &HotkeyConfig) {
            {
                let mut guard = self
                    .pending_config
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                *guard = cfg.clone();
            }
            let hwnd = HWND(self.hwnd_raw as *mut core::ffi::c_void);
            unsafe {
                let _ = PostMessageW(Some(hwnd), WM_APP_RELOAD, WPARAM(0), LPARAM(0));
            }
        }
    }

    impl Drop for GlobalHotkeyService {
        fn drop(&mut self) {
            if self.hwnd_raw != 0 {
                let hwnd = HWND(self.hwnd_raw as *mut core::ffi::c_void);
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_APP_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn run_hotkey_thread(
        pending_config: Arc<Mutex<HotkeyConfig>>,
        event_tx: mpsc::UnboundedSender<HotkeyEvent>,
        ready_tx: std_mpsc::SyncSender<Result<usize, RetraceError>>,
    ) {
        let hmodule = match unsafe { GetModuleHandleW(None) } {
            Ok(m) => m,
            Err(err) => {
                let _ = ready_tx.send(Err(RetraceError::Unsupported(format!(
                    "GetModuleHandleW failed: {err}"
                ))));
                return;
            }
        };
        let hinstance = HINSTANCE(hmodule.0);

        let seq = HOTKEY_CLASS_SEQ.fetch_add(1, Ordering::Relaxed);
        let class_name_str = format!("RetraceHotkeyMessageWindow_{}_{seq}", std::process::id());
        let class_name = wide_null(&class_name_str);

        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(hotkey_wnd_proc),
            hInstance: hinstance,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };

        let atom = unsafe { RegisterClassExW(&wc) };
        if atom == 0 {
            let err = unsafe { GetLastError() };
            let _ = ready_tx.send(Err(RetraceError::Unsupported(format!(
                "RegisterClassExW for hotkey window failed: {err:?}"
            ))));
            return;
        }

        let state = Box::new(HotkeyWindowState {
            pending_config,
            event_tx,
            bindings: Vec::new(),
            raw_input_enabled: false,
            raw_input_registered: false,
            pressed_vkeys: HashSet::new(),
            last_triggered: HashMap::new(),
        });

        let hwnd = match unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(class_name.as_ptr()),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(hinstance),
                None,
            )
        } {
            Ok(h) => h,
            Err(err) => {
                unsafe {
                    let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), Some(hinstance));
                }
                let _ = ready_tx.send(Err(RetraceError::Unsupported(format!(
                    "CreateWindowExW(HWND_MESSAGE) failed: {err}"
                ))));
                return;
            }
        };

        // Transfer state ownership to GWLP_USERDATA strictly after window creation succeeds so
        // WM_DESTROY frees it exactly once and failed CreateWindowExW never causes a double-free.
        let state_ptr = Box::into_raw(state);
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
            // Perform initial hotkey registration on the owning Win32 thread before signaling ready.
            (*state_ptr).apply_config(hwnd);
        }

        let _ = ready_tx.send(Ok(hwnd.0 as usize));

        let mut msg = MSG::default();
        loop {
            let rc = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if rc.0 <= 0 {
                break;
            }
            unsafe {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        unsafe {
            let _ = UnregisterClassW(PCWSTR(class_name.as_ptr()), Some(hinstance));
        }
    }

    const TEMP_PROBE_HOTKEY_ID: i32 = 0x5E77;

    /// Safely probes whether a hotkey chord can be registered with Windows `RegisterHotKey`
    /// without installing hooks, injecting DLLs, or inspecting other processes.
    pub fn probe_hotkey_availability(chord_str: &str) -> (bool, Option<String>) {
        let chord = match parse_hotkey_chord(chord_str) {
            Ok(c) => c,
            Err(err) => return (false, Some(err.to_string())),
        };
        let mods = to_win32_modifiers(chord.modifiers) | MOD_NOREPEAT;
        match unsafe { RegisterHotKey(None, TEMP_PROBE_HOTKEY_ID, mods, chord.vk_code) } {
            Ok(()) => {
                unsafe {
                    let _ = UnregisterHotKey(None, TEMP_PROBE_HOTKEY_ID);
                }
                (true, None)
            }
            Err(err) => {
                let last_err = unsafe { GetLastError() };
                let is_conflict = last_err == ERROR_HOTKEY_ALREADY_REGISTERED
                    || err.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult();
                if is_conflict {
                    (
                        false,
                        Some(
                            tr(
                                "Another program already uses this shortcut.",
                                "Bu kısayolu zaten başka bir program kullanıyor.",
                            )
                            .to_string(),
                        ),
                    )
                } else {
                    let reason = tr!(
                        "The shortcut cannot be checked: {err}",
                        "Kısayol denetlenemiyor: {err}",
                    );
                    (false, Some(reason))
                }
            }
        }
    }
}

#[cfg(windows)]
pub use win_impl::{GlobalHotkeyService, probe_hotkey_availability};
