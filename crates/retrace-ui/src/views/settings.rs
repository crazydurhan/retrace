//! Settings view with 8 sections (including `Appearance` GUI customization),
//! `Simple | Advanced` toggle, hardware-populated selectors, 6-track audio matrix,
//! OS-gated Process Loopback controls, interactive press-a-key hotkey recorder,
//! live validation badges, and sticky apply/revert bar.

use gpui_kit::component::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyElement, Context, Entity, InteractiveElement, IntoElement, ParentElement, Rgba,
    StatefulInteractiveElement, Styled, div, px,
};
use retrace_config::{
    AccentColor, AudioMode, AudioSourceConfig, CornerRadiusStyle, MAX_AUDIO_TRACKS,
    NotificationCorner, NvencMultipass, NvencPreset, NvencTuning, ScaleFilter, SettingsMode,
    ThemePreset, UiConfig, UiDensity, VideoProfile,
};
use retrace_core::{
    AudioCodec, CaptureTarget, ContainerFormat, EncoderBackendKind, GpuVendor, RateControl,
};
use retrace_ui::settings::{
    HotkeyAvailabilityState, HotkeyCaptureSlot, PROCESS_LOOPBACK_MIN_OS_TOOLTIP,
    SettingsEditorState, SettingsSection, V1_1_AMD_AMF_LABEL, V1_1_INTEL_ONEVPL_LABEL,
};
use retrace_ui::theme;

use crate::app::RetraceApp;

const RAIL_WIDTH_PX: f32 = 216.0;

/// Renders the full Settings panel with left rail, header toggle, scrollable form,
/// and sticky save/revert bar sized to fit cleanly down to `920×620`.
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
                .child(render_section_rail(&app.settings, cx))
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
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let items = SettingsSection::ALL
        .into_iter()
        .map(|sec| {
            let active = editor.section == sec;
            let err_count = editor.section_error_count(sec);
            let (bg, border, fg) = if active {
                (
                    theme::accent_brand_bg(),
                    theme::accent_brand_border(),
                    theme::text_primary(),
                )
            } else {
                (theme::bg_nav(), theme::bg_nav(), theme::text_secondary())
            };

            let mut row = div()
                .id(("settings-rail-item", sec as usize))
                .flex()
                .items_center()
                .justify_between()
                .w_full()
                .px(px(theme::space_md()))
                .py(px(8.0))
                .rounded(px(theme::radius_sm()))
                .bg(bg)
                .border_1()
                .border_color(border)
                .text_sm()
                .font_weight(if active {
                    gpui_kit::FontWeight::SEMIBOLD
                } else {
                    gpui_kit::FontWeight::MEDIUM
                })
                .text_color(fg)
                .cursor_pointer()
                .hover(|s| {
                    if active {
                        s
                    } else {
                        s.bg(theme::bg_elevated()).text_color(theme::text_primary())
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
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded(px(theme::RADIUS_PILL))
                        .bg(theme::hexa(theme::STATUS_ERROR_BG))
                        .border_1()
                        .border_color(theme::hexa(theme::STATUS_ERROR_BORDER))
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme::hex(theme::STATUS_ERROR))
                        .child(err_count.to_string()),
                );
            }

            row
        })
        .collect::<Vec<_>>();

    let hw_summary = if editor.hardware.loaded {
        format!(
            "GPUs: {} • Monitors: {}",
            editor.hardware.adapters.len(),
            editor.hardware.monitors.len()
        )
    } else {
        "Waiting for hardware information".to_string()
    };

    let os_badge = if editor.process_loopback_supported {
        badge_pill(
            "Process Loopback: Ready",
            theme::hex(theme::STATUS_ACTIVE),
            theme::hexa(theme::STATUS_ACTIVE_BG),
            theme::hexa(theme::STATUS_ACTIVE_BORDER),
        )
    } else {
        badge_pill(
            "Process Loopback: Build 20348+",
            theme::hex(theme::STATUS_RECOVERING),
            theme::hexa(theme::STATUS_RECOVERING_BG),
            theme::hexa(theme::STATUS_RECOVERING_BORDER),
        )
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
        .bg(theme::bg_nav())
        .border_r_1()
        .border_color(theme::border_subtle())
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .px(px(theme::space_md()))
                        .pb(px(theme::space_sm()))
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme::text_muted())
                        .child("SETTINGS"),
                )
                .children(items),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .pt(px(theme::space_md()))
                .border_t_1()
                .border_color(theme::border_subtle())
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::text_muted())
                        .child(hw_summary),
                )
                .child(os_badge),
        )
}

fn render_settings_header(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let sec = app.settings.section;
    let is_adv = app.settings.is_advanced();
    let connected = app.state.connection_status.is_connected();

    div()
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(px(theme::space_md()))
        .flex_shrink_0()
        .px(px(theme::space_xl()))
        .py(px(theme::space_lg()))
        .bg(theme::bg_card())
        .border_b_1()
        .border_color(theme::border_subtle())
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .min_w_0()
                .child(
                    div()
                        .text_base()
                        .font_weight(gpui_kit::FontWeight::BOLD)
                        .text_color(theme::text_primary())
                        .child(sec.label()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::text_secondary())
                        .child(sec.description()),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_sm()))
                .flex_shrink_0()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .p(px(3.0))
                        .rounded(px(theme::radius_sm()))
                        .bg(theme::bg_window())
                        .border_1()
                        .border_color(theme::border_subtle())
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme::text_muted())
                                .pl(px(6.0))
                                .pr(px(4.0))
                                .child("Mode:"),
                        )
                        .child(mode_segment_chip(
                            "settings-mode-simple",
                            "Simple",
                            !is_adv,
                            SettingsMode::Simple,
                            cx,
                        ))
                        .child(mode_segment_chip(
                            "settings-mode-advanced",
                            "Advanced",
                            is_adv,
                            SettingsMode::Advanced,
                            cx,
                        )),
                )
                .child(
                    Button::new("settings-refresh-hw-btn")
                        .outline()
                        .label("Refresh Hardware")
                        .disabled(!connected)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.request_hardware_inventory(cx);
                        })),
                ),
        )
}

fn mode_segment_chip(
    id: &'static str,
    label: &'static str,
    selected: bool,
    mode: SettingsMode,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let (bg, border, fg) = if selected {
        (
            theme::accent_brand_bg(),
            theme::accent_brand_border(),
            theme::text_primary(),
        )
    } else {
        (
            theme::bg_window(),
            theme::bg_window(),
            theme::text_secondary(),
        )
    };

    div()
        .id(id)
        .px(px(theme::space_md()))
        .py(px(5.0))
        .rounded(px(theme::radius_sm()))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_xs()
        .font_weight(if selected {
            gpui_kit::FontWeight::SEMIBOLD
        } else {
            gpui_kit::FontWeight::MEDIUM
        })
        .text_color(fg)
        .cursor_pointer()
        .on_click(cx.listener(move |this, _, _, cx| {
            this.settings.set_settings_mode(mode);
            cx.notify();
        }))
        .child(label)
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

    div()
        .id(("settings-body-scroll", section as usize))
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_y_scrollbar()
        .p(px(theme::space_xl()))
        .gap(px(theme::space_lg()))
        .child(body)
}

fn render_appearance_section(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let ui = &app.settings.draft.ui;

    let preview_card = section_card("Live Preview").child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(theme::space_md()))
            .p(px(theme::space_lg()))
            .rounded(px(theme::radius_md()))
            .bg(theme::bg_window())
            .border_1()
            .border_color(theme::border_subtle())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::space_sm()))
                    .child(
                        div()
                            .px(px(theme::space_md()))
                            .py(px(4.0))
                            .rounded(px(theme::RADIUS_PILL))
                            .bg(theme::hexa(theme::STATUS_ACTIVE_BG))
                            .border_1()
                            .border_color(theme::hexa(theme::STATUS_ACTIVE_BORDER))
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(theme::hex(theme::STATUS_ACTIVE))
                            .child("● BUFFER ACTIVE"),
                    )
                    .child(
                        div()
                            .px(px(theme::space_md()))
                            .py(px(4.0))
                            .rounded(px(theme::radius_sm()))
                            .bg(theme::accent_brand_bg())
                            .border_1()
                            .border_color(theme::accent_brand_border())
                            .text_xs()
                            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                            .text_color(theme::text_primary())
                            .child(format!("{} · {}", ui.theme_preset, ui.accent_color)),
                    ),
            )
            .child(
                div()
                    .px(px(theme::space_lg()))
                    .py(px(6.0))
                    .rounded(px(theme::radius_sm()))
                    .bg(theme::accent_brand())
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(theme::text_primary())
                    .child("Sample Primary Button"),
            ),
    );

    let theme_chips = [
        ThemePreset::Obsidian,
        ThemePreset::MidnightOled,
        ThemePreset::SlateDark,
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, preset)| {
        option_chip(
            ("ui-theme-preset", idx),
            preset.to_string(),
            ui.theme_preset == preset,
            cx.listener(move |this, _, _, cx| {
                this.settings.draft.ui.theme_preset = preset;
                theme::apply_ui_config(&this.settings.draft.ui);
                this.settings.refresh_validation();
                cx.notify();
            }),
        )
    })
    .collect::<Vec<_>>();

    let accent_swatches = [
        AccentColor::Indigo,
        AccentColor::Emerald,
        AccentColor::Sky,
        AccentColor::Violet,
        AccentColor::Coral,
        AccentColor::Rose,
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, accent)| {
        let selected = ui.accent_color == accent;
        let (rgb_hex, _) = theme::accent_colors(accent);
        div()
            .id(("ui-accent-swatch", idx))
            .flex()
            .items_center()
            .gap(px(theme::space_xs() + 2.0))
            .px(px(theme::space_md()))
            .py(px(6.0))
            .rounded(px(theme::radius_sm()))
            .bg(if selected {
                theme::accent_brand_bg()
            } else {
                theme::bg_elevated()
            })
            .border_1()
            .border_color(if selected {
                theme::accent_brand_border()
            } else {
                theme::border_subtle()
            })
            .cursor_pointer()
            .hover(|s| s.border_color(theme::border_strong()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.settings.draft.ui.accent_color = accent;
                theme::apply_ui_config(&this.settings.draft.ui);
                this.settings.refresh_validation();
                cx.notify();
            }))
            .child(
                div()
                    .w(px(12.0))
                    .h(px(12.0))
                    .rounded(px(theme::RADIUS_PILL))
                    .bg(theme::hex(rgb_hex))
                    .border_1()
                    .border_color(theme::hexa(0xffffff55)),
            )
            .child(
                div()
                    .text_xs()
                    .font_weight(if selected {
                        gpui_kit::FontWeight::SEMIBOLD
                    } else {
                        gpui_kit::FontWeight::MEDIUM
                    })
                    .text_color(if selected {
                        theme::text_primary()
                    } else {
                        theme::text_secondary()
                    })
                    .child(accent.to_string()),
            )
    })
    .collect::<Vec<_>>();

    let density_chips = [UiDensity::Comfortable, UiDensity::Compact]
        .into_iter()
        .enumerate()
        .map(|(idx, density)| {
            option_chip(
                ("ui-density-chip", idx),
                density.to_string(),
                ui.density == density,
                cx.listener(move |this, _, _, cx| {
                    this.settings.draft.ui.density = density;
                    theme::apply_ui_config(&this.settings.draft.ui);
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
        option_chip(
            ("ui-radius-chip", idx),
            style.to_string(),
            ui.corner_radius == style,
            cx.listener(move |this, _, _, cx| {
                this.settings.draft.ui.corner_radius = style;
                theme::apply_ui_config(&this.settings.draft.ui);
                this.settings.refresh_validation();
                cx.notify();
            }),
        )
    })
    .collect::<Vec<_>>();

    let theme_card = section_card("Theme and Colors")
        .child(field_row(
            "Surface Theme",
            Some("Applies to all tabs immediately."),
            None,
            chip_row(theme_chips),
        ))
        .child(field_row(
            "Accent Color",
            Some("Used for active tabs, buttons, and selection rings."),
            None,
            div()
                .flex()
                .flex_wrap()
                .gap(px(theme::space_sm()))
                .children(accent_swatches),
        ))
        .child(field_row(
            "Interface Density",
            Some("Compact mode fits more information on screen."),
            None,
            chip_row(density_chips),
        ))
        .child(field_row(
            "Corner Radius",
            None,
            None,
            chip_row(radius_chips),
        ))
        .child(
            div().flex().justify_end().pt(px(theme::space_xs())).child(
                Button::new("ui-reset-defaults")
                    .label("Reset Appearance")
                    .ghost()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings.draft.ui = UiConfig::default();
                        theme::apply_ui_config(&this.settings.draft.ui);
                        this.settings.refresh_validation();
                        cx.notify();
                    })),
            ),
        );

    let layout_card = section_card("Dashboard Items")
        .child(setting_switch_row(
            "ui-show-badges",
            "Show Hardware Badges",
            "Shows the HDR→SDR and Hybrid GPU badges on the main card.",
            ui.show_telemetry_badges,
            cx.listener(|this, checked: &bool, _, cx| {
                this.settings.draft.ui.show_telemetry_badges = *checked;
                this.settings.refresh_validation();
                cx.notify();
            }),
        ))
        .child(setting_switch_row(
            "ui-show-recent",
            "Show Recent Clips",
            "Lists the last 4 saved clips at the bottom of the dashboard.",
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
        .child(preview_card)
        .child(theme_card)
        .child(layout_card)
}

fn render_general_section(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let cfg = &app.settings.draft.general;

    let card = section_card("Startup and System Tray")
        .child(setting_switch_row(
            "gen-start-with-windows",
            "Start in the background when Windows starts",
            "Starts automatically through HKCU\\...\\Run without administrator rights.",
            cfg.start_with_windows,
            cx.listener(|this, checked: &bool, _, cx| {
                this.settings.draft.general.start_with_windows = *checked;
                this.settings.refresh_validation();
                cx.notify();
            }),
        ))
        .child(setting_switch_row(
            "gen-auto-start-buffer",
            "Start the buffer when the engine starts",
            "Starts buffering in RAM right away, on the desktop as well as in games.",
            cfg.auto_start_buffer,
            cx.listener(|this, checked: &bool, _, cx| {
                this.settings.draft.general.auto_start_buffer = *checked;
                this.settings.refresh_validation();
                cx.notify();
            }),
        ))
        .child(setting_switch_row(
            "gen-start-minimized",
            "Start hidden in the system tray",
            "The interface process exits when the window is closed (0% UI GPU usage).",
            cfg.start_minimized,
            cx.listener(|this, checked: &bool, _, cx| {
                this.settings.draft.general.start_minimized = *checked;
                this.settings.refresh_validation();
                cx.notify();
            }),
        ));

    div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(card)
}

fn render_video_section(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let cfg = &app.settings.draft.video;
    let adv = app.settings.is_advanced();
    let hw = &app.settings.hardware;

    let mut monitor_chips = vec![option_chip(
        ("vid-mon-primary", 0usize),
        "Primary Monitor (Automatic)",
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
        let hdr_tag = if mon.is_hdr { " • HDR" } else { "" };
        let label = format!(
            "{} ({}×{} {}Hz{hdr_tag})",
            mon.name, mon.width, mon.height, mon.refresh_hz
        );
        monitor_chips.push(option_chip(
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
            option_chip(
                ("vid-fps-chip", fps as usize),
                format!("{fps} FPS"),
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
        (None, "Native Resolution"),
        (Some((1280, 720)), "720p (1280×720)"),
        (Some((1920, 1080)), "1080p (1920×1080)"),
        (Some((2560, 1440)), "1440p (2560×1440)"),
    ];
    let current_res = cfg.output_width.zip(cfg.output_height);
    let res_chips = res_presets
        .iter()
        .enumerate()
        .map(|(idx, &(dims, label))| {
            option_chip(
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

    let card = section_card("Monitor Capture and Video")
        .child(field_row(
            "Target Monitor",
            Some("V1 records one monitor and buffers games and the desktop continuously."),
            app.settings.field_error("video.capture_target"),
            chip_row(monitor_chips),
        ))
        .child(field_row(
            "Frame Rate (FPS)",
            Some("Supports 15–240 FPS."),
            app.settings.field_error("video.fps"),
            chip_row(fps_chips),
        ))
        .child(field_row(
            "Output Resolution",
            Some("Scaled on the GPU with zero-copy when it differs from the monitor resolution."),
            None,
            chip_row(res_chips),
        ))
        .child(setting_switch_row(
            "vid-hdr-tonemap",
            "Automatic HDR → SDR Tone Mapping",
            "Prevents washed-out colors on monitors using Windows HDR/Auto HDR (HLSL FP16→NV12).",
            cfg.hdr_to_sdr_tonemap,
            cx.listener(|this, checked: &bool, _, cx| {
                this.settings.draft.video.hdr_to_sdr_tonemap = *checked;
                this.settings.refresh_validation();
                cx.notify();
            }),
        ));

    let mut out = div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(card);

    if adv {
        let scale_chips = [
            (ScaleFilter::Bilinear, "Bilinear (Fast)"),
            (ScaleFilter::Bicubic, "Bicubic (Balanced)"),
            (ScaleFilter::Lanczos, "Lanczos (Sharp)"),
        ]
        .into_iter()
        .enumerate()
        .map(|(idx, (filter, label))| {
            option_chip(
                ("vid-scale-chip", idx),
                label,
                cfg.scale_filter == filter,
                cx.listener(move |this, _, _, cx| {
                    this.settings.draft.video.scale_filter = filter;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            )
        })
        .collect::<Vec<_>>();

        let adv_card = section_card("Advanced Video Options")
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(theme::space_lg()))
                    .child(input_field_box(
                        "Custom Width (px)",
                        &app.settings_output_width_input,
                        app.settings.field_error("video.output_width"),
                        160.0,
                    ))
                    .child(input_field_box(
                        "Custom Height (px)",
                        &app.settings_output_height_input,
                        app.settings.field_error("video.output_height"),
                        160.0,
                    )),
            )
            .child(field_row(
                "Scaling Filter",
                None,
                None,
                chip_row(scale_chips),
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
    let mut gpu_chips = vec![option_chip(
        ("enc-gpu-auto", 0usize),
        "Automatic (Best Hardware)",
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
            "{} ({} • {} MB)",
            adapter.name, adapter.vendor, adapter.dedicated_vram_mb
        );
        gpu_chips.push(option_chip(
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
            option_chip(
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

    let mut base_card = section_card("Hardware Encoder and Codec")
        .child(field_row(
            "GPU Adapter",
            Some(
                "On hybrid graphics laptops, capture and encoding adapters are matched automatically.",
            ),
            None,
            chip_row(gpu_chips),
        ))
        .child(field_row(
            "Video Codec",
            Some("AV1 and HEVC offer high quality at smaller file sizes on supported graphics cards."),
            None,
            chip_row(codec_chips),
        ));

    if !adv {
        let presets: &[(u8, u32, &str)] = &[
            (18, 35_000, "High Quality (CQP 18)"),
            (20, 20_000, "Balanced (CQP 20)"),
            (24, 12_000, "Small File (CQP 24)"),
        ];
        let preset_chips = presets
            .iter()
            .enumerate()
            .map(|(idx, &(cqp, bitrate, label))| {
                let selected = cfg.rate_control == RateControl::Cqp && cfg.cqp == cqp;
                option_chip(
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
            "Quality Preset",
            Some("Switch to Advanced mode for CBR/VBR, NVENC P1–P7, AQ, and Lookahead."),
            app.settings.field_error("encoder.cqp"),
            chip_row(preset_chips),
        ));
    }

    let mut out = div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(base_card);

    // Surface AMD / Intel V1.1 roadmap banner clearly whenever AMD/Intel GPU is present.
    let mut roadmap_notes = Vec::new();
    if hw.has_vendor(GpuVendor::Amd) {
        roadmap_notes.push(V1_1_AMD_AMF_LABEL);
    }
    if hw.has_vendor(GpuVendor::Intel) {
        roadmap_notes.push(V1_1_INTEL_ONEVPL_LABEL);
    }
    if !roadmap_notes.is_empty() {
        let note_rows = roadmap_notes
            .into_iter()
            .map(|text| {
                div()
                    .text_xs()
                    .text_color(theme::hex(theme::STATUS_RECOVERING))
                    .child(format!("• {text}"))
            })
            .collect::<Vec<_>>();
        out = out.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .px(px(theme::space_lg()))
                .py(px(theme::space_md()))
                .rounded(px(theme::radius_md()))
                .bg(theme::hexa(theme::STATUS_RECOVERING_BG))
                .border_1()
                .border_color(theme::hexa(theme::STATUS_RECOVERING_BORDER))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(theme::hex(theme::STATUS_RECOVERING))
                        .child("V1.1 Native Encoder Roadmap"),
                )
                .children(note_rows),
        );
    }

    if adv {
        let mut backend_chips = vec![option_chip(
            ("enc-backend-auto", 0usize),
            "Automatic (Recommended)",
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
                backend_chips.push(option_chip(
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
                    div()
                        .id(("enc-backend-roadmap", idx + 1))
                        .px(px(theme::space_md()))
                        .py(px(6.0))
                        .rounded(px(theme::radius_sm()))
                        .bg(theme::bg_window())
                        .border_1()
                        .border_color(theme::hexa(theme::STATUS_RECOVERING_BORDER))
                        .text_xs()
                        .text_color(theme::text_muted())
                        .tooltip(|win, cx| {
                            Tooltip::new(
                                "In V1, this hardware works through the universal Media Foundation HMFT backend.",
                            )
                            .build(win, cx)
                        })
                        .child(label)
                        .into_any_element(),
                );
            }
        }

        let rc_chips = [
            (RateControl::Cqp, "CQP (Constant Quality)"),
            (RateControl::Cbr, "CBR (Constant Bitrate)"),
            (RateControl::Vbr, "VBR (Variable)"),
        ]
        .into_iter()
        .enumerate()
        .map(|(idx, (rc, label))| {
            option_chip(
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
                option_chip(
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

        let mut adv_card = section_card("Rate Control and Advanced Encoder")
            .child(field_row(
                "Encoder Backend",
                Some("If native NVENC is unavailable, the engine falls back to Media Foundation HMFT."),
                None,
                chip_row(backend_chips),
            ))
            .child(field_row(
                "Rate Control",
                None,
                None,
                chip_row(rc_chips),
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(theme::space_lg()))
                    .child(input_field_box(
                        "CQP Value (1–51)",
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
                        "Max Bitrate (kbps)",
                        &app.settings_max_bitrate_input,
                        app.settings.field_error("encoder.max_bitrate_kbps"),
                        180.0,
                    )),
            )
            .child(field_row(
                "Keyframe (IDR) Interval",
                Some("Lossless trimming and buffer eviction align to these boundaries."),
                app.settings.field_error("encoder.keyframe_interval_secs"),
                chip_row(kf_chips),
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
        option_chip(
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
        (NvencTuning::HighQuality, "High Quality"),
        (NvencTuning::LowLatency, "Low Latency"),
        (NvencTuning::UltraLowLatency, "Ultra Low Latency"),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (tuning, label))| {
        option_chip(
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
        (NvencMultipass::QuarterResolution, "Quarter Resolution"),
        (NvencMultipass::FullResolution, "Full Resolution"),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (mp, label))| {
        option_chip(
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
            option_chip(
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

    subpanel_box("NVIDIA NVENC (Native)")
        .child(field_row(
            "Preset (P1 Fastest — P7 Highest Quality)",
            None,
            None,
            chip_row(preset_chips),
        ))
        .child(field_row("Tuning", None, None, chip_row(tuning_chips)))
        .child(field_row("Multipass", None, None, chip_row(mp_chips)))
        .child(field_row(
            "B-Frames",
            None,
            app.settings.field_error("encoder.nvenc.b_frames"),
            chip_row(bframe_chips),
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
            "Psycho-Visual Tuning (Spatial/Temporal AQ)",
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
            option_chip(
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
        option_chip(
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
            option_chip(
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

    subpanel_box("Media Foundation HMFT (Universal GPU Backend)")
        .child(field_row(
            "Quality / Speed Balance (0–100)",
            None,
            app.settings.field_error("encoder.hmft.quality_vs_speed"),
            chip_row(qvs_chips),
        ))
        .child(field_row("Profile", None, None, chip_row(profile_chips)))
        .child(field_row(
            "B-Frames",
            None,
            app.settings.field_error("encoder.hmft.b_frames"),
            chip_row(bframe_chips),
        ))
        .child(setting_switch_row(
            "hmft-low-latency",
            "Low Latency Mode",
            "Enables CODECAPI_AVLowLatencyMode.",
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
        option_chip(
            ("aud-mode-single", 0usize),
            "Single Track (Default)",
            audio.mode == AudioMode::SingleMix,
            cx.listener(|this, _, _, cx| {
                this.settings.set_audio_mode(AudioMode::SingleMix);
                cx.notify();
            }),
        ),
        option_chip(
            ("aud-mode-multi", 1usize),
            "Multi-Track (6 Tracks)",
            audio.mode == AudioMode::MultiTrack,
            cx.listener(|this, _, _, cx| {
                this.settings.set_audio_mode(AudioMode::MultiTrack);
                cx.notify();
            }),
        ),
    ];

    let mut out = div().flex().flex_col().gap(px(theme::space_lg())).child(
        section_card("Audio Track Mode").child(field_row(
            "Recording Mode",
            Some("Single Track mixes system audio and microphone into one stereo track. Multi-Track routes sources across 6 tracks."),
            app.settings.field_error("audio.sources"),
            chip_row(mode_chips),
        )),
    );

    // Sources card
    let mut sources_card = section_card("Audio Sources");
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
            option_chip(
                ("aud-codec-chip", 0usize),
                "AAC (Default)",
                audio.codec == AudioCodec::Aac,
                cx.listener(|this, _, _, cx| {
                    this.settings.draft.audio.codec = AudioCodec::Aac;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            ),
            disabled_option_chip(
                ("aud-codec-chip", 1usize),
                "Opus (V1.1)",
                audio.codec == AudioCodec::Opus,
            ),
        ];

        let sr_chips = [(44_100u32, "44.1 kHz"), (48_000, "48 kHz")]
            .into_iter()
            .enumerate()
            .map(|(idx, (sr, label))| {
                option_chip(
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
                option_chip(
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
            section_card("Audio Encoding Settings")
                .child(field_row(
                    "Codec",
                    None,
                    app.settings.field_error("audio.codec"),
                    chip_row(codec_chips),
                ))
                .child(field_row(
                    "Sample Rate",
                    None,
                    app.settings.field_error("audio.sample_rate"),
                    chip_row(sr_chips),
                ))
                .child(field_row(
                    "Track Bitrate",
                    None,
                    app.settings.field_error("audio.bitrate_kbps"),
                    chip_row(br_chips),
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
            option_chip(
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
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(theme::text_primary())
                .child(label),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_sm()))
                .child(
                    Switch::new(("aud-src-mute", idx))
                        .label(if muted { "Muted" } else { "On" })
                        .checked(!muted)
                        .on_click(cx.listener(move |this, active: &bool, _, cx| {
                            this.settings.set_source_muted(idx, !*active);
                            cx.notify();
                        })),
                )
                .children(is_removable.then(|| {
                    Button::new(("aud-src-remove", idx))
                        .ghost()
                        .label("×")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Err(err) = this.settings.remove_app_process_include(idx) {
                                this.settings.status_notice = Some((true, err.to_string()));
                            }
                            cx.notify();
                        }))
                })),
        );

    // Optional device picker for DesktopLoopback / Microphone
    let mut box_el = div()
        .flex()
        .flex_col()
        .gap(px(theme::space_sm()))
        .p(px(theme::space_md()))
        .rounded(px(theme::radius_md()))
        .bg(theme::bg_window())
        .border_1()
        .border_color(theme::border_subtle())
        .child(header);

    match source {
        AudioSourceConfig::DesktopLoopback { device_id, .. } => {
            let mut dev_chips = vec![option_chip(
                ("aud-out-default", idx),
                "System Default",
                device_id.is_none(),
                cx.listener(move |this, _, _, cx| {
                    this.settings.set_source_device_id(idx, None);
                    cx.notify();
                }),
            )];
            for (d_idx, dev) in app.settings.hardware.output_devices().enumerate() {
                let id_str = dev.id.clone();
                let selected = device_id.as_deref() == Some(dev.id.as_str());
                dev_chips.push(option_chip(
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
            box_el = box_el.child(field_row("Output Device", None, None, chip_row(dev_chips)));
        }
        AudioSourceConfig::Microphone {
            device_id,
            noise_gate_db,
            ..
        } => {
            let mut dev_chips = vec![option_chip(
                ("aud-in-default", idx),
                "System Default",
                device_id.is_none(),
                cx.listener(move |this, _, _, cx| {
                    this.settings.set_source_device_id(idx, None);
                    cx.notify();
                }),
            )];
            for (d_idx, dev) in app.settings.hardware.input_devices().enumerate() {
                let id_str = dev.id.clone();
                let selected = device_id.as_deref() == Some(dev.id.as_str());
                dev_chips.push(option_chip(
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
            box_el = box_el.child(field_row("Input Device", None, None, chip_row(dev_chips)));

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
                        option_chip(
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
                    "Noise Gate",
                    None,
                    app.settings
                        .field_error(&format!("audio.sources[{idx}].noise_gate_db")),
                    chip_row(gate_chips),
                ));
            }
        }
        AudioSourceConfig::AppProcessInclude { .. } => {}
    }

    box_el.child(field_row("Gain", None, gain_err, chip_row(gain_chips)))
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
            .text_xs()
            .font_weight(gpui_kit::FontWeight::SEMIBOLD)
            .text_color(theme::text_muted())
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
                .text_xs()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(theme::text_secondary())
                .tooltip({
                    let title = name.clone();
                    move |win, cx| Tooltip::new(title.clone()).build(win, cx)
                })
                .child(format!("[{}]", t_idx + 1))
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
                    .text_xs()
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
                .border_color(theme::border_subtle())
                .children(cells)
        })
        .collect::<Vec<_>>();

    section_card("6-Track Audio Routing Matrix")
        .child(
            div()
                .text_xs()
                .text_color(theme::text_secondary())
                .child("Route each source to independent audio tracks 1–6."),
        )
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
    let mut card = section_card("Per-App Audio (WASAPI Process Loopback)");

    if !supported {
        card = card.child(
            div()
                .id("process-loopback-os-warning")
                .px(px(theme::space_md()))
                .py(px(theme::space_sm()))
                .rounded(px(theme::radius_sm()))
                .bg(theme::hexa(theme::STATUS_RECOVERING_BG))
                .border_1()
                .border_color(theme::hexa(theme::STATUS_RECOVERING_BORDER))
                .text_xs()
                .text_color(theme::hex(theme::STATUS_RECOVERING))
                .tooltip(|win, cx| Tooltip::new(PROCESS_LOOPBACK_MIN_OS_TOOLTIP).build(win, cx))
                .child(format!("⚠ {PROCESS_LOOPBACK_MIN_OS_TOOLTIP}")),
        );
    }

    let exclude_current = app
        .settings
        .desktop_exclude_process()
        .map(|s| format!("Excluded: {s}"))
        .unwrap_or_else(|| "No app is excluded.".to_string());

    let mut exclude_btn = Button::new("apply-desktop-exclude-btn")
        .outline()
        .label("Exclude")
        .disabled(!supported)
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

    let mut add_btn = Button::new("add-app-loopback-btn")
        .primary()
        .label("+ Add App")
        .disabled(!supported)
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

    card.child(
        div()
            .flex()
            .flex_col()
            .gap(px(theme::space_xs()))
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(theme::text_primary())
                    .child("Exclude from Desktop Audio (1 App Maximum)"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme::text_muted())
                    .child(exclude_current),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::space_sm()))
                    .child(
                        div()
                            .id("desktop-exclude-input-wrap")
                            .flex_1()
                            .min_w(px(180.0))
                            .max_w(px(300.0))
                            .when_tooltip_if(!supported, PROCESS_LOOPBACK_MIN_OS_TOOLTIP)
                            .child(
                                Input::new(&app.settings_desktop_exclude_input)
                                    .disabled(!supported)
                                    .cleanable(supported),
                            ),
                    )
                    .child(exclude_btn)
                    .children(app.settings.desktop_exclude_process().is_some().then(|| {
                        Button::new("clear-desktop-exclude-btn")
                            .ghost()
                            .label("Clear")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let _ = this.settings.set_desktop_exclude_process(None);
                                this.settings_inputs_need_sync = true;
                                cx.notify();
                            }))
                    })),
            ),
    )
    .child(
        div()
            .flex()
            .flex_col()
            .gap(px(theme::space_xs()))
            .pt(px(theme::space_sm()))
            .border_t_1()
            .border_color(theme::border_subtle())
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                    .text_color(theme::text_primary())
                    .child("Add a Separate App Source (e.g. Game.exe, Chat.exe)"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::space_sm()))
                    .child(
                        div()
                            .id("app-include-input-wrap")
                            .flex_1()
                            .min_w(px(180.0))
                            .max_w(px(300.0))
                            .when_tooltip_if(!supported, PROCESS_LOOPBACK_MIN_OS_TOOLTIP)
                            .child(
                                Input::new(&app.settings_app_include_input)
                                    .disabled(!supported)
                                    .cleanable(supported),
                            ),
                    )
                    .child(add_btn),
            ),
    )
}

fn render_replay_section(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let replay = &app.settings.draft.replay;
    let adv = app.settings.is_advanced();

    let dur_chips = [30u32, 60, 120, 300, 600]
        .into_iter()
        .map(|secs| {
            let label = if secs >= 60 {
                format!("{} min", secs / 60)
            } else {
                format!("{secs} s")
            };
            option_chip(
                ("rep-dur-chip", secs as usize),
                label,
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

    let container_chips = [
        (ContainerFormat::Fmp4, "fMP4 (Crash-Safe)"),
        (ContainerFormat::Mkv, "MKV (Matroska)"),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (fmt, label))| {
        option_chip(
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
        section_card("RAM Ring Buffer and Output")
            .child(field_row(
                "Replay Length (15–600 s)",
                Some("Recordings are written to disk only when you save a clip."),
                app.settings.field_error("replay.duration_secs"),
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(theme::space_sm()))
                    .children(dur_chips)
                    .child(
                        div()
                            .w(px(100.0))
                            .child(Input::new(&app.settings_duration_input)),
                    ),
            ))
            .child(field_row(
                "Clip File Format",
                None,
                None,
                chip_row(container_chips),
            ))
            .child(input_field_box(
                "Output Folder",
                &app.settings_output_dir_input,
                app.settings.field_error("replay.output_dir"),
                460.0,
            )),
    );

    if adv {
        let mem_chips = [256u32, 512, 1024, 2048, 4096]
            .into_iter()
            .map(|mb| {
                option_chip(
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
            section_card("Advanced Buffer Settings")
                .child(field_row(
                    "Maximum RAM Limit (128–8192 MB)",
                    Some("The oldest complete GOP is removed when the limit is exceeded."),
                    app.settings.field_error("replay.max_memory_mb"),
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(theme::space_sm()))
                        .children(mem_chips)
                        .child(
                            div()
                                .w(px(110.0))
                                .child(Input::new(&app.settings_max_memory_input)),
                        ),
                ))
                .child(input_field_box(
                    "File Name Template ({date}, {time}, {app})",
                    &app.settings_filename_template_input,
                    app.settings.field_error("replay.filename_template"),
                    360.0,
                ))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme::text_muted())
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
        "Press a key combination… (Esc to cancel)".to_string()
    } else if let Some(val) = current_value.filter(|v| !v.trim().is_empty()) {
        val.to_string()
    } else {
        "Not set — click and press a key".to_string()
    };

    let (btn_bg, btn_border, btn_fg) = if listening {
        (
            theme::accent_brand_bg(),
            theme::accent_brand(),
            theme::text_primary(),
        )
    } else if capture_err.is_some() || validation_err.is_some() {
        (
            theme::hexa(theme::STATUS_ERROR_BG),
            theme::hexa(theme::STATUS_ERROR_BORDER),
            theme::hex(theme::STATUS_ERROR),
        )
    } else {
        (
            theme::bg_window(),
            theme::border_strong(),
            if current_value.is_some() {
                theme::text_primary()
            } else {
                theme::text_muted()
            },
        )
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
                .rounded(px(theme::radius_sm()))
                .bg(btn_bg)
                .border_1()
                .border_color(btn_border)
                .text_sm()
                .font_weight(if current_value.is_some() || listening {
                    gpui_kit::FontWeight::SEMIBOLD
                } else {
                    gpui_kit::FontWeight::NORMAL
                })
                .text_color(btn_fg)
                .cursor_pointer()
                .hover(|s| s.border_color(theme::accent_brand()))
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
            Button::new(("hotkey-cancel", slot as usize))
                .label("Cancel")
                .ghost()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.cancel_hotkey_capture(cx);
                })),
        );
    } else if slot.is_optional() && current_value.is_some() {
        controls = controls.child(
            Button::new(("hotkey-clear", slot as usize))
                .label("Clear")
                .ghost()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.apply_hotkey_chord(slot, None, cx);
                })),
        );
    }

    if let Some(state) = avail_badge {
        let (fg, bg, border, text) = match state {
            HotkeyAvailabilityState::Checking => (
                theme::text_secondary(),
                theme::bg_elevated(),
                theme::border_subtle(),
                "Checking…".to_string(),
            ),
            HotkeyAvailabilityState::Available => (
                theme::hex(theme::STATUS_ACTIVE),
                theme::hexa(theme::STATUS_ACTIVE_BG),
                theme::hexa(theme::STATUS_ACTIVE_BORDER),
                "✓ Available".to_string(),
            ),
            HotkeyAvailabilityState::Conflict(reason) => (
                theme::hex(theme::STATUS_RECOVERING),
                theme::hexa(theme::STATUS_RECOVERING_BG),
                theme::hexa(theme::STATUS_RECOVERING_BORDER),
                format!("⚠ {reason}"),
            ),
        };
        controls = controls.child(
            div()
                .px(px(theme::space_sm() + 2.0))
                .py(px(4.0))
                .rounded(px(theme::RADIUS_PILL))
                .bg(bg)
                .border_1()
                .border_color(border)
                .text_xs()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(fg)
                .child(text),
        );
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
            option_chip(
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

    let mut card = section_card("Global Hotkeys")
        .child(hotkey_recorder_row(
            app,
            HotkeyCaptureSlot::SaveReplay,
            "Save Clip",
            "Click the box and press the key combination you want.",
            Some(hk.save_replay.as_str()),
            cx,
        ))
        .child(field_row(
            "Suggestions with Low Conflict Risk",
            Some("When you select one, the background engine checks whether it is available."),
            None,
            chip_row(recommended_chips),
        ));

    if let Some(conflict) = app.state.hotkey_conflict_banner() {
        card = card.child(
            div()
                .px(px(theme::space_md()))
                .py(px(theme::space_sm()))
                .rounded(px(theme::radius_sm()))
                .bg(theme::hexa(theme::STATUS_RECOVERING_BG))
                .border_1()
                .border_color(theme::hexa(theme::STATUS_RECOVERING_BORDER))
                .text_xs()
                .text_color(theme::hex(theme::STATUS_RECOVERING))
                .child(format!(
                    "⚠ Hotkey Conflict: {conflict} — Set a different key combination above."
                )),
        );
    }

    let mut out = div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(card);

    if adv {
        out = out.child(
            section_card("Additional Hotkeys and Fallback Detection")
                .child(hotkey_recorder_row(
                    app,
                    HotkeyCaptureSlot::ToggleBuffer,
                    "Toggle Buffer (Optional)",
                    "Click and press a key. Use Backspace, Delete, or Clear to remove it.",
                    hk.toggle_buffer.as_deref(),
                    cx,
                ))
                .child(hotkey_recorder_row(
                    app,
                    HotkeyCaptureSlot::ToggleMicMute,
                    "Mute/Unmute Microphone (Optional)",
                    "Click and press a key. Use Backspace, Delete, or Clear to remove it.",
                    hk.toggle_mic_mute.as_deref(),
                    cx,
                ))
                .child(setting_switch_row(
                    "hk-raw-input",
                    "WM_INPUT Raw Input Fallback",
                    "Listens for raw keyboard events if a hotkey conflicts (Anti-Cheat safe).",
                    hk.use_raw_input_fallback,
                    cx.listener(|this, checked: &bool, _, cx| {
                        this.settings.draft.hotkeys.use_raw_input_fallback = *checked;
                        this.settings.refresh_validation();
                        cx.notify();
                    }),
                )),
        );
    }

    out
}

fn render_notifications_section(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let notif = &app.settings.draft.notifications;
    let adv = app.settings.is_advanced();

    let corner_chips = [
        (NotificationCorner::TopLeft, "Top Left"),
        (NotificationCorner::TopRight, "Top Right"),
        (NotificationCorner::BottomLeft, "Bottom Left"),
        (NotificationCorner::BottomRight, "Bottom Right"),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (corner, label))| {
        option_chip(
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
        section_card("Visual and Sound Feedback")
            .child(setting_switch_row(
                "notif-overlay",
                "Transparent Corner Notification",
                "Click-through notification that does not take focus (WS_EX_NOACTIVATE).",
                notif.overlay_enabled,
                cx.listener(|this, checked: &bool, _, cx| {
                    this.settings.draft.notifications.overlay_enabled = *checked;
                    this.settings.refresh_validation();
                    cx.notify();
                }),
            ))
            .child(field_row(
                "Screen Corner",
                None,
                None,
                chip_row(corner_chips),
            ))
            .child(setting_switch_row(
                "notif-chime",
                "Save Sound",
                "Plays a short, soft tone when a clip is saved.",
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
                option_chip(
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
            section_card("Advanced Notification Settings")
                .child(input_field_box(
                    "Display Duration (500–10000 ms)",
                    &app.settings_notif_duration_input,
                    app.settings.field_error("notifications.duration_ms"),
                    200.0,
                ))
                .child(field_row(
                    "Save Sound Volume",
                    None,
                    app.settings.field_error("notifications.chime_volume"),
                    chip_row(vol_chips),
                ))
                .child(setting_switch_row(
                    "notif-toast-fallback",
                    "Windows Toast Fallback",
                    "Sends an additional system notification in exclusive fullscreen games.",
                    notif.windows_toast_fallback,
                    cx.listener(|this, checked: &bool, _, cx| {
                        this.settings.draft.notifications.windows_toast_fallback = *checked;
                        this.settings.refresh_validation();
                        cx.notify();
                    }),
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

    let status_el = if !connected {
        div()
            .text_xs()
            .text_color(theme::hex(theme::STATUS_RECOVERING))
            .child("⚠ Engine not connected — changes cannot be saved.")
    } else if !config_loaded {
        div()
            .text_xs()
            .text_color(theme::hex(theme::STATUS_RECOVERING))
            .child("Loading settings from the engine…")
    } else if err_count > 0 {
        div()
            .text_xs()
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .text_color(theme::hex(theme::STATUS_ERROR))
            .child(format!(
                "⚠ Validation errors: {err_count}. Fix them before saving."
            ))
    } else if let Some((is_err, ref msg)) = app.settings.status_notice {
        div()
            .text_xs()
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .text_color(if is_err {
                theme::hex(theme::STATUS_ERROR)
            } else {
                theme::hex(theme::STATUS_ACTIVE)
            })
            .child(msg.clone())
    } else if app.settings.dirty {
        div()
            .text_xs()
            .font_weight(gpui_kit::FontWeight::MEDIUM)
            .text_color(theme::hex(theme::STATUS_RECOVERING))
            .child("● You have unsaved changes")
    } else {
        div()
            .text_xs()
            .text_color(theme::text_muted())
            .child("All settings are up to date.")
    };

    let apply_label = if app.settings.save_in_flight {
        "Saving…"
    } else {
        "Save & Apply"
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
        .bg(theme::bg_nav())
        .border_t_1()
        .border_color(theme::border_subtle())
        .child(div().flex_1().min_w_0().child(status_el))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_sm()))
                .flex_shrink_0()
                .child(
                    Button::new("settings-revert-btn")
                        .outline()
                        .label("Revert Changes")
                        .disabled(!can_revert)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.revert_settings(cx);
                        })),
                )
                .child(
                    Button::new("settings-apply-btn")
                        .primary()
                        .label(apply_label)
                        .disabled(!can_apply)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.apply_settings(cx);
                        })),
                ),
        )
}

fn section_card(title: &'static str) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(theme::space_md()))
        .w_full()
        .p(px(theme::space_lg()))
        .rounded(px(theme::radius_lg()))
        .bg(theme::bg_card())
        .border_1()
        .border_color(theme::border_subtle())
        .child(
            div()
                .text_sm()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(theme::text_primary())
                .child(title),
        )
}

fn subpanel_box(title: &'static str) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .gap(px(theme::space_md()))
        .w_full()
        .p(px(theme::space_md()))
        .rounded(px(theme::radius_md()))
        .bg(theme::bg_window())
        .border_1()
        .border_color(theme::border_subtle())
        .child(
            div()
                .text_xs()
                .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                .text_color(theme::text_secondary())
                .child(title),
        )
}

fn field_row(
    label: &'static str,
    hint: Option<&'static str>,
    error: Option<&str>,
    control: impl IntoElement,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            div()
                .text_xs()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(theme::text_primary())
                .child(label),
        )
        .child(control)
        .children(hint.map(|h| div().text_xs().text_color(theme::text_muted()).child(h)))
        .children(error.map(|e| {
            div()
                .text_xs()
                .text_color(theme::hex(theme::STATUS_ERROR))
                .child(format!("⚠ {e}"))
        }))
}

fn input_field_box(
    label: &'static str,
    input: &Entity<InputState>,
    error: Option<&str>,
    max_width_px: f32,
) -> impl IntoElement {
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .w_full()
        .max_w(px(max_width_px))
        .child(
            div()
                .text_xs()
                .font_weight(gpui_kit::FontWeight::MEDIUM)
                .text_color(theme::text_primary())
                .child(label),
        )
        .child(Input::new(input))
        .children(error.map(|e| {
            div()
                .text_xs()
                .text_color(theme::hex(theme::STATUS_ERROR))
                .child(format!("⚠ {e}"))
        }))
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
        .gap(px(theme::space_md()))
        .py(px(4.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::MEDIUM)
                        .text_color(theme::text_primary())
                        .child(title),
                )
                .child(div().text_xs().text_color(theme::text_muted()).child(desc)),
        )
        .child(Switch::new(id).checked(checked).on_click(on_click))
}

fn option_chip(
    id: impl Into<gpui_kit::ElementId>,
    label: impl Into<gpui_kit::SharedString>,
    selected: bool,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut gpui_kit::Window, &mut gpui_kit::App) + 'static,
) -> AnyElement {
    let (bg, border, fg) = if selected {
        (
            theme::accent_brand_bg(),
            theme::accent_brand_border(),
            theme::text_primary(),
        )
    } else {
        (
            theme::bg_elevated(),
            theme::border_subtle(),
            theme::text_secondary(),
        )
    };

    div()
        .id(id)
        .px(px(theme::space_md()))
        .py(px(6.0))
        .rounded(px(theme::radius_sm()))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_xs()
        .font_weight(if selected {
            gpui_kit::FontWeight::SEMIBOLD
        } else {
            gpui_kit::FontWeight::MEDIUM
        })
        .text_color(fg)
        .cursor_pointer()
        .hover(|s| s.border_color(theme::border_strong()))
        .on_click(on_click)
        .child(label.into())
        .into_any_element()
}

fn disabled_option_chip(
    id: impl Into<gpui_kit::ElementId>,
    label: impl Into<gpui_kit::SharedString>,
    selected: bool,
) -> AnyElement {
    let border = if selected {
        theme::accent_brand_border()
    } else {
        theme::border_subtle()
    };

    div()
        .id(id)
        .px(px(theme::space_md()))
        .py(px(6.0))
        .rounded(px(theme::radius_sm()))
        .bg(theme::bg_elevated())
        .border_1()
        .border_color(border)
        .text_xs()
        .font_weight(gpui_kit::FontWeight::MEDIUM)
        .text_color(theme::text_muted())
        .child(label.into())
        .into_any_element()
}

fn chip_row(chips: Vec<impl IntoElement>) -> impl IntoElement {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(theme::space_sm()))
        .children(chips)
}

fn badge_pill(label: &'static str, fg: Rgba, bg: Rgba, border: Rgba) -> impl IntoElement {
    div()
        .px(px(theme::space_sm()))
        .py(px(3.0))
        .rounded(px(theme::RADIUS_PILL))
        .bg(bg)
        .border_1()
        .border_color(border)
        .text_xs()
        .text_color(fg)
        .child(label)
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
