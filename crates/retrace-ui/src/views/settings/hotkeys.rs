//! Shortcuts, and the keys of the Clips page.

use gpui_kit::{
    Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};
use retrace_core::tr;
use retrace_ui::settings::{HotkeyAvailabilityState, HotkeyCaptureSlot};
use retrace_ui::theme;

use crate::app::RetraceApp;
use crate::views::notices::{NoticeKind, notice};
use crate::views::widgets::{Symbol, note, option, option_group, quiet_symbol_key};

use super::rows::{field_row, section, setting_switch_row};

pub fn hotkey_recorder_row(
    app: &RetraceApp,
    slot: HotkeyCaptureSlot,
    label: &'static str,
    description: &'static str,
    current_value: Option<&str>,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement + use<> {
    let listening = app.active_hotkey_capture == Some(slot);
    let capture_err = app
        .hotkey_capture_error
        .as_ref()
        .filter(|(s, _)| *s == slot)
        .map(|(_, msg)| msg.clone());
    let validation_err = app.settings.field_error(slot.field_key());
    let avail_badge = if let Some(val) = current_value {
        app.hotkey_availability
            .get(&slot)
            .filter(|(checked, _)| checked.eq_ignore_ascii_case(val))
            .map(|(_, state)| state)
    } else {
        None
    };

    let display_text = if listening {
        tr(
            "Press the keys, or Esc to cancel",
            "Tuşlara bas ya da Esc ile vazgeç",
        )
        .to_string()
    } else if let Some(val) = current_value.filter(|v| !v.trim().is_empty()) {
        val.to_string()
    } else {
        tr("Not set", "Yok").to_string()
    };

    let has_error = capture_err.is_some() || validation_err.is_some();
    let border = if listening {
        theme::text_primary()
    } else if has_error {
        theme::hex(theme::ERROR_TEXT)
    } else {
        theme::bg_well()
    };

    let mut controls = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(theme::space_sm()))
        .child(
            div()
                .id(("hotkey-recorder", slot as usize))
                .min_w(px(230.0))
                .px(px(theme::space_md()))
                .py(px(8.0))
                .rounded(px(theme::radius()))
                .bg(theme::bg_well())
                .border_1()
                .border_color(border)
                .text_sm()
                .font_weight(if current_value.is_some() || listening {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if current_value.is_some() || listening {
                    theme::text_primary()
                } else {
                    theme::text_secondary()
                })
                .cursor_pointer()
                .hover(|s| s.border_color(theme::text_secondary()))
                .on_click(cx.listener(move |this, _, window, cx| {
                    if this.active_hotkey_capture == Some(slot) {
                        this.cancel_hotkey_capture(cx);
                    } else {
                        this.begin_hotkey_capture(slot, window, cx);
                    }
                }))
                .child(display_text),
        );

    if listening {
        controls = controls.child(
            quiet_symbol_key(
                ("hotkey-cancel", slot as usize),
                Symbol::Close,
                tr("Cancel", "Vazgeç"),
                "Esc",
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.cancel_hotkey_capture(cx);
            })),
        );
    } else if slot.is_optional() && current_value.is_some() {
        controls = controls.child(
            quiet_symbol_key(
                ("hotkey-clear", slot as usize),
                Symbol::Close,
                tr("Remove the shortcut", "Kısayolu kaldır"),
                "",
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.apply_hotkey_chord(slot, None, cx);
            })),
        );
    }

    if let Some(state) = avail_badge {
        let (color, text) = match state {
            HotkeyAvailabilityState::Checking => (
                theme::text_secondary(),
                tr("Checking", "Denetleniyor").to_string(),
            ),
            HotkeyAvailabilityState::Available => (
                theme::text_primary(),
                tr("Available", "Kullanılabilir").to_string(),
            ),
            HotkeyAvailabilityState::Conflict(reason) => {
                (NoticeKind::Warning.color(), reason.clone())
            }
        };
        controls = controls.child(note(text).text_color(color));
    }

    field_row(
        label,
        Some(description),
        capture_err.or(validation_err),
        controls,
    )
}

/// The key that marks a moment of a match.
pub(super) fn mark_key_row(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement + use<> {
    let shown = if app
        .settings
        .field_error(HotkeyCaptureSlot::MarkMoment.field_key())
        .is_some()
    {
        app.settings.draft.hotkeys.mark_moment.clone()
    } else {
        app.settings.draft.active_hotkeys().mark_moment
    };
    hotkey_recorder_row(
        app,
        HotkeyCaptureSlot::MarkMoment,
        tr("Mark a moment", "Anı işaretle"),
        tr(
            "Press it in the game when something good happens. In the match, N jumps to 15 seconds before the mark. Works in every game.",
            "Oyunda güzel bir şey olunca bas. Maçı izlerken N tuşu işaretin 15 saniye öncesine atlar. Her oyunda çalışır.",
        ),
        Some(shown.as_str()).filter(|keys| !keys.is_empty()),
        cx,
    )
}

pub(super) fn render_hotkeys_section(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let adv = app.settings.is_advanced();
    let hk = &app.settings.draft.hotkeys;

    let recommended_chips = ["Ctrl+Alt+R", "Ctrl+Shift+S", "F9"]
        .into_iter()
        .enumerate()
        .map(|(idx, preset)| {
            option(
                ("hk-preset-chip", idx),
                preset,
                hk.save_replay.eq_ignore_ascii_case(preset),
                cx.listener(move |this, _, _, cx| {
                    this.apply_hotkey_chord(
                        HotkeyCaptureSlot::SaveReplay,
                        Some(preset.to_string()),
                        cx,
                    );
                }),
            )
        })
        .collect::<Vec<_>>();

    let mut card = section(tr("Shortcuts", "Kısayollar"))
        .child(hotkey_recorder_row(
            app,
            HotkeyCaptureSlot::SaveReplay,
            tr("Save clip", "Klibi kaydet"),
            tr(
                "Click the box, then press the keys.",
                "Kutuya tıkla, sonra tuşlara bas.",
            ),
            Some(hk.save_replay.as_str()),
            cx,
        ))
        .child(field_row(
            tr("Suggestions", "Öneriler"),
            Some(tr(
                "Rarely used by other apps.",
                "Başka uygulamalarda az kullanılır.",
            )),
            None,
            option_group(recommended_chips),
        ));

    let replay_secs = app.settings.draft.replay.duration_secs;
    let mut save_last = section(tr("Save a fixed length", "Belirli uzunlukta kaydet"));
    for (slot, label) in HotkeyCaptureSlot::SAVE_LAST.into_iter().zip([
        tr("Last 30 s", "Son 30 sn"),
        tr("Last minute", "Son dakika"),
        tr("Last 5 min", "Son 5 dk"),
    ]) {
        let description = if slot.save_last_secs().is_some_and(|secs| secs > replay_secs) {
            tr(
                "Longer than your replay length, so it saves the whole replay.",
                "Kayıt uzunluğundan fazla, bu yüzden kaydın tamamını kaydeder.",
            )
        } else {
            tr(
                "Optional. Backspace removes it.",
                "İsteğe bağlı. Backspace kaldırır.",
            )
        };
        let current = slot
            .save_last_secs()
            .and_then(|secs| hk.save_last_hotkey(secs));
        save_last = save_last.child(hotkey_recorder_row(
            app,
            slot,
            label,
            description,
            current,
            cx,
        ));
    }

    if app.settings.draft.match_recording.enabled {
        card = card.child(mark_key_row(app, cx));
    }
    if let Some(conflict) = app.state.hotkey_conflict_banner() {
        card = card.child(notice(
            "hotkey-section-conflict",
            NoticeKind::Warning,
            conflict,
        ));
    }

    let mut out = div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(card)
        .child(save_last);

    if adv {
        out = out.child(
            section(tr("More shortcuts", "Diğer kısayollar"))
                .child(hotkey_recorder_row(
                    app,
                    HotkeyCaptureSlot::ToggleBuffer,
                    tr("Start or stop recording", "Kaydı başlat ya da durdur"),
                    tr(
                        "Optional. Backspace removes it.",
                        "İsteğe bağlı. Backspace kaldırır.",
                    ),
                    hk.toggle_buffer.as_deref(),
                    cx,
                ))
                .child(hotkey_recorder_row(
                    app,
                    HotkeyCaptureSlot::ToggleMicMute,
                    tr("Mute microphone", "Mikrofonu kapat"),
                    tr(
                        "Optional. Backspace removes it.",
                        "İsteğe bağlı. Backspace kaldırır.",
                    ),
                    hk.toggle_mic_mute.as_deref(),
                    cx,
                ))
                .child(setting_switch_row(
                    "hk-raw-input",
                    tr("Raw input fallback", "Yedek tuş algılama"),
                    tr(
                        "Detects the shortcut when another program has it, or while you hold Shift or Ctrl to run or crouch.",
                        "Kısayolu başka bir uygulama kullanırken ya da koşmak, eğilmek için Shift veya Ctrl basılıyken de algılar.",
                    ),
                    hk.use_raw_input_fallback,
                    cx,
                    |config| &mut config.hotkeys.use_raw_input_fallback,
                )),
        );
    }

    out.child(render_clip_keys())
}

/// Keys on the Clips page and what they do. [`RetraceApp::handle_clips_key`] acts on them.
pub(super) fn clip_keys() -> [(&'static str, &'static str); 19] {
    [
        (
            tr("Space", "Boşluk"),
            tr("Play or pause", "Oynat ya da duraklat"),
        ),
        (
            tr("Left, Right", "Sol, Sağ"),
            tr(
                "Move 5 s, or 1 s with Shift",
                "5 sn, Shift ile 1 sn ilerle ya da geri git",
            ),
        ),
        (
            tr("Up, Down", "Yukarı, Aşağı"),
            tr("Previous or next clip", "Önceki ya da sonraki klip"),
        ),
        (
            "I, O",
            tr(
                "Start or end the trim here",
                "Kırpmayı burada başlat ya da bitir",
            ),
        ),
        (
            "B, N",
            tr(
                "Previous or next kill or mark in a match",
                "Maçta önceki ya da sonraki leş, işaret",
            ),
        ),
        ("F", tr("Full screen", "Tam ekran")),
        ("M", tr("Mute", "Sesi kapat")),
        (
            tr("Comma, Period", "Virgül, Nokta"),
            tr("Play slower or faster", "Daha yavaş ya da hızlı oynat"),
        ),
        (
            "Enter",
            tr("Open the clip in the grid", "Izgarada seçili klibi aç"),
        ),
        (
            "Esc",
            tr(
                "Back, or clear the selection",
                "Geri dön ya da seçimi kaldır",
            ),
        ),
        ("Ctrl+F", tr("Search", "Ara")),
        ("Ctrl+C", tr("Copy the file", "Dosyayı kopyala")),
        ("F2", tr("Rename the clip", "Klibe ad ver")),
        ("K", tr("Always keep", "Hep sakla")),
        ("Delete", tr("Delete", "Sil")),
        (
            "Ctrl+Z",
            tr(
                "Undo deleting clips or changing settings",
                "Klip silmeyi ya da ayar değişikliğini geri al",
            ),
        ),
        (
            tr("Ctrl+Click", "Ctrl+Tık"),
            tr("Select one more clip", "Bir klip daha seç"),
        ),
        (
            tr("Shift+Click", "Shift+Tık"),
            tr(
                "Select every clip up to this one",
                "Bu klibe kadar hepsini seç",
            ),
        ),
        ("Ctrl+A", tr("Select all", "Hepsini seç")),
    ]
}

pub(super) fn render_clip_keys() -> impl IntoElement {
    let keys = clip_keys();
    let columns = keys.chunks(keys.len().div_ceil(2)).map(|keys| {
        let rows = keys.iter().map(|&(keys, action)| {
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_md()))
                .child(
                    div().w(px(104.0)).flex_shrink_0().flex().child(
                        div()
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(theme::radius()))
                            .bg(theme::bg_well())
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child(keys),
                    ),
                )
                .child(note(action).flex_1().min_w_0())
        });
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(280.0))
            .gap(px(theme::space_sm()))
            .children(rows)
    });
    section(tr("On the Clips page", "Klipler sayfasında")).child(
        div()
            .flex()
            .flex_wrap()
            .gap_x(px(theme::space_xl()))
            .gap_y(px(theme::space_sm()))
            .pt(px(theme::space_md()))
            .border_t_1()
            .border_color(theme::line())
            .children(columns),
    )
}
