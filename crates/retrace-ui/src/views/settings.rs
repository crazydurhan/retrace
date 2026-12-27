//! Settings: a section list, Simple and Advanced modes, and one row per setting with its
//! description on the left and its control on the right.

use gpui_kit::component::Disableable;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyElement, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, point, px,
};
use retrace_config::{
    AccentColor, AudioMode, AudioSourceConfig, ClipsLayout, CornerRadiusStyle, MAX_AUDIO_TRACKS,
    NotificationCorner, NvencMultipass, NvencPreset, NvencTuning, SettingsMode, ThemePreset,
    UiConfig, UiDensity, VideoProfile,
};
use retrace_core::{
    AudioCodec, CaptureTarget, ContainerFormat, EncoderBackendKind, GpuVendor, RateControl,
};
use retrace_ui::settings::{
    HotkeyAvailabilityState, HotkeyCaptureSlot, PROCESS_LOOPBACK_MIN_OS_TOOLTIP,
    SettingsEditorState, SettingsSection,
};
use retrace_ui::state::format_span;
use retrace_ui::theme;

use crate::app::RetraceApp;
use crate::views::motion::{self, Glide};
use crate::views::notices::{NoticeKind, notice};
use crate::views::scroll::scroll_area;
use crate::views::widgets::{
    KeyExt, group_title, heading, key, main_key, note, option, option_group, text_key,
    unavailable_option,
};

const RAIL_WIDTH_PX: f32 = 200.0;
const LABEL_WIDTH_PX: f32 = 232.0;
/// Wider rows would put a label too far from its switch.
const CONTENT_WIDTH_PX: f32 = 1080.0;

/// Renders the settings page. It fits cleanly down to `920×620`.
pub fn render_settings(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(render_section_rail(&app.settings, &app.rail_glide, cx))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .overflow_hidden()
                        .child(render_settings_header(app, cx))
                        .child(render_section_scroll_body(app, cx)),
                ),
        )
        .child(render_sticky_bottom_bar(app, cx))
}

fn render_section_rail(
    editor: &SettingsEditorState,
    glide: &Glide,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let items = SettingsSection::ALL
        .into_iter()
        .map(|sec| {
            let active = editor.section == sec;
            let err_count = editor.section_error_count(sec);

            let mut row = div()
                .id(("settings-rail-item", sec as usize))
                .flex()
                .items_center()
                .justify_between()
                .w_full()
                .px(px(12.0))
                .h(px(if theme::space_lg() < 18.0 { 32.0 } else { 38.0 }))
                .rounded(px(theme::radius()))
                .text_sm()
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active {
                    theme::text_primary()
                } else {
                    theme::text_secondary()
                })
                .relative()
                .children(active.then(|| glide.target()))
                .cursor_pointer()
                .hover(|s| {
                    if active {
                        s
                    } else {
                        s.text_color(theme::text_primary())
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.settings.section = sec;
                    cx.notify();
                }))
                .child(sec.label());

            if err_count > 0 {
                row = row.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::hex(theme::ERROR_TEXT))
                        .child(err_count.to_string()),
                );
            }

            row
        })
        .collect::<Vec<_>>();

    let hardware = if editor.hardware.loaded {
        let count = |n: usize, one: &str| match n {
            1 => format!("1 {one}"),
            n => format!("{n} {one}s"),
        };
        format!(
            "{} and {} found",
            count(editor.hardware.adapters.len(), "graphics card"),
            count(editor.hardware.monitors.len(), "monitor")
        )
    } else {
        "Waiting for hardware information".to_string()
    };

    div()
        .flex()
        .flex_col()
        .justify_between()
        .w(px(RAIL_WIDTH_PX))
        .flex_shrink_0()
        .h_full()
        .min_h_0()
        .p(px(theme::space_md()))
        .bg(theme::bg_panel())
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .child(glide.highlight(
                    editor.section as usize,
                    theme::bg_window(),
                    theme::radius(),
                ))
                .children(items),
        )
        .child(note(hardware).px(px(12.0)))
}

fn render_settings_header(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let sec = app.settings.section;
    let is_adv = app.settings.is_advanced();
    let connected = app.state.connection_status.is_connected();
    let mode = |id: &'static str, label: &'static str, mode: SettingsMode, selected: bool| {
        option(
            id,
            label,
            selected,
            cx.listener(move |this, _, _, cx| {
                this.settings.set_settings_mode(mode);
                cx.notify();
            }),
        )
    };
    let modes = option_group([
        mode(
            "settings-mode-simple",
            "Simple",
            SettingsMode::Simple,
            !is_adv,
        ),
        mode(
            "settings-mode-advanced",
            "Advanced",
            SettingsMode::Advanced,
            is_adv,
        ),
    ]);

    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::space_md()))
        .flex_shrink_0()
        .w_full()
        .max_w(px(CONTENT_WIDTH_PX + 2.0 * theme::space_xl()))
        .mx_auto()
        .px(px(theme::space_xl()))
        .pt(px(theme::space_xl()))
        .pb(px(theme::space_md()))
        .child(
            div()
                .flex()
                .flex_col()
                .min_w_0()
                .child(heading(sec.label()))
                .child(note(sec.description())),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_sm()))
                .flex_shrink_0()
                .child(
                    text_key("settings-refresh-hw-btn", "Refresh hardware")
                        .disabled(!connected)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_hardware_inventory(cx);
                        })),
                )
                .child(modes),
        )
}

fn render_section_scroll_body(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let section = app.settings.section;
    let body: AnyElement = match section {
        SettingsSection::General => render_general_section(app, cx).into_any_element(),
        SettingsSection::Appearance => render_appearance_section(app, cx).into_any_element(),
        SettingsSection::Video => render_video_section(app, cx).into_any_element(),
        SettingsSection::Encoder => render_encoder_section(app, cx).into_any_element(),
        SettingsSection::Audio => render_audio_section(app, cx).into_any_element(),
        SettingsSection::ReplayBuffer => render_replay_section(app, cx).into_any_element(),
        SettingsSection::Hotkeys => render_hotkeys_section(app, cx).into_any_element(),
        SettingsSection::Notifications => render_notifications_section(app, cx).into_any_element(),
    };

    scroll_area(
        ("settings-body-scroll", section as usize),
        div()
            .flex()
            .flex_col()
            .px(px(theme::space_xl()))
            .pb(px(theme::space_xl()))
            .child(motion::page(
                "settings-section",
                point(0.0, app.section.1),
                div()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH_PX))
                    .mx_auto()
                    .child(body),
            )),
    )
}

fn render_appearance_section(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let ui = &app.settings.draft.ui;

    let theme_chips = [
        ThemePreset::Obsidian,
        ThemePreset::MidnightOled,
        ThemePreset::SlateDark,
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, preset)| {
        option(
            ("ui-theme-preset", idx),
            preset.to_string(),
            ui.theme_preset == preset,
            cx.listener(move |this, _, _, cx| {
                this.settings.draft.ui.theme_preset = preset;
                this.settings.refresh_validation();
                cx.notify();
            }),
        )
    })
    .collect::<Vec<_>>();

    let signal_options = [
        AccentColor::Signal,
        AccentColor::Emerald,
        AccentColor::Sky,
        AccentColor::Coral,
        AccentColor::Rose,
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, accent)| {
        let selected = ui.accent_color == accent;
        div()
            .id(("ui-signal-color", idx))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.settings.draft.ui.accent_color = accent;
                this.settings.refresh_validation();
                cx.notify();
            }))
            .child(
                div()
                    .w(px(58.0))
                    .h(px(28.0))
                    .rounded(px(theme::radius()))
                    .bg(theme::hex(theme::signal_color(accent)))
                    .border_2()
                    .border_color(if selected {
                        theme::text_primary()
                    } else {
                        theme::hex(theme::signal_color(accent))
                    }),
            )
            .child(note(accent.to_string()).text_color(if selected {
                theme::text_primary()
            } else {
                theme::text_secondary()
            }))
    })
    .collect::<Vec<_>>();

    let density_chips = [UiDensity::Comfortable, UiDensity::Compact]
        .into_iter()
        .enumerate()
        .map(|(idx, density)| {
            option(
                ("ui-density-chip", idx),
                density.to_string(),
                ui.density == density,
                cx.listener(move |this, _, _, cx| {
                    this.settings.draft.ui.density = density;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            )
        })
        .collect::<Vec<_>>();

    let radius_chips = [
        CornerRadiusStyle::Sharp,
        CornerRadiusStyle::Standard,
        CornerRadiusStyle::Rounded,
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, style)| {
        option(
            ("ui-radius-chip", idx),
            style.to_string(),
            ui.corner_radius == style,
            cx.listener(move |this, _, _, cx| {
                this.settings.draft.ui.corner_radius = style;
                this.settings.refresh_validation();
                cx.notify();
            }),
        )
    })
    .collect::<Vec<_>>();

    let clips_options = [ClipsLayout::List, ClipsLayout::Grid]
        .into_iter()
        .enumerate()
        .map(|(idx, layout)| {
            option(
                ("ui-clips-layout", idx),
                layout.to_string(),
                ui.clips_layout == layout,
                cx.listener(move |this, _, _, cx| {
                    this.settings.draft.ui.clips_layout = layout;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            )
        })
        .collect::<Vec<_>>();
    let clips_card = section("Clips page").child(field_row(
        "Opens with",
        Some("Clips open from the grid. The list has the player next to it."),
        None,
        option_group(clips_options),
    ));

    let theme_card = section("Look")
        .child(field_row(
            "Surface",
            Some("Changes right away. Save to keep it."),
            None,
            option_group(theme_chips),
        ))
        .child(field_row(
            "Signal color",
            Some("Marks recording held in memory."),
            None,
            div()
                .flex()
                .flex_wrap()
                .gap(px(theme::space_md()))
                .children(signal_options),
        ))
        .child(field_row(
            "Density",
            Some("Compact fits more on screen."),
            None,
            option_group(density_chips),
        ))
        .child(field_row("Corners", None, None, option_group(radius_chips)))
        .child(div().flex().py(px(theme::space_md())).child(
            key("ui-reset-defaults", "Reset appearance").on_click(cx.listener(|this, _, _, cx| {
                this.settings.draft.ui = UiConfig::default();
                this.settings.refresh_validation();
                cx.notify();
            })),
        ));

    let layout_card = section("Dashboard")
        .child(setting_switch_row(
            "ui-show-badges",
            "Show HDR and hybrid GPU status",
            "Adds both to the details under the memory strip.",
            ui.show_telemetry_badges,
            cx.listener(|this, checked: &bool, _, cx| {
                this.settings.draft.ui.show_telemetry_badges = *checked;
                this.settings.refresh_validation();
                cx.notify();
            }),
        ))
        .child(setting_switch_row(
            "ui-show-recent",
            "Show recent clips",
            "Shows the newest clips below the memory strip.",
            ui.show_recent_clips,
            cx.listener(|this, checked: &bool, _, cx| {
                this.settings.draft.ui.show_recent_clips = *checked;
                this.settings.refresh_validation();
                cx.notify();
            }),
        ));

    div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(theme_card)
        .child(clips_card)
        .child(layout_card)
}

fn render_general_section(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let cfg = &app.settings.draft.general;

    let record_options = [
        ("Always", true, false),
        ("While a game runs", true, true),
        ("Only when I start it", false, false),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (label, auto_start, in_games))| {
        let selected =
            cfg.record_in_games == in_games && (in_games || cfg.auto_start_buffer == auto_start);
        option(
            ("gen-record-when", idx),
            label,
            selected,
            cx.listener(move |this, _, _, cx| {
                let general = &mut this.settings.draft.general;
                general.record_in_games = in_games;
                general.auto_start_buffer = auto_start;
                this.settings.refresh_validation();
                cx.notify();
            }),
        )
    })
    .collect::<Vec<_>>();

    let card = section("Startup")
        .child(setting_switch_row(
            "gen-start-with-windows",
            "Start in the background when Windows starts",
            "Does not need administrator rights.",
            cfg.start_with_windows,
            cx.listener(|this, checked: &bool, _, cx| {
                this.settings.draft.general.start_with_windows = *checked;
                this.settings.refresh_validation();
                cx.notify();
            }),
        ))
        .child(field_row(
            "Record",
            Some(
                "With games, recording to memory starts when a game opens and ends a minute after \
                 it closes.",
            ),
            None,
            option_group(record_options),
        ))
        .child(setting_switch_row(
            "gen-start-minimized",
            "Start hidden in the system tray",
            "Turn this off to open this window whenever the engine starts.",
            cfg.start_minimized,
            cx.listener(|this, checked: &bool, _, cx| {
                this.settings.draft.general.start_minimized = *checked;
                this.settings.refresh_validation();
                cx.notify();
            }),
        ));

    let updates = section("Updates").child(setting_switch_row(
        "gen-check-for-updates",
        "Look for new versions",
        "Asks GitHub when this window opens, and tells you on the dashboard. Nothing is \
         downloaded by itself.",
        cfg.check_for_updates,
        cx.listener(|this, checked: &bool, _, cx| {
            this.settings.draft.general.check_for_updates = *checked;
            this.settings.refresh_validation();
            cx.notify();
        }),
    ));

    div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(card)
        .child(updates)
}

fn render_video_section(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let cfg = &app.settings.draft.video;
    let adv = app.settings.is_advanced();
    let hw = &app.settings.hardware;

    let mut monitor_chips = vec![option(
        ("vid-mon-primary", 0usize),
        "Primary monitor",
        matches!(cfg.capture_target, CaptureTarget::PrimaryMonitor),
        cx.listener(|this, _, _, cx| {
            this.settings.draft.video.capture_target = CaptureTarget::PrimaryMonitor;
            this.settings.refresh_validation();
            cx.notify();
        }),
    )];

    for (idx, mon) in hw.monitors.iter().enumerate() {
        let id = mon.id.clone();
        let selected =
            matches!(&cfg.capture_target, CaptureTarget::MonitorId(cur) if cur == &mon.id);
        let hdr_tag = if mon.is_hdr { ", HDR" } else { "" };
        let label = format!(
            "{} ({}×{} {}Hz{hdr_tag})",
            mon.name, mon.width, mon.height, mon.refresh_hz
        );
        monitor_chips.push(option(
            ("vid-mon-item", idx + 1),
            label,
            selected,
            cx.listener(move |this, _, _, cx| {
                this.settings.draft.video.capture_target = CaptureTarget::MonitorId(id.clone());
                this.settings.refresh_validation();
                cx.notify();
            }),
        ));
    }

    let fps_chips = [30u32, 60, 120, 144, 240]
        .into_iter()
        .map(|fps| {
            option(
                ("vid-fps-chip", fps as usize),
                format!("{fps} fps"),
                cfg.fps == fps,
                cx.listener(move |this, _, _, cx| {
                    this.settings.draft.video.fps = fps;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            )
        })
        .collect::<Vec<_>>();

    let res_presets: &[(Option<(u32, u32)>, &str)] = &[
        (None, "Native"),
        (Some((1280, 720)), "720p"),
        (Some((1920, 1080)), "1080p"),
        (Some((2560, 1440)), "1440p"),
    ];
    let current_res = cfg.output_width.zip(cfg.output_height);
    let res_chips = res_presets
        .iter()
        .enumerate()
        .map(|(idx, &(dims, label))| {
            option(
                ("vid-res-chip", idx),
                label,
                current_res == dims,
                cx.listener(move |this, _, _, cx| {
                    this.settings.draft.video.output_width = dims.map(|(w, _)| w);
                    this.settings.draft.video.output_height = dims.map(|(_, h)| h);
                    this.settings_inputs_need_sync = true;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            )
        })
        .collect::<Vec<_>>();

    let card = section("Capture")
        .child(field_row(
            "Monitor",
            Some("One monitor is recorded at a time."),
            app.settings.field_error("video.capture_target"),
            option_group(monitor_chips),
        ))
        .child(field_row(
            "Frame rate",
            Some("15 to 240 frames per second."),
            app.settings.field_error("video.fps"),
            option_group(fps_chips),
        ))
        .child(field_row(
            "Resolution",
            Some("Scaled on the GPU when it differs from the monitor."),
            None,
            option_group(res_chips),
        ));

    let mut out = div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(card);

    if adv {
        let adv_card = section("Advanced")
            .child(input_field_box(
                "Custom width",
                &app.settings_output_width_input,
                app.settings.field_error("video.output_width"),
                160.0,
            ))
            .child(input_field_box(
                "Custom height",
                &app.settings_output_height_input,
                app.settings.field_error("video.output_height"),
                160.0,
            ))
            .child(setting_switch_row(
                "vid-capture-cursor",
                "Capture mouse cursor",
                "Shows the mouse cursor in desktop and game recordings.",
                cfg.capture_cursor,
                cx.listener(|this, checked: &bool, _, cx| {
                    this.settings.draft.video.capture_cursor = *checked;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            ));

        out = out.child(adv_card);
    }

    out
}

fn render_encoder_section(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let cfg = &app.settings.draft.encoder;
    let adv = app.settings.is_advanced();
    let hw = &app.settings.hardware;

    // GPU adapter chips
    let mut gpu_chips = vec![option(
        ("enc-gpu-auto", 0usize),
        "Automatic",
        cfg.preferred_adapter_luid.is_none(),
        cx.listener(|this, _, _, cx| {
            this.settings.draft.encoder.preferred_adapter_luid = None;
            this.settings.refresh_validation();
            cx.notify();
        }),
    )];
    for (idx, adapter) in hw.adapters.iter().enumerate() {
        let luid = adapter.luid;
        let label = format!(
            "{} ({}, {} MB)",
            adapter.name, adapter.vendor, adapter.dedicated_vram_mb
        );
        gpu_chips.push(option(
            ("enc-gpu-item", idx + 1),
            label,
            cfg.preferred_adapter_luid == Some(luid),
            cx.listener(move |this, _, _, cx| {
                this.settings.draft.encoder.preferred_adapter_luid = Some(luid);
                this.settings.refresh_validation();
                cx.notify();
            }),
        ));
    }

    // Supported video codecs for selected GPU & backend
    let codec_chips = hw
        .codecs_for_backend(cfg.preferred_adapter_luid, cfg.backend)
        .into_iter()
        .enumerate()
        .map(|(idx, codec)| {
            option(
                ("enc-codec-chip", idx),
                codec.to_string(),
                cfg.codec == codec,
                cx.listener(move |this, _, _, cx| {
                    this.settings.draft.encoder.codec = codec;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            )
        })
        .collect::<Vec<_>>();

    let mut base_card = section("Encoder")
        .child(field_row(
            "Graphics card",
            Some("Capture and encoding are matched on hybrid laptops."),
            None,
            option_group(gpu_chips),
        ))
        .child(field_row(
            "Video codec",
            Some("HEVC and AV1 make smaller files."),
            None,
            option_group(codec_chips),
        ));

    if !adv {
        let presets: &[(u8, u32, &str)] = &[
            (18, 35_000, "High quality"),
            (20, 20_000, "Balanced"),
            (24, 12_000, "Small file"),
        ];
        let preset_chips = presets
            .iter()
            .enumerate()
            .map(|(idx, &(cqp, bitrate, label))| {
                let selected = cfg.rate_control == RateControl::Cqp && cfg.cqp == cqp;
                option(
                    ("enc-simple-preset", idx),
                    label,
                    selected,
                    cx.listener(move |this, _, _, cx| {
                        this.settings.draft.encoder.rate_control = RateControl::Cqp;
                        this.settings.draft.encoder.cqp = cqp;
                        this.settings.draft.encoder.bitrate_kbps = bitrate;
                        this.settings_inputs_need_sync = true;
                        this.settings.refresh_validation();
                        cx.notify();
                    }),
                )
            })
            .collect::<Vec<_>>();

        base_card = base_card.child(field_row(
            "Quality",
            Some("Advanced mode has bitrate and preset options."),
            app.settings.field_error("encoder.cqp"),
            option_group(preset_chips),
        ));
    }

    let mut out = div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(base_card);

    // Surface AMD / Intel V1.1 roadmap banner clearly whenever AMD/Intel GPU is present.
    for (vendor, name) in [(GpuVendor::Amd, "AMD"), (GpuVendor::Intel, "Intel")] {
        if hw.has_vendor(vendor) {
            out = out.child(note(format!(
                "{name} cards encode through Media Foundation. Direct support is planned for V1.1."
            )));
        }
    }

    if adv {
        let mut backend_chips = vec![option(
            ("enc-backend-auto", 0usize),
            "Automatic",
            cfg.backend.is_none(),
            cx.listener(|this, _, _, cx| {
                this.settings.draft.encoder.backend = None;
                this.settings.refresh_validation();
                cx.notify();
            }),
        )];

        for (idx, (backend, vendor)) in hw
            .available_backends_for_adapter(cfg.preferred_adapter_luid)
            .into_iter()
            .enumerate()
        {
            let label = SettingsEditorState::encoder_backend_label(backend, vendor);
            if SettingsEditorState::is_backend_selectable_v1(backend) {
                backend_chips.push(option(
                    ("enc-backend-item", idx + 1),
                    label,
                    cfg.backend == Some(backend),
                    cx.listener(move |this, _, _, cx| {
                        this.settings.draft.encoder.backend = Some(backend);
                        this.settings.refresh_validation();
                        cx.notify();
                    }),
                ));
            } else {
                backend_chips.push(
                    unavailable_option(("enc-backend-roadmap", idx + 1), label, false)
                        .tooltip("Planned for V1.1"),
                );
            }
        }

        let rc_chips = [
            (RateControl::Cqp, "CQP"),
            (RateControl::Cbr, "CBR"),
            (RateControl::Vbr, "VBR"),
        ]
        .into_iter()
        .enumerate()
        .map(|(idx, (rc, label))| {
            option(
                ("enc-rc-chip", idx),
                label,
                cfg.rate_control == rc,
                cx.listener(move |this, _, _, cx| {
                    this.settings.draft.encoder.rate_control = rc;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            )
        })
        .collect::<Vec<_>>();

        let kf_chips = [1u32, 2, 3, 4, 5, 10]
            .into_iter()
            .map(|secs| {
                option(
                    ("enc-kf-chip", secs as usize),
                    format!("{secs} s"),
                    cfg.keyframe_interval_secs == secs,
                    cx.listener(move |this, _, _, cx| {
                        this.settings.draft.encoder.keyframe_interval_secs = secs;
                        this.settings.refresh_validation();
                        cx.notify();
                    }),
                )
            })
            .collect::<Vec<_>>();

        let mut adv_card = section("Rate control")
            .child(field_row(
                "Backend",
                Some("Falls back to Media Foundation if NVENC is unavailable."),
                None,
                option_group(backend_chips),
            ))
            .child(field_row(
                "Mode",
                Some("Constant quality, constant bitrate, or variable bitrate."),
                None,
                option_group(rc_chips),
            ))
            .child(input_field_box(
                "CQP value (1 to 51)",
                &app.settings_cqp_input,
                app.settings.field_error("encoder.cqp"),
                160.0,
            ))
            .child(input_field_box(
                "Bitrate (kbps)",
                &app.settings_bitrate_input,
                app.settings.field_error("encoder.bitrate_kbps"),
                180.0,
            ))
            .child(input_field_box(
                "Maximum bitrate (kbps)",
                &app.settings_max_bitrate_input,
                app.settings.field_error("encoder.max_bitrate_kbps"),
                180.0,
            ))
            .child(field_row(
                "Keyframe interval",
                Some("Lossless trims start on a keyframe."),
                app.settings.field_error("encoder.keyframe_interval_secs"),
                option_group(kf_chips),
            ));

        // Vendor-specific panels
        let show_nvenc = matches!(cfg.backend, None | Some(EncoderBackendKind::NvencNative));
        if show_nvenc {
            adv_card = adv_card.child(render_nvenc_subpanel(app, cx));
        }

        let show_hmft = matches!(
            cfg.backend,
            None | Some(EncoderBackendKind::MediaFoundationHmft)
        );
        if show_hmft {
            adv_card = adv_card.child(render_hmft_subpanel(app, cx));
        }

        out = out.child(adv_card);
    }

    out
}

fn render_nvenc_subpanel(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let nv = &app.settings.draft.encoder.nvenc;
    let preset_chips = [
        NvencPreset::P1,
        NvencPreset::P2,
        NvencPreset::P3,
        NvencPreset::P4,
        NvencPreset::P5,
        NvencPreset::P6,
        NvencPreset::P7,
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, preset)| {
        option(
            ("nvenc-preset-chip", idx),
            preset.to_string(),
            nv.preset == preset,
            cx.listener(move |this, _, _, cx| {
                this.settings.draft.encoder.nvenc.preset = preset;
                this.settings.refresh_validation();
                cx.notify();
            }),
        )
    })
    .collect::<Vec<_>>();

    let tuning_chips = [
        (NvencTuning::HighQuality, "High quality"),
        (NvencTuning::LowLatency, "Low latency"),
        (NvencTuning::UltraLowLatency, "Ultra low latency"),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (tuning, label))| {
        option(
            ("nvenc-tuning-chip", idx),
            label,
            nv.tuning == tuning,
            cx.listener(move |this, _, _, cx| {
                this.settings.draft.encoder.nvenc.tuning = tuning;
                this.settings.refresh_validation();
                cx.notify();
            }),
        )
    })
    .collect::<Vec<_>>();

    let mp_chips = [
        (NvencMultipass::Disabled, "Off"),
        (NvencMultipass::QuarterResolution, "Quarter resolution"),
        (NvencMultipass::FullResolution, "Full resolution"),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (mp, label))| {
        option(
            ("nvenc-mp-chip", idx),
            label,
            nv.multipass == mp,
            cx.listener(move |this, _, _, cx| {
                this.settings.draft.encoder.nvenc.multipass = mp;
                this.settings.refresh_validation();
                cx.notify();
            }),
        )
    })
    .collect::<Vec<_>>();

    let bframe_chips = (0u8..=4)
        .map(|bf| {
            option(
                ("nvenc-bf-chip", bf as usize),
                bf.to_string(),
                nv.b_frames == bf,
                cx.listener(move |this, _, _, cx| {
                    this.settings.draft.encoder.nvenc.b_frames = bf;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            )
        })
        .collect::<Vec<_>>();

    section("NVIDIA NVENC")
        .child(field_row(
            "Preset",
            Some("P1 is fastest, P7 has the highest quality."),
            None,
            option_group(preset_chips),
        ))
        .child(field_row("Tuning", None, None, option_group(tuning_chips)))
        .child(field_row("Multipass", None, None, option_group(mp_chips)))
        .child(field_row(
            "B-frames",
            None,
            app.settings.field_error("encoder.nvenc.b_frames"),
            option_group(bframe_chips),
        ))
        .child(setting_switch_row(
            "nvenc-lookahead",
            "Lookahead",
            "Analyzes upcoming frames to place B-frames dynamically.",
            nv.lookahead,
            cx.listener(|this, checked: &bool, _, cx| {
                this.settings.draft.encoder.nvenc.lookahead = *checked;
                this.settings.refresh_validation();
                cx.notify();
            }),
        ))
        .child(setting_switch_row(
            "nvenc-aq",
            "Adaptive quantization",
            "Improves dark scenes and detail at low bitrates.",
            nv.psycho_visual_aq,
            cx.listener(|this, checked: &bool, _, cx| {
                this.settings.draft.encoder.nvenc.psycho_visual_aq = *checked;
                this.settings.refresh_validation();
                cx.notify();
            }),
        ))
}

fn render_hmft_subpanel(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let hmft = &app.settings.draft.encoder.hmft;

    let qvs_chips = [0u8, 25, 50, 75, 100]
        .into_iter()
        .map(|val| {
            option(
                ("hmft-qvs-chip", val as usize),
                val.to_string(),
                hmft.quality_vs_speed == val,
                cx.listener(move |this, _, _, cx| {
                    this.settings.draft.encoder.hmft.quality_vs_speed = val;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            )
        })
        .collect::<Vec<_>>();

    let profile_chips = [
        (VideoProfile::Auto, "Automatic"),
        (VideoProfile::Main, "Main"),
        (VideoProfile::High, "High"),
        (VideoProfile::Main10, "Main10"),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (profile, label))| {
        option(
            ("hmft-profile-chip", idx),
            label,
            hmft.profile == profile,
            cx.listener(move |this, _, _, cx| {
                this.settings.draft.encoder.hmft.profile = profile;
                this.settings.refresh_validation();
                cx.notify();
            }),
        )
    })
    .collect::<Vec<_>>();

    let bframe_chips = (0u8..=4)
        .map(|bf| {
            option(
                ("hmft-bf-chip", bf as usize),
                bf.to_string(),
                hmft.b_frames == bf,
                cx.listener(move |this, _, _, cx| {
                    this.settings.draft.encoder.hmft.b_frames = bf;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            )
        })
        .collect::<Vec<_>>();

    section("Media Foundation")
        .child(field_row(
            "Quality",
            Some("0 is fastest, 100 has the highest quality."),
            app.settings.field_error("encoder.hmft.quality_vs_speed"),
            option_group(qvs_chips),
        ))
        .child(field_row(
            "Profile",
            None,
            None,
            option_group(profile_chips),
        ))
        .child(field_row(
            "B-frames",
            None,
            app.settings.field_error("encoder.hmft.b_frames"),
            option_group(bframe_chips),
        ))
        .child(setting_switch_row(
            "hmft-low-latency",
            "Low latency mode",
            "Shortens encoder delay at some cost in quality.",
            hmft.low_latency,
            cx.listener(|this, checked: &bool, _, cx| {
                this.settings.draft.encoder.hmft.low_latency = *checked;
                this.settings.refresh_validation();
                cx.notify();
            }),
        ))
}

fn render_audio_section(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let audio = &app.settings.draft.audio;
    let adv = app.settings.is_advanced();
    let show_matrix = app.settings.show_audio_track_matrix();
    let loopback_ok = app.settings.can_add_process_loopback();

    let mode_chips = vec![
        option(
            ("aud-mode-single", 0usize),
            "Single track",
            audio.mode == AudioMode::SingleMix,
            cx.listener(|this, _, _, cx| {
                this.settings.set_audio_mode(AudioMode::SingleMix);
                cx.notify();
            }),
        ),
        option(
            ("aud-mode-multi", 1usize),
            "Six tracks",
            audio.mode == AudioMode::MultiTrack,
            cx.listener(|this, _, _, cx| {
                this.settings.set_audio_mode(AudioMode::MultiTrack);
                cx.notify();
            }),
        ),
    ];

    let mut out =
        div()
            .flex()
            .flex_col()
            .gap(px(theme::space_lg()))
            .child(section("Tracks").child(field_row(
                "Recording mode",
                Some("Mix everything into one track, or route sources to six."),
                app.settings.field_error("audio.sources"),
                option_group(mode_chips),
            )));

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
                cx.listener(|this, _, _, cx| {
                    this.settings.draft.audio.codec = AudioCodec::Aac;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            ),
            unavailable_option(
                ("aud-codec-chip", 1usize),
                "Opus, planned",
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
                    cx.listener(move |this, _, _, cx| {
                        this.settings.draft.audio.sample_rate = sr;
                        this.settings.refresh_validation();
                        cx.notify();
                    }),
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
                    cx.listener(move |this, _, _, cx| {
                        this.settings.draft.audio.bitrate_kbps = br;
                        this.settings.refresh_validation();
                        cx.notify();
                    }),
                )
            })
            .collect::<Vec<_>>();

        out = out.child(
            section("Audio encoding")
                .child(field_row(
                    "Codec",
                    None,
                    app.settings.field_error("audio.codec"),
                    option_group(codec_chips),
                ))
                .child(field_row(
                    "Sample rate",
                    None,
                    app.settings.field_error("audio.sample_rate"),
                    option_group(sr_chips),
                ))
                .child(field_row(
                    "Bitrate per track",
                    None,
                    app.settings.field_error("audio.bitrate_kbps"),
                    option_group(br_chips),
                )),
        );
    }

    out
}

fn render_audio_source_row(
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
                    text_key(("aud-src-remove", idx), "Remove").on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Err(err) = this.settings.remove_app_process_include(idx) {
                                this.settings.status_notice = Some((true, err.to_string()));
                            }
                            cx.notify();
                        },
                    ))
                }))
                .child(
                    Switch::new(("aud-src-mute", idx))
                        .label(if muted { "Muted" } else { "On" })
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
                "System default",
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
                "Output device",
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
                "System default",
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
                "Input device",
                None,
                None,
                option_group(dev_chips),
            ));

            if adv {
                let gate_opts: &[(Option<f32>, &str)] = &[
                    (None, "Off"),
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
                    "Noise gate",
                    None,
                    app.settings
                        .field_error(&format!("audio.sources[{idx}].noise_gate_db")),
                    option_group(gate_chips),
                ));
            }
        }
        AudioSourceConfig::AppProcessInclude { .. } => {}
    }

    box_el.child(field_row("Gain", None, gain_err, option_group(gain_chips)))
}

fn render_six_track_matrix(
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
            .child("Source")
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
                    let title = name.clone();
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

    section("Track routing")
        .child(note("Pick the tracks each source is recorded to."))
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

fn render_process_loopback_card(
    app: &RetraceApp,
    supported: bool,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let mut card = section("Per-app audio");

    if !supported {
        card = card.child(notice(
            "process-loopback-os-warning",
            NoticeKind::Warning,
            PROCESS_LOOPBACK_MIN_OS_TOOLTIP.to_string(),
        ));
    }

    let exclude_current = app
        .settings
        .desktop_exclude_process()
        .map(|s| format!("{s} is left out."))
        .unwrap_or_else(|| "No app is excluded.".to_string());

    let mut exclude_btn = key("apply-desktop-exclude-btn", "Exclude")
        .off_when(!supported)
        .on_click(cx.listener(|this, _, _, cx| {
            let name = this
                .settings_desktop_exclude_input
                .read(cx)
                .value()
                .to_string();
            if let Err(err) = this.settings.set_desktop_exclude_process(Some(name)) {
                this.settings.status_notice = Some((true, err.to_string()));
            }
            cx.notify();
        }));
    if !supported {
        exclude_btn = exclude_btn.tooltip(PROCESS_LOOPBACK_MIN_OS_TOOLTIP);
    }

    let mut add_btn = key("add-app-loopback-btn", "Add app")
        .off_when(!supported)
        .on_click(cx.listener(|this, _, _, cx| {
            let name = this.settings_app_include_input.read(cx).value().to_string();
            match this.settings.add_app_process_include(name) {
                Ok(()) => {
                    this.settings_clear_app_input_pending = true;
                }
                Err(err) => {
                    this.settings.status_notice = Some((true, err.to_string()));
                }
            }
            cx.notify();
        }));
    if !supported {
        add_btn = add_btn.tooltip(PROCESS_LOOPBACK_MIN_OS_TOOLTIP);
    }

    // Tooltips on disabled inputs need a wrapper that still receives the pointer.
    let app_input = |id: &'static str, input: &Entity<InputState>| {
        div()
            .id(id)
            .flex_1()
            .min_w(px(180.0))
            .max_w(px(300.0))
            .when_tooltip_if(!supported, PROCESS_LOOPBACK_MIN_OS_TOOLTIP)
            .child(Input::new(input).disabled(!supported).cleanable(supported))
    };
    let control_row = || div().flex().items_center().gap(px(theme::space_sm()));

    card.child(field_row(
        "Leave out one app",
        Some("Its sound is removed from system audio."),
        None,
        div()
            .flex()
            .flex_col()
            .gap(px(theme::space_xs()))
            .child(
                control_row()
                    .child(app_input(
                        "desktop-exclude-input-wrap",
                        &app.settings_desktop_exclude_input,
                    ))
                    .child(exclude_btn)
                    .children(app.settings.desktop_exclude_process().is_some().then(|| {
                        text_key("clear-desktop-exclude-btn", "Clear").on_click(cx.listener(
                            |this, _, _, cx| {
                                let _ = this.settings.set_desktop_exclude_process(None);
                                this.settings_inputs_need_sync = true;
                                cx.notify();
                            },
                        ))
                    })),
            )
            .child(note(exclude_current)),
    ))
    .child(field_row(
        "Add an app",
        Some("Records it as its own source."),
        None,
        control_row()
            .child(app_input(
                "app-include-input-wrap",
                &app.settings_app_include_input,
            ))
            .child(add_btn),
    ))
}

fn render_replay_section(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let replay = &app.settings.draft.replay;
    let adv = app.settings.is_advanced();

    let dur_chips = [30u32, 60, 120, 300, 600]
        .into_iter()
        .map(|secs| {
            option(
                ("rep-dur-chip", secs as usize),
                format_span(secs),
                replay.duration_secs == secs,
                cx.listener(move |this, _, _, cx| {
                    this.settings.draft.replay.duration_secs = secs;
                    this.settings_inputs_need_sync = true;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            )
        })
        .collect::<Vec<_>>();

    let space_chips = [None, Some(10), Some(25), Some(50), Some(100), Some(250)]
        .into_iter()
        // A value written into the config file by hand.
        .chain(
            replay
                .max_clips_gb
                .filter(|gb| ![10, 25, 50, 100, 250].contains(gb))
                .map(Some),
        )
        .map(|limit: Option<u32>| {
            option(
                ("rep-space-chip", limit.unwrap_or(0) as usize),
                limit.map_or("No limit".to_string(), |gb| format!("{gb} GB")),
                replay.max_clips_gb == limit,
                cx.listener(move |this, _, _, cx| {
                    this.settings.draft.replay.max_clips_gb = limit;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            )
        })
        .collect::<Vec<_>>();

    let container_chips = [
        (ContainerFormat::Fmp4, "MP4, crash-safe"),
        (ContainerFormat::Mkv, "MKV"),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (fmt, label))| {
        option(
            ("rep-container-chip", idx),
            label,
            replay.container == fmt,
            cx.listener(move |this, _, _, cx| {
                this.settings.draft.replay.container = fmt;
                this.settings.refresh_validation();
                cx.notify();
            }),
        )
    })
    .collect::<Vec<_>>();

    let mut out = div().flex().flex_col().gap(px(theme::space_lg())).child(
        section("Replay")
            .child(field_row(
                "Replay length",
                Some("15 to 600 seconds. Written to disk only when you save a clip."),
                app.settings.field_error("replay.duration_secs"),
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(theme::space_sm()))
                    .child(option_group(dur_chips))
                    .child(
                        div()
                            .w(px(100.0))
                            .child(Input::new(&app.settings_duration_input)),
                    ),
            ))
            .child(field_row(
                "File format",
                None,
                None,
                option_group(container_chips),
            ))
            .child(input_field_box(
                "Clips folder",
                &app.settings_output_dir_input,
                app.settings.field_error("replay.output_dir"),
                460.0,
            ))
            .child(field_row(
                "Space for clips",
                Some(
                    "Over the limit, saving a clip deletes the oldest ones for good, not to the \
                     Recycle Bin. Clips you keep, trimmed copies, and clips from older versions \
                     stay.",
                ),
                app.settings.field_error("replay.max_clips_gb"),
                option_group(space_chips),
            )),
    );

    if adv {
        let mem_chips = [256u32, 512, 1024, 2048, 4096]
            .into_iter()
            .map(|mb| {
                option(
                    ("rep-mem-chip", mb as usize),
                    format!("{mb} MB"),
                    replay.max_memory_mb == mb,
                    cx.listener(move |this, _, _, cx| {
                        this.settings.draft.replay.max_memory_mb = mb;
                        this.settings_inputs_need_sync = true;
                        this.settings.refresh_validation();
                        cx.notify();
                    }),
                )
            })
            .collect::<Vec<_>>();

        out = out.child(
            section("Advanced")
                .child(field_row(
                    "Memory limit",
                    Some("128 to 8192 MB. The oldest recording is dropped at the limit."),
                    app.settings.field_error("replay.max_memory_mb"),
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(theme::space_sm()))
                        .child(option_group(mem_chips))
                        .child(
                            div()
                                .w(px(110.0))
                                .child(Input::new(&app.settings_max_memory_input)),
                        ),
                ))
                .child(input_field_box(
                    "File name ({date}, {time}, {app})",
                    &app.settings_filename_template_input,
                    app.settings.field_error("replay.filename_template"),
                    360.0,
                ))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme::text_secondary())
                        .child(format!("Preview: {}", app.settings.filename_preview())),
                ),
        );
    }

    out
}

fn hotkey_recorder_row(
    app: &RetraceApp,
    slot: HotkeyCaptureSlot,
    label: &'static str,
    description: &'static str,
    current_value: Option<&str>,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let listening = app.active_hotkey_capture == Some(slot);
    let capture_err = app
        .hotkey_capture_error
        .as_ref()
        .filter(|(s, _)| *s == slot)
        .map(|(_, msg)| msg.as_str());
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
        "Press the keys, or Esc to cancel".to_string()
    } else if let Some(val) = current_value.filter(|v| !v.trim().is_empty()) {
        val.to_string()
    } else {
        "Not set".to_string()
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
            text_key(("hotkey-cancel", slot as usize), "Cancel").on_click(cx.listener(
                |this, _, _, cx| {
                    this.cancel_hotkey_capture(cx);
                },
            )),
        );
    } else if slot.is_optional() && current_value.is_some() {
        controls = controls.child(text_key(("hotkey-clear", slot as usize), "Clear").on_click(
            cx.listener(move |this, _, _, cx| {
                this.apply_hotkey_chord(slot, None, cx);
            }),
        ));
    }

    if let Some(state) = avail_badge {
        let (color, text) = match state {
            HotkeyAvailabilityState::Checking => (theme::text_secondary(), "Checking".to_string()),
            HotkeyAvailabilityState::Available => (theme::text_primary(), "Available".to_string()),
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

fn render_hotkeys_section(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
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

    let mut card = section("Hotkeys")
        .child(hotkey_recorder_row(
            app,
            HotkeyCaptureSlot::SaveReplay,
            "Save clip",
            "Click the box, then press the keys.",
            Some(hk.save_replay.as_str()),
            cx,
        ))
        .child(field_row(
            "Suggestions",
            Some("Rarely used by other apps."),
            None,
            option_group(recommended_chips),
        ));

    let replay_secs = app.settings.draft.replay.duration_secs;
    let mut save_last = section("Save a fixed length");
    for (slot, label) in
        HotkeyCaptureSlot::SAVE_LAST
            .into_iter()
            .zip(["Last 30 s", "Last minute", "Last 5 min"])
    {
        let description = if slot.save_last_secs().is_some_and(|secs| secs > replay_secs) {
            "Longer than your replay length, so it saves the whole replay."
        } else {
            "Optional. Backspace removes it."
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

    if let Some(conflict) = app.state.hotkey_conflict_banner() {
        card = card.child(notice(
            "hotkey-section-conflict",
            NoticeKind::Warning,
            format!("Another app uses this hotkey. {conflict} Choose a different one above."),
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
            section("More hotkeys")
                .child(hotkey_recorder_row(
                    app,
                    HotkeyCaptureSlot::ToggleBuffer,
                    "Start or stop recording",
                    "Optional. Backspace removes it.",
                    hk.toggle_buffer.as_deref(),
                    cx,
                ))
                .child(hotkey_recorder_row(
                    app,
                    HotkeyCaptureSlot::ToggleMicMute,
                    "Mute microphone",
                    "Optional. Backspace removes it.",
                    hk.toggle_mic_mute.as_deref(),
                    cx,
                ))
                .child(setting_switch_row(
                    "hk-raw-input",
                    "Raw input fallback",
                    "Detects the hotkey even when another app has claimed it.",
                    hk.use_raw_input_fallback,
                    cx.listener(|this, checked: &bool, _, cx| {
                        this.settings.draft.hotkeys.use_raw_input_fallback = *checked;
                        this.settings.refresh_validation();
                        cx.notify();
                    }),
                )),
        );
    }

    out.child(render_clip_keys())
}

/// Keys on the Clips page and what they do. [`RetraceApp::handle_clips_key`] acts on them.
const CLIP_KEYS: [(&str, &str); 16] = [
    ("Space", "Play or pause"),
    ("Left, Right", "Move 5 s, or 1 s with Shift"),
    ("Up, Down", "Previous or next clip"),
    ("I, O", "Start or end the trim here"),
    ("F", "Full screen"),
    ("M", "Mute"),
    ("Enter", "Open the clip in the grid"),
    ("Esc", "Back, or clear the selection"),
    ("Ctrl+F", "Search"),
    ("Ctrl+C", "Copy the file"),
    ("K", "Always keep"),
    ("Delete", "Delete"),
    ("Ctrl+Z", "Bring back deleted clips"),
    ("Ctrl+Click", "Select one more clip"),
    ("Shift+Click", "Select every clip up to this one"),
    ("Ctrl+A", "Select all"),
];

fn render_clip_keys() -> impl IntoElement {
    let half = CLIP_KEYS.len() / 2;
    let columns = CLIP_KEYS.chunks(half).map(|keys| {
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
    section("On the Clips page").child(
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

fn render_notifications_section(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let notif = &app.settings.draft.notifications;
    let adv = app.settings.is_advanced();

    let corner_chips = [
        (NotificationCorner::TopLeft, "Top left"),
        (NotificationCorner::TopRight, "Top right"),
        (NotificationCorner::BottomLeft, "Bottom left"),
        (NotificationCorner::BottomRight, "Bottom right"),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (corner, label))| {
        option(
            ("notif-corner-chip", idx),
            label,
            notif.corner == corner,
            cx.listener(move |this, _, _, cx| {
                this.settings.draft.notifications.corner = corner;
                this.settings.refresh_validation();
                cx.notify();
            }),
        )
    })
    .collect::<Vec<_>>();

    let mut out = div().flex().flex_col().gap(px(theme::space_lg())).child(
        section("When a clip is saved")
            .child(setting_switch_row(
                "notif-overlay",
                "Show a corner notification",
                "Clicks pass through it, and it never takes focus.",
                notif.overlay_enabled,
                cx.listener(|this, checked: &bool, _, cx| {
                    this.settings.draft.notifications.overlay_enabled = *checked;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            ))
            .child(field_row("Corner", None, None, option_group(corner_chips)))
            .child(setting_switch_row(
                "notif-chime",
                "Play a sound",
                "Three quick notes.",
                notif.chime_enabled,
                cx.listener(|this, checked: &bool, _, cx| {
                    this.settings.draft.notifications.chime_enabled = *checked;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            )),
    );

    if adv {
        let vol_chips = [0.2f32, 0.4, 0.6, 0.8, 1.0]
            .into_iter()
            .enumerate()
            .map(|(idx, vol)| {
                option(
                    ("notif-vol-chip", idx),
                    format!("{}%", (vol * 100.0).round() as u32),
                    (notif.chime_volume - vol).abs() < 0.05,
                    cx.listener(move |this, _, _, cx| {
                        this.settings.draft.notifications.chime_volume = vol;
                        this.settings.refresh_validation();
                        cx.notify();
                    }),
                )
            })
            .collect::<Vec<_>>();

        out = out.child(
            section("Advanced")
                .child(input_field_box(
                    "Duration (500 to 10000 ms)",
                    &app.settings_notif_duration_input,
                    app.settings.field_error("notifications.duration_ms"),
                    200.0,
                ))
                .child(field_row(
                    "Sound volume",
                    None,
                    app.settings.field_error("notifications.chime_volume"),
                    option_group(vol_chips),
                )),
        );
    }

    out
}

fn render_sticky_bottom_bar(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let connected = app.state.connection_status.is_connected();
    let config_loaded = app.state.config_loaded;
    let can_apply = app.settings.can_apply(connected, config_loaded);
    let can_revert = app.settings.dirty && !app.settings.save_in_flight;
    let err_count = app.settings.validation_errors.len();

    let (status_color, status_text) = if !connected {
        (
            NoticeKind::Warning.color(),
            "The engine is not connected, so changes cannot be saved.".to_string(),
        )
    } else if !config_loaded {
        (
            theme::text_secondary(),
            "Loading settings from the engine".to_string(),
        )
    } else if err_count > 0 {
        let text = match err_count {
            1 => "Fix 1 setting before saving.".to_string(),
            n => format!("Fix {n} settings before saving."),
        };
        (NoticeKind::Error.color(), text)
    } else if let Some((is_err, ref msg)) = app.settings.status_notice {
        let kind = if is_err {
            NoticeKind::Error
        } else {
            NoticeKind::Info
        };
        (kind.color(), msg.clone())
    } else if app.settings.dirty {
        (
            theme::text_primary(),
            "You have unsaved changes.".to_string(),
        )
    } else {
        (theme::text_secondary(), "All changes saved.".to_string())
    };

    let apply_label = if app.settings.save_in_flight {
        "Saving"
    } else {
        "Save changes"
    };

    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::space_md()))
        .flex_shrink_0()
        .w_full()
        .px(px(theme::space_xl()))
        .py(px(theme::space_md()))
        .bg(theme::bg_panel())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .text_color(status_color)
                .child(status_text),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_sm()))
                .flex_shrink_0()
                .child(
                    text_key("settings-revert-btn", "Revert")
                        .disabled(!can_revert)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.revert_settings(cx);
                        })),
                )
                .child(
                    main_key("settings-apply-btn", apply_label)
                        .off_when(!can_apply)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.apply_settings(cx);
                        })),
                ),
        )
}

/// A titled group of settings rows.
fn section(title: &'static str) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .pt(px(theme::space_lg()))
        .child(group_title(title).pb(px(theme::space_md())))
}

/// Label, description, and error on the left, control on the right.
fn field_row(
    label: &'static str,
    hint: Option<&'static str>,
    error: Option<&str>,
    control: impl IntoElement,
) -> gpui_kit::Div {
    div()
        .flex()
        .items_start()
        .gap(px(theme::space_xl()))
        .w_full()
        .py(px(theme::space_md()))
        .border_t_1()
        .border_color(theme::line())
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .w(px(LABEL_WIDTH_PX))
                .flex_shrink_0()
                .pt(px(7.0))
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label))
                .children(hint.map(note))
                .children(
                    error.map(|e| note(e.to_string()).text_color(theme::hex(theme::ERROR_TEXT))),
                ),
        )
        .child(div().flex_1().min_w_0().child(control))
}

fn input_field_box(
    label: &'static str,
    input: &Entity<InputState>,
    error: Option<&str>,
    max_width_px: f32,
) -> impl IntoElement {
    field_row(
        label,
        None,
        error,
        div()
            .w_full()
            .max_w(px(max_width_px))
            .child(Input::new(input)),
    )
}

fn setting_switch_row(
    id: &'static str,
    title: &'static str,
    desc: &'static str,
    checked: bool,
    on_click: impl Fn(&bool, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::space_xl()))
        .py(px(theme::space_md()))
        .border_t_1()
        .border_color(theme::line())
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .flex_1()
                .min_w_0()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                .child(note(desc)),
        )
        .child(Switch::new(id).checked(checked).on_click(on_click))
}

trait OptionalTooltipExt: StatefulInteractiveElement + Sized {
    fn when_tooltip_if(self, condition: bool, text: &'static str) -> Self {
        if condition {
            self.tooltip(move |win, cx| Tooltip::new(text).build(win, cx))
        } else {
            self
        }
    }
}

impl<T: StatefulInteractiveElement> OptionalTooltipExt for T {}
