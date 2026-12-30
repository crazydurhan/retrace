//! Sound sources and tracks.

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};
use retrace_config::{AudioMode, AudioSourceConfig, MAX_AUDIO_TRACKS};
use retrace_core::{AudioCodec, tr};
use retrace_ui::settings::{SettingsEditorState, process_loopback_needs};
use retrace_ui::state::track_label;
use retrace_ui::theme;
use retrace_ui::trouble::Problem;

use crate::app::RetraceApp;
use crate::views::notices::{NoticeKind, notice};
use crate::views::widgets::{
    KeyExt, Symbol, group_title, key, note, option, option_group, quiet_symbol_key,
    unavailable_option,
};

use super::rows::{OptionalTooltipExt, change, field_row, section};

pub(super) fn render_audio_section(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let audio = &app.settings.draft.audio;
    let adv = app.settings.is_advanced();
    let show_matrix = app.settings.show_audio_track_matrix();
    let loopback_ok = app.settings.can_add_process_loopback();

    let mode_chips = vec![
        option(
            ("aud-mode-single", 0usize),
            tr("Single track", "Tek parça"),
            audio.mode == AudioMode::SingleMix,
            cx.listener(|this, _, _, cx| {
                this.settings.set_audio_mode(AudioMode::SingleMix);
                cx.notify();
            }),
        ),
        option(
            ("aud-mode-multi", 1usize),
            tr("Six tracks", "Altı parça"),
            audio.mode == AudioMode::MultiTrack,
            cx.listener(|this, _, _, cx| {
                this.settings.set_audio_mode(AudioMode::MultiTrack);
                cx.notify();
            }),
        ),
    ];

    let mut out = div().flex().flex_col().gap(px(theme::space_lg())).child(
        section(tr("Tracks", "Parçalar")).child(field_row(
            tr("Recording mode", "Kayıt biçimi"),
            Some(tr(
                "Mix everything into one track, or route sources to six.",
                "Her şeyi tek parçada karıştır ya da kaynakları altı parçaya dağıt.",
            )),
            app.settings.field_error("audio.sources"),
            option_group(mode_chips),
        )),
    );

    // Sources card
    let mut sources_card = div().flex().flex_col();
    for (idx, source) in audio.sources.iter().enumerate() {
        sources_card = sources_card.child(render_audio_source_row(app, idx, source, adv, cx));
    }
    out = out.child(sources_card);

    // 6-Track Matrix & Process Loopback controls
    if show_matrix {
        out = out.child(render_six_track_matrix(
            audio.sources.as_slice(),
            &audio.track_names,
            cx,
        ));
        out = out.child(render_process_loopback_card(app, loopback_ok, cx));
    }

    if adv {
        let codec_chips = vec![
            option(
                ("aud-codec-chip", 0usize),
                "AAC",
                audio.codec == AudioCodec::Aac,
                change(cx, |config| config.audio.codec = AudioCodec::Aac),
            ),
            unavailable_option(
                ("aud-codec-chip", 1usize),
                tr("Opus, planned", "Opus, planlanıyor"),
                audio.codec == AudioCodec::Opus,
            ),
        ];

        let sr_chips = [(44_100u32, "44.1 kHz"), (48_000, "48 kHz")]
            .into_iter()
            .enumerate()
            .map(|(idx, (sr, label))| {
                option(
                    ("aud-sr-chip", idx),
                    label,
                    audio.sample_rate == sr,
                    change(cx, move |config| config.audio.sample_rate = sr),
                )
            })
            .collect::<Vec<_>>();

        let br_chips = [128u32, 160, 192, 256, 320]
            .into_iter()
            .map(|br| {
                option(
                    ("aud-br-chip", br as usize),
                    format!("{br} kbps"),
                    audio.bitrate_kbps == br,
                    change(cx, move |config| config.audio.bitrate_kbps = br),
                )
            })
            .collect::<Vec<_>>();

        out = out.child(
            section(tr("Audio encoding", "Ses kodlama"))
                .child(field_row(
                    tr("Codec", "Codec"),
                    None,
                    app.settings.field_error("audio.codec"),
                    option_group(codec_chips),
                ))
                .child(field_row(
                    tr("Sample rate", "Örnekleme hızı"),
                    None,
                    app.settings.field_error("audio.sample_rate"),
                    option_group(sr_chips),
                ))
                .child(field_row(
                    tr("Bitrate per track", "Parça başına bit hızı"),
                    None,
                    app.settings.field_error("audio.bitrate_kbps"),
                    option_group(br_chips),
                )),
        );
    }

    out
}

pub(super) fn render_audio_source_row(
    app: &RetraceApp,
    idx: usize,
    source: &AudioSourceConfig,
    adv: bool,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let label = SettingsEditorState::audio_source_label(source);
    let gain_db = source.gain_db();
    let muted = source.muted();
    let is_removable = matches!(source, AudioSourceConfig::AppProcessInclude { .. });
    let gain_err = app
        .settings
        .field_error(&format!("audio.sources[{idx}].gain_db"));

    let gain_chips = [-12.0f32, -6.0, 0.0, 3.0, 6.0]
        .into_iter()
        .enumerate()
        .map(|(g_idx, val)| {
            let txt = if val > 0.0 {
                format!("+{val:.0} dB")
            } else {
                format!("{val:.0} dB")
            };
            option(
                ("aud-gain-chip", idx * 10 + g_idx),
                txt,
                (gain_db - val).abs() < 0.1,
                cx.listener(move |this, _, _, cx| {
                    this.settings.set_source_gain_db(idx, val);
                    cx.notify();
                }),
            )
        })
        .collect::<Vec<_>>();

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::space_sm()))
        .pt(px(theme::space_lg()))
        .child(group_title(label))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_sm()))
                .children(is_removable.then(|| {
                    quiet_symbol_key(
                        ("aud-src-remove", idx),
                        Symbol::Close,
                        tr("Remove", "Çıkar"),
                        "",
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Err(err) = this.settings.remove_app_process_include(idx) {
                            this.settings.problem = Some(Problem::new(err));
                        }
                        cx.notify();
                    }))
                }))
                .child(
                    Switch::new(("aud-src-mute", idx))
                        .label(if muted {
                            tr("Muted", "Kapalı")
                        } else {
                            tr("On", "Açık")
                        })
                        .checked(!muted)
                        .on_click(cx.listener(move |this, active: &bool, _, cx| {
                            this.settings.set_source_muted(idx, !*active);
                            cx.notify();
                        })),
                ),
        );

    let mut box_el = div()
        .flex()
        .flex_col()
        .child(header.pb(px(theme::space_md())));

    match source {
        AudioSourceConfig::DesktopLoopback { device_id, .. } => {
            let mut dev_chips = vec![option(
                ("aud-out-default", idx),
                tr("System default", "Sistem varsayılanı"),
                device_id.is_none(),
                cx.listener(move |this, _, _, cx| {
                    this.settings.set_source_device_id(idx, None);
                    cx.notify();
                }),
            )];
            for (d_idx, dev) in app.settings.hardware.output_devices().enumerate() {
                let id_str = dev.id.clone();
                let selected = device_id.as_deref() == Some(dev.id.as_str());
                dev_chips.push(option(
                    ("aud-out-dev", idx * 100 + d_idx + 1),
                    dev.name.clone(),
                    selected,
                    cx.listener(move |this, _, _, cx| {
                        this.settings
                            .set_source_device_id(idx, Some(id_str.clone()));
                        cx.notify();
                    }),
                ));
            }
            box_el = box_el.child(field_row(
                tr("Output device", "Çıkış aygıtı"),
                None,
                None,
                option_group(dev_chips),
            ));
        }
        AudioSourceConfig::Microphone {
            device_id,
            noise_gate_db,
            ..
        } => {
            let mut dev_chips = vec![option(
                ("aud-in-default", idx),
                tr("System default", "Sistem varsayılanı"),
                device_id.is_none(),
                cx.listener(move |this, _, _, cx| {
                    this.settings.set_source_device_id(idx, None);
                    cx.notify();
                }),
            )];
            for (d_idx, dev) in app.settings.hardware.input_devices().enumerate() {
                let id_str = dev.id.clone();
                let selected = device_id.as_deref() == Some(dev.id.as_str());
                dev_chips.push(option(
                    ("aud-in-dev", idx * 100 + d_idx + 1),
                    dev.name.clone(),
                    selected,
                    cx.listener(move |this, _, _, cx| {
                        this.settings
                            .set_source_device_id(idx, Some(id_str.clone()));
                        cx.notify();
                    }),
                ));
            }
            box_el = box_el.child(field_row(
                tr("Input device", "Giriş aygıtı"),
                None,
                None,
                option_group(dev_chips),
            ));

            if adv {
                let gate_opts: &[(Option<f32>, &str)] = &[
                    (None, tr("Off", "Kapalı")),
                    (Some(-60.0), "-60 dB"),
                    (Some(-48.0), "-48 dB"),
                    (Some(-40.0), "-40 dB"),
                    (Some(-32.0), "-32 dB"),
                ];
                let gate_chips = gate_opts
                    .iter()
                    .enumerate()
                    .map(|(g_idx, &(val, txt))| {
                        let selected = match (noise_gate_db, val) {
                            (None, None) => true,
                            (Some(a), Some(b)) => (a - b).abs() < 0.1,
                            _ => false,
                        };
                        option(
                            ("aud-gate-chip", idx * 10 + g_idx),
                            txt,
                            selected,
                            cx.listener(move |this, _, _, cx| {
                                this.settings.set_mic_noise_gate_db(idx, val);
                                cx.notify();
                            }),
                        )
                    })
                    .collect::<Vec<_>>();
                box_el = box_el.child(field_row(
                    tr("Noise gate", "Gürültü kapısı"),
                    None,
                    app.settings
                        .field_error(&format!("audio.sources[{idx}].noise_gate_db")),
                    option_group(gate_chips),
                ));
            }
        }
        AudioSourceConfig::AppProcessInclude { .. } => {}
    }

    box_el.child(field_row(
        tr("Gain", "Kazanç"),
        None,
        gain_err,
        option_group(gain_chips),
    ))
}

pub(super) fn render_six_track_matrix(
    sources: &[AudioSourceConfig],
    track_names: &[String; MAX_AUDIO_TRACKS],
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let mut header_cells: Vec<AnyElement> = vec![
        div()
            .flex_1()
            .min_w(px(140.0))
            .text_size(px(13.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::text_secondary())
            .child(tr("Source", "Kaynak"))
            .into_any_element(),
    ];
    for (t_idx, name) in track_names.iter().enumerate() {
        header_cells.push(
            div()
                .id(("track-hdr", t_idx))
                .w(px(46.0))
                .flex()
                .flex_col()
                .items_center()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_secondary())
                .tooltip({
                    let title = track_label(name);
                    move |win, cx| Tooltip::new(title.clone()).build(win, cx)
                })
                .child((t_idx + 1).to_string())
                .into_any_element(),
        );
    }

    let rows = sources
        .iter()
        .enumerate()
        .map(|(s_idx, src)| {
            let mut cells = vec![
                div()
                    .flex_1()
                    .min_w(px(140.0))
                    .text_size(px(13.0))
                    .text_color(theme::text_primary())
                    .truncate()
                    .child(SettingsEditorState::audio_source_label(src))
                    .into_any_element(),
            ];
            for t_idx in 0..MAX_AUDIO_TRACKS {
                let checked = src.tracks()[t_idx];
                cells.push(
                    div()
                        .w(px(46.0))
                        .flex()
                        .justify_center()
                        .child(
                            Checkbox::new(("track-matrix-cb", s_idx * 10 + t_idx))
                                .checked(checked)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.settings.toggle_source_track(s_idx, t_idx);
                                    cx.notify();
                                })),
                        )
                        .into_any_element(),
                );
            }
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .py(px(6.0))
                .border_t_1()
                .border_color(theme::line())
                .children(cells)
        })
        .collect::<Vec<_>>();

    section(tr("Track routing", "Parça dağılımı"))
        .child(note(tr(
            "Pick the tracks each source is recorded to.",
            "Her kaynağın kaydedileceği parçaları seç.",
        )))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .pb(px(4.0))
                .children(header_cells),
        )
        .children(rows)
}

pub(super) fn render_process_loopback_card(
    app: &RetraceApp,
    supported: bool,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let mut card = section(tr("Per-app audio", "Uygulama sesi"));

    if !supported {
        card = card.child(notice(
            "process-loopback-os-warning",
            NoticeKind::Warning,
            process_loopback_needs(),
        ));
    }

    let exclude_current = app
        .settings
        .desktop_exclude_process()
        .map(|name| tr!("{name} is left out.", "{name} çıkarıldı."))
        .unwrap_or_else(|| tr("No app is left out.", "Çıkarılan uygulama yok.").to_string());

    let mut exclude_btn = key("apply-desktop-exclude-btn", tr("Exclude", "Dışarıda bırak"))
        .off_when(!supported)
        .on_click(cx.listener(|this, _, _, cx| {
            let name = this.inputs.desktop_exclude.read(cx).value().to_string();
            if let Err(err) = this.settings.set_desktop_exclude_process(Some(name)) {
                this.settings.problem = Some(Problem::new(err));
            }
            cx.notify();
        }));
    if !supported {
        exclude_btn = exclude_btn.tooltip(process_loopback_needs());
    }

    let mut add_btn = key("add-app-loopback-btn", tr("Add app", "Uygulama ekle"))
        .off_when(!supported)
        .on_click(cx.listener(|this, _, _, cx| {
            let name = this.inputs.app_include.read(cx).value().to_string();
            match this.settings.add_app_process_include(name) {
                Ok(()) => this.input_to_clear = Some(this.inputs.app_include.clone()),
                Err(err) => {
                    this.settings.problem = Some(Problem::new(err));
                }
            }
            cx.notify();
        }));
    if !supported {
        add_btn = add_btn.tooltip(process_loopback_needs());
    }

    // Tooltips on disabled inputs need a wrapper that still receives the pointer.
    let app_input = |id: &'static str, input: &Entity<InputState>| {
        div()
            .id(id)
            .flex_1()
            .min_w(px(180.0))
            .max_w(px(300.0))
            .when_tooltip_if(!supported, process_loopback_needs())
            .child(Input::new(input).disabled(!supported).cleanable(supported))
    };
    let control_row = || div().flex().items_center().gap(px(theme::space_sm()));

    card.child(field_row(
        tr("Leave out one app", "Bir uygulamayı çıkar"),
        Some(tr(
            "Its sound is removed from system audio.",
            "Sesi sistem sesinden çıkarılır.",
        )),
        None,
        div()
            .flex()
            .flex_col()
            .gap(px(theme::space_xs()))
            .child(
                control_row()
                    .child(app_input(
                        "desktop-exclude-input-wrap",
                        &app.inputs.desktop_exclude,
                    ))
                    .child(exclude_btn)
                    .children(app.settings.desktop_exclude_process().is_some().then(|| {
                        quiet_symbol_key(
                            "clear-desktop-exclude-btn",
                            Symbol::Close,
                            tr("Clear", "Temizle"),
                            "",
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let _ = this.settings.set_desktop_exclude_process(None);
                            this.input_to_clear = Some(this.inputs.desktop_exclude.clone());
                            cx.notify();
                        }))
                    })),
            )
            .child(note(exclude_current)),
    ))
    .child(field_row(
        tr("Add an app", "Uygulama ekle"),
        Some(tr(
            "Records it as its own source.",
            "Kendi başına bir kaynak olarak kaydeder.",
        )),
        None,
        control_row()
            .child(app_input("app-include-input-wrap", &app.inputs.app_include))
            .child(add_btn),
    ))
}
