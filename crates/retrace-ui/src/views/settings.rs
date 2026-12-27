//! Settings: a section list, Simple and Advanced modes, and one row per setting with its
//! description on the left and its control on the right.

use gpui_kit::component::Disableable;
use gpui_kit::component::button::Button;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyElement, App, ClickEvent, Context, Entity, FontWeight, InteractiveElement, IntoElement,
    ParentElement, StatefulInteractiveElement, Styled, Window, div, point, px,
};
use retrace_config::{
    AccentColor, AudioMode, AudioSourceConfig, ClipsLayout, CornerRadiusStyle, InstallUpdates,
    MAX_AUDIO_TRACKS, NotificationCorner, NvencMultipass, NvencPreset, NvencTuning, RetraceConfig,
    SettingsMode, ThemePreset, UiConfig, UiDensity, VideoProfile,
};
use retrace_core::{
    AudioCodec, CaptureTarget, ContainerFormat, EncoderBackendKind, GpuVendor, RateControl,
    percent, tr,
};
use retrace_ui::settings::{
    HotkeyAvailabilityState, HotkeyCaptureSlot, SettingsEditorState, SettingsSection,
    process_loopback_needs,
};
use retrace_ui::state::{ConnectionStatus, format_span, track_label};
use retrace_ui::theme;
use retrace_ui::trouble::{Problem, Remedy};
use retrace_ui::updates::package::built_in_key;
use retrace_ui::updates::{self, UpdateCheck};

use crate::app::RetraceApp;
use crate::updating::UpdateDownload;
use crate::views::motion::{self, Glide};
use crate::views::notices::{Notice, NoticeKind, notice, problem_notices};
use crate::views::scroll::scroll_area;
use crate::views::trimming::progress_bar;
use crate::views::widgets::{
    KeyExt, group_title, heading, key, note, option, option_group, text_key, unavailable_option,
};

const RAIL_WIDTH_PX: f32 = 200.0;
const LABEL_WIDTH_PX: f32 = 232.0;
/// Wider rows would put a label too far from its switch.
const CONTENT_WIDTH_PX: f32 = 1080.0;

/// Renders the settings page. It fits cleanly down to `920×620`.
pub fn render_settings(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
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
        )
}

/// Changes a setting on a click.
fn change<F: Fn(&mut RetraceConfig) + 'static>(
    cx: &mut Context<RetraceApp>,
    edit: F,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<F> {
    let app = cx.weak_entity();
    move |_, _, cx| {
        let _ = app.update(cx, |app, cx| app.edit_settings(&edit, cx));
    }
}

fn notices(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> Vec<Notice> {
    let mut notices = problem_notices(app, cx);
    if app.state.connection_status == ConnectionStatus::Off {
        let start = Remedy::StartEngine;
        notices.push(
            notice(
                "settings-engine-off",
                NoticeKind::Warning,
                tr(
                    "The engine is off. It uses your changes when it starts.",
                    "Kayıt motoru kapalı. Değişikliklerin motor açılınca geçerli olur.",
                ),
            )
            .child(
                key("settings-start-engine", start.label())
                    .on_click(cx.listener(|this, _, _, cx| this.start_engine(cx))),
            ),
        );
    }
    notices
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
        .child(
            note(tr(
                "Changes are saved right away.",
                "Değişiklikler hemen kaydedilir.",
            ))
            .px(px(12.0)),
        )
}

fn render_settings_header(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let sec = app.settings.section;
    let is_adv = app.settings.is_advanced();
    let connected = app.state.connection_status.is_connected();
    let mode = |id: &'static str, mode: SettingsMode, selected: bool| {
        option(
            id,
            mode.to_string(),
            selected,
            cx.listener(move |this, _, _, cx| {
                this.settings.set_settings_mode(mode);
                cx.notify();
            }),
        )
    };
    let modes = option_group([
        mode("settings-mode-simple", SettingsMode::Simple, !is_adv),
        mode("settings-mode-advanced", SettingsMode::Advanced, is_adv),
    ]);

    let mut description = sec.description().to_string();
    if let Some(note) = sec.change_note() {
        description.push(' ');
        description.push_str(note);
    }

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
                .child(note(description)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_sm()))
                .flex_shrink_0()
                // What these sections offer depends on what is plugged in.
                .children(sec.lists_devices().then(|| {
                    text_key(
                        "settings-refresh-hw-btn",
                        tr("Refresh devices", "Aygıtları yenile"),
                    )
                    .disabled(!connected)
                    .on_click(cx.listener(|this, _, _, cx| this.request_hardware_inventory(cx)))
                }))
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
        SettingsSection::Updates => render_updates_section(app, cx).into_any_element(),
    };

    scroll_area(
        ("settings-body-scroll", section as usize),
        div()
            .flex()
            .flex_col()
            .px(px(theme::space_xl()))
            .pb(px(theme::space_xl()))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::space_sm()))
                    .w_full()
                    .max_w(px(CONTENT_WIDTH_PX))
                    .mx_auto()
                    .children(app.settings_notices.render(
                        notices(app, cx),
                        app.page_settled(),
                        theme::space_sm(),
                    )),
            )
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
            change(cx, move |config| config.ui.theme_preset = preset),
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
            .on_click(change(cx, move |config| config.ui.accent_color = accent))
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
                change(cx, move |config| config.ui.density = density),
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
            change(cx, move |config| config.ui.corner_radius = style),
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
                change(cx, move |config| config.ui.clips_layout = layout),
            )
        })
        .collect::<Vec<_>>();
    let clips_card = section(tr("Clips page", "Klipler sayfası")).child(field_row(
        tr("Opens with", "Açılış"),
        Some(tr(
            "Clips open from the grid. The list has the player next to it.",
            "Klipler ızgaradan açılır. Listenin yanında oynatıcı bulunur.",
        )),
        None,
        option_group(clips_options),
    ));

    let theme_card = section(tr("Look", "Renk ve biçim"))
        .child(field_row(
            tr("Surface", "Zemin"),
            None,
            None,
            option_group(theme_chips),
        ))
        .child(field_row(
            tr("Signal color", "Kayıt rengi"),
            Some(tr(
                "Marks recording held in memory.",
                "Bellekteki kaydı gösterir.",
            )),
            None,
            div()
                .flex()
                .flex_wrap()
                .gap(px(theme::space_md()))
                .children(signal_options),
        ))
        .child(field_row(
            tr("Density", "Sıklık"),
            Some(tr(
                "Compact fits more on screen.",
                "Sıkı görünümde ekrana daha çok şey sığar.",
            )),
            None,
            option_group(density_chips),
        ))
        .child(field_row(
            tr("Corners", "Köşeler"),
            None,
            None,
            option_group(radius_chips),
        ))
        .child(
            div().flex().py(px(theme::space_md())).child(
                key(
                    "ui-reset-defaults",
                    tr("Reset appearance", "Görünümü sıfırla"),
                )
                .on_click(change(cx, |config| config.ui = UiConfig::default())),
            ),
        );

    let layout_card = section(tr("Dashboard", "Ana sayfa"))
        .child(setting_switch_row(
            "ui-show-badges",
            tr(
                "Show HDR and hybrid GPU status",
                "HDR ve hibrit GPU durumunu göster",
            ),
            tr(
                "Adds both to the details under the memory strip.",
                "İkisini de bellek şeridinin altındaki ayrıntılara ekler.",
            ),
            ui.show_telemetry_badges,
            cx,
            |config| &mut config.ui.show_telemetry_badges,
        ))
        .child(setting_switch_row(
            "ui-show-recent",
            tr("Show recent clips", "Son klipleri göster"),
            tr(
                "Shows the newest clips below the memory strip.",
                "En yeni klipleri bellek şeridinin altında gösterir.",
            ),
            ui.show_recent_clips,
            cx,
            |config| &mut config.ui.show_recent_clips,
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
        (tr("Always", "Her zaman"), true, false),
        (tr("While a game runs", "Oyun açıkken"), true, true),
        (
            tr("Only when I start it", "Yalnızca ben başlatınca"),
            false,
            false,
        ),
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
            change(cx, move |config| {
                config.general.record_in_games = in_games;
                config.general.auto_start_buffer = auto_start;
            }),
        )
    })
    .collect::<Vec<_>>();

    let languages = [
        ("auto", tr("Same as Windows", "Windows ile aynı")),
        ("en", "English"),
        ("tr", "Türkçe"),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (code, label))| {
        option(
            ("gen-language", idx),
            label,
            cfg.language == code,
            change(cx, move |config| config.general.language = code.to_string()),
        )
    })
    .collect::<Vec<_>>();
    let language = section(tr("Language", "Dil")).child(field_row(
        tr("App language", "Uygulama dili"),
        Some(tr(
            "Also in the tray and in notifications.",
            "Sistem tepsisinde ve bildirimlerde de geçerlidir.",
        )),
        None,
        option_group(languages),
    ));

    let card = section(tr("Startup", "Başlangıç"))
        .child(switch_row(
            tr("Start in the background when Windows starts", "Windows açılınca arka planda başlat"),
            tr("Does not need administrator rights.", "Yönetici izni gerekmez."),
            // Windows keeps this one, and only the engine changes it.
            Switch::new("gen-start-with-windows")
                .checked(cfg.start_with_windows)
                .disabled(!app.state.connection_status.is_connected())
                .on_click(switch(cx, |config| &mut config.general.start_with_windows)),
        ))
        .child(field_row(
            tr("Record", "Kaydet"),
            Some(tr(
                "While a game runs: recording starts with the game and ends a minute after it closes.",
                "Oyun açıkken: kayıt oyunla başlar, oyun kapandıktan bir dakika sonra biter.",
            )),
            None,
            option_group(record_options),
        ))
        .child(setting_switch_row(
            "gen-start-minimized",
            tr("Start hidden in the system tray", "Sistem tepsisinde gizli başlat"),
            tr("Turn this off to open this window whenever the engine starts.", "Kapatırsan motor her başladığında bu pencere açılır."),
            cfg.start_minimized,
            cx, |config| &mut config.general.start_minimized,
        ));

    div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(language)
        .child(card)
        .child(
            section(tr("First steps", "İlk adımlar")).child(field_row(
                tr("Test clip", "Deneme klibi"),
                Some(tr(
                    "Checks that your shortcut saves what just happened.",
                    "Kısayolunun az önce olanı kaydettiğini gösterir.",
                )),
                None,
                div().flex().child(
                    key("gen-open-setup", tr("Try it", "Dene"))
                        .on_click(cx.listener(|this, _, _, cx| this.open_setup(cx))),
                ),
            )),
        )
}

fn render_video_section(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let cfg = &app.settings.draft.video;
    let adv = app.settings.is_advanced();
    let hw = &app.settings.hardware;

    let mut monitor_chips = vec![option(
        ("vid-mon-primary", 0usize),
        tr("Primary monitor", "Ana monitör"),
        matches!(cfg.capture_target, CaptureTarget::PrimaryMonitor),
        change(cx, |config| {
            config.video.capture_target = CaptureTarget::PrimaryMonitor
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
            change(cx, move |config| {
                config.video.capture_target = CaptureTarget::MonitorId(id.clone())
            }),
        ));
    }
    if let Some(id) = hw.missing_monitor(&cfg.capture_target) {
        let name = id.trim_start_matches(r"\\.\");
        monitor_chips.push(option(
            ("vid-mon-missing", 0usize),
            tr!("{name}, not connected", "{name}, bağlı değil"),
            true,
            |_, _, _| {},
        ));
    }

    let fps_chips = [30u32, 60, 120, 144, 240]
        .into_iter()
        .map(|fps| {
            option(
                ("vid-fps-chip", fps as usize),
                format!("{fps} fps"),
                cfg.fps == fps,
                change(cx, move |config| config.video.fps = fps),
            )
        })
        .collect::<Vec<_>>();

    let res_presets: &[(Option<(u32, u32)>, &str)] = &[
        (None, tr("Native", "Monitörle aynı")),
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
                change(cx, move |config| {
                    config.video.output_width = dims.map(|(w, _)| w);
                    config.video.output_height = dims.map(|(_, h)| h);
                }),
            )
        })
        .collect::<Vec<_>>();

    let card = section(tr("Capture", "Yakalama"))
        .child(field_row(
            tr("Monitor", "Monitör"),
            Some(tr(
                "One monitor is recorded at a time.",
                "Aynı anda tek monitör kaydedilir.",
            )),
            app.settings.field_error("video.capture_target"),
            option_group(monitor_chips),
        ))
        .child(field_row(
            tr("Frame rate", "Kare hızı"),
            Some(tr(
                "15 to 240 frames per second.",
                "Saniyede 15 ile 240 kare arası.",
            )),
            app.settings.field_error("video.fps"),
            option_group(fps_chips),
        ))
        .child(field_row(
            tr("Resolution", "Çözünürlük"),
            Some(tr(
                "Scaled on the GPU when it differs from the monitor.",
                "Monitörden farklıysa GPU'da ölçeklenir.",
            )),
            None,
            option_group(res_chips),
        ));

    let mut out = div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(card);

    if adv {
        let adv_card = section(tr("Advanced", "Gelişmiş"))
            .child(input_field_box(
                tr("Custom width", "Özel genişlik"),
                &app.inputs.output_width,
                app.settings.field_error("video.output_width"),
                160.0,
            ))
            .child(input_field_box(
                tr("Custom height", "Özel yükseklik"),
                &app.inputs.output_height,
                app.settings.field_error("video.output_height"),
                160.0,
            ))
            .child(setting_switch_row(
                "vid-capture-cursor",
                tr("Capture mouse cursor", "Fare imlecini kaydet"),
                tr(
                    "Shows the mouse cursor in desktop and game recordings.",
                    "İmleç masaüstü ve oyun kayıtlarında görünür.",
                ),
                cfg.capture_cursor,
                cx,
                |config| &mut config.video.capture_cursor,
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
        tr("Automatic", "Otomatik"),
        cfg.preferred_adapter_luid.is_none(),
        change(cx, |config| config.encoder.preferred_adapter_luid = None),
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
            change(cx, move |config| {
                config.encoder.preferred_adapter_luid = Some(luid)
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
                change(cx, move |config| config.encoder.codec = codec),
            )
        })
        .collect::<Vec<_>>();

    let mut base_card = section(tr("Encoder", "Kodlayıcı"))
        .child(field_row(
            tr("Graphics card", "Ekran kartı"),
            Some(tr(
                "Capture and encoding are matched on hybrid laptops.",
                "Hibrit dizüstülerde yakalama ve kodlama eşleştirilir.",
            )),
            None,
            option_group(gpu_chips),
        ))
        .child(field_row(
            tr("Video codec", "Video codec'i"),
            Some(tr(
                "HEVC and AV1 make smaller files.",
                "HEVC ve AV1 daha küçük dosya üretir.",
            )),
            None,
            option_group(codec_chips),
        ));

    if !adv {
        let presets: &[(u8, u32, &str)] = &[
            (18, 35_000, tr("High quality", "Yüksek kalite")),
            (20, 20_000, tr("Balanced", "Dengeli")),
            (24, 12_000, tr("Small file", "Küçük dosya")),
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
                    change(cx, move |config| {
                        config.encoder.rate_control = RateControl::Cqp;
                        config.encoder.cqp = cqp;
                        config.encoder.bitrate_kbps = bitrate;
                    }),
                )
            })
            .collect::<Vec<_>>();

        base_card = base_card.child(field_row(
            tr("Quality", "Kalite"),
            Some(tr(
                "Advanced mode has bitrate and preset options.",
                "Bit hızı ve ön ayarlar Gelişmiş görünümde.",
            )),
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
            out = out.child(note(tr!(
                "{name} cards encode through Media Foundation. Direct support is planned for V1.1.",
                "{name} kartları Media Foundation ile kodlar. Doğrudan destek V1.1 için planlanıyor.",
            )));
        }
    }

    if adv {
        let mut backend_chips = vec![option(
            ("enc-backend-auto", 0usize),
            tr("Automatic", "Otomatik"),
            cfg.backend.is_none(),
            change(cx, |config| config.encoder.backend = None),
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
                    change(cx, move |config| config.encoder.backend = Some(backend)),
                ));
            } else {
                backend_chips.push(
                    unavailable_option(("enc-backend-roadmap", idx + 1), label, false)
                        .tooltip(tr("Planned for V1.1", "V1.1 için planlanıyor")),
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
                change(cx, move |config| config.encoder.rate_control = rc),
            )
        })
        .collect::<Vec<_>>();

        let kf_chips = [1u32, 2, 3, 4, 5, 10]
            .into_iter()
            .map(|secs| {
                option(
                    ("enc-kf-chip", secs as usize),
                    tr!("{secs} s", "{secs} sn"),
                    cfg.keyframe_interval_secs == secs,
                    change(cx, move |config| {
                        config.encoder.keyframe_interval_secs = secs
                    }),
                )
            })
            .collect::<Vec<_>>();

        let mut adv_card = section(tr("Rate control", "Bit hızı denetimi"))
            .child(field_row(
                tr("Backend", "Kodlama yolu"),
                Some(tr(
                    "Falls back to Media Foundation if NVENC is unavailable.",
                    "NVENC yoksa Media Foundation'a geçer.",
                )),
                None,
                option_group(backend_chips),
            ))
            .child(field_row(
                tr("Mode", "Yöntem"),
                Some(tr(
                    "Constant quality, constant bitrate, or variable bitrate.",
                    "Sabit kalite, sabit bit hızı ya da değişken bit hızı.",
                )),
                None,
                option_group(rc_chips),
            ))
            .child(input_field_box(
                tr("CQP value (1 to 51)", "CQP değeri (1 - 51)"),
                &app.inputs.cqp,
                app.settings.field_error("encoder.cqp"),
                160.0,
            ))
            .child(input_field_box(
                tr("Bitrate (kbps)", "Bit hızı (kbps)"),
                &app.inputs.bitrate,
                app.settings.field_error("encoder.bitrate_kbps"),
                180.0,
            ))
            .child(input_field_box(
                tr("Maximum bitrate (kbps)", "En yüksek bit hızı (kbps)"),
                &app.inputs.max_bitrate,
                app.settings.field_error("encoder.max_bitrate_kbps"),
                180.0,
            ))
            .child(field_row(
                tr("Keyframe interval", "Anahtar kare aralığı"),
                Some(tr(
                    "Lossless trims start on a keyframe.",
                    "Kayıpsız kırpma anahtar kareden başlar.",
                )),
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
            change(cx, move |config| config.encoder.nvenc.preset = preset),
        )
    })
    .collect::<Vec<_>>();

    let tuning_chips = [
        (
            NvencTuning::HighQuality,
            tr("High quality", "Yüksek kalite"),
        ),
        (NvencTuning::LowLatency, tr("Low latency", "Düşük gecikme")),
        (
            NvencTuning::UltraLowLatency,
            tr("Ultra low latency", "Çok düşük gecikme"),
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (tuning, label))| {
        option(
            ("nvenc-tuning-chip", idx),
            label,
            nv.tuning == tuning,
            change(cx, move |config| config.encoder.nvenc.tuning = tuning),
        )
    })
    .collect::<Vec<_>>();

    let mp_chips = [
        (NvencMultipass::Disabled, tr("Off", "Kapalı")),
        (
            NvencMultipass::QuarterResolution,
            tr("Quarter resolution", "Çeyrek çözünürlük"),
        ),
        (
            NvencMultipass::FullResolution,
            tr("Full resolution", "Tam çözünürlük"),
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (mp, label))| {
        option(
            ("nvenc-mp-chip", idx),
            label,
            nv.multipass == mp,
            change(cx, move |config| config.encoder.nvenc.multipass = mp),
        )
    })
    .collect::<Vec<_>>();

    let bframe_chips = (0u8..=4)
        .map(|bf| {
            option(
                ("nvenc-bf-chip", bf as usize),
                bf.to_string(),
                nv.b_frames == bf,
                change(cx, move |config| config.encoder.nvenc.b_frames = bf),
            )
        })
        .collect::<Vec<_>>();

    section("NVIDIA NVENC")
        .child(field_row(
            tr("Preset", "Ön ayar"),
            Some(tr(
                "P1 is fastest, P7 has the highest quality.",
                "P1 en hızlı, P7 en kaliteli.",
            )),
            None,
            option_group(preset_chips),
        ))
        .child(field_row(
            tr("Tuning", "Öncelik"),
            None,
            None,
            option_group(tuning_chips),
        ))
        .child(field_row(
            tr("Multipass", "Çok geçişli kodlama"),
            None,
            None,
            option_group(mp_chips),
        ))
        .child(field_row(
            tr("B-frames", "B kareleri"),
            None,
            app.settings.field_error("encoder.nvenc.b_frames"),
            option_group(bframe_chips),
        ))
        .child(setting_switch_row(
            "nvenc-lookahead",
            tr("Lookahead", "İleri bakış"),
            tr(
                "Analyzes upcoming frames to place B-frames dynamically.",
                "B karelerini yerleştirmek için sonraki karelere bakar.",
            ),
            nv.lookahead,
            cx,
            |config| &mut config.encoder.nvenc.lookahead,
        ))
        .child(setting_switch_row(
            "nvenc-aq",
            tr("Adaptive quantization", "Uyarlamalı niceleme"),
            tr(
                "Improves dark scenes and detail at low bitrates.",
                "Düşük bit hızında karanlık sahneleri ve ayrıntıyı iyileştirir.",
            ),
            nv.psycho_visual_aq,
            cx,
            |config| &mut config.encoder.nvenc.psycho_visual_aq,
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
                change(cx, move |config| config.encoder.hmft.quality_vs_speed = val),
            )
        })
        .collect::<Vec<_>>();

    let profile_chips = [
        (VideoProfile::Auto, tr("Automatic", "Otomatik")),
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
            change(cx, move |config| config.encoder.hmft.profile = profile),
        )
    })
    .collect::<Vec<_>>();

    let bframe_chips = (0u8..=4)
        .map(|bf| {
            option(
                ("hmft-bf-chip", bf as usize),
                bf.to_string(),
                hmft.b_frames == bf,
                change(cx, move |config| config.encoder.hmft.b_frames = bf),
            )
        })
        .collect::<Vec<_>>();

    section("Media Foundation")
        .child(field_row(
            tr("Quality", "Kalite"),
            Some(tr(
                "0 is fastest, 100 has the highest quality.",
                "0 en hızlı, 100 en kaliteli.",
            )),
            app.settings.field_error("encoder.hmft.quality_vs_speed"),
            option_group(qvs_chips),
        ))
        .child(field_row(
            tr("Profile", "Profil"),
            None,
            None,
            option_group(profile_chips),
        ))
        .child(field_row(
            tr("B-frames", "B kareleri"),
            None,
            app.settings.field_error("encoder.hmft.b_frames"),
            option_group(bframe_chips),
        ))
        .child(setting_switch_row(
            "hmft-low-latency",
            tr("Low latency mode", "Düşük gecikme modu"),
            tr(
                "Shortens encoder delay at some cost in quality.",
                "Kaliteden biraz verip kodlama gecikmesini kısaltır.",
            ),
            hmft.low_latency,
            cx,
            |config| &mut config.encoder.hmft.low_latency,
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
                    text_key(("aud-src-remove", idx), tr("Remove", "Çıkar")).on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Err(err) = this.settings.remove_app_process_include(idx) {
                                this.settings.problem = Some(Problem::new(err));
                            }
                            cx.notify();
                        },
                    ))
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

fn render_process_loopback_card(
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
                        text_key("clear-desktop-exclude-btn", tr("Clear", "Temizle")).on_click(
                            cx.listener(|this, _, _, cx| {
                                let _ = this.settings.set_desktop_exclude_process(None);
                                this.input_to_clear = Some(this.inputs.desktop_exclude.clone());
                                cx.notify();
                            }),
                        )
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
                change(cx, move |config| config.replay.duration_secs = secs),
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
                limit.map_or(tr("No limit", "Sınırsız").to_string(), |gb| {
                    format!("{gb} GB")
                }),
                replay.max_clips_gb == limit,
                change(cx, move |config| config.replay.max_clips_gb = limit),
            )
        })
        .collect::<Vec<_>>();

    let container_chips = [
        (
            ContainerFormat::Fmp4,
            tr("MP4, crash-safe", "MP4, çökmeye dayanıklı"),
        ),
        (ContainerFormat::Mkv, "MKV"),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (fmt, label))| {
        option(
            ("rep-container-chip", idx),
            label,
            replay.container == fmt,
            change(cx, move |config| config.replay.container = fmt),
        )
    })
    .collect::<Vec<_>>();

    let mut out = div().flex().flex_col().gap(px(theme::space_lg())).child(
        section(tr("Replay", "Kayıt"))
            .child(field_row(
                tr("Replay length", "Kayıt uzunluğu"),
                Some(tr("15 to 600 seconds. Written to disk only when you save a clip.", "15 ile 600 saniye arası. Diske yalnızca klip kaydedince yazılır.")),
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
                            .child(Input::new(&app.inputs.duration)),
                    ),
            ))
            .child(field_row(
                tr("File format", "Dosya biçimi"),
                None,
                None,
                option_group(container_chips),
            ))
            .child(field_row(
                tr("Clips folder", "Klip klasörü"),
                Some(tr("Clips that are already saved stay where they are.", "Kaydedilmiş klipler yerinde kalır.")),
                app.settings.field_error("replay.output_dir"),
                folder_control(app, "settings-folder", cx),
            ))
            .child(field_row(
                tr("Space for clips", "Klipler için yer"),
                Some(tr(
                    "Over the limit, saving a clip deletes the oldest ones for good, not to the Recycle Bin. Clips you keep, trimmed copies, and clips from older versions stay.",
                    "Sınır aşılınca yeni klip kaydedilirken en eskiler kalıcı olarak silinir, Geri Dönüşüm Kutusu'na gitmez. Sakladığın, kırptığın ve eski sürümlerden kalan klipler durur.",
                )),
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
                    change(cx, move |config| config.replay.max_memory_mb = mb),
                )
            })
            .collect::<Vec<_>>();

        out = out.child(
            section(tr("Advanced", "Gelişmiş"))
                .child(field_row(
                    tr("Memory limit", "Bellek sınırı"),
                    Some(tr(
                        "128 to 8192 MB. The oldest recording is dropped at the limit.",
                        "128 ile 8192 MB arası. Sınıra gelince en eski kayıt silinir.",
                    )),
                    app.settings.field_error("replay.max_memory_mb"),
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(theme::space_sm()))
                        .child(option_group(mem_chips))
                        .child(div().w(px(110.0)).child(Input::new(&app.inputs.max_memory))),
                ))
                .child(input_field_box(
                    tr(
                        "File name ({date}, {time}, {app})",
                        "Dosya adı ({date}, {time}, {app})",
                    ),
                    &app.inputs.filename_template,
                    app.settings.field_error("replay.filename_template"),
                    360.0,
                ))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme::text_secondary())
                        .child({
                            let name = app.settings.filename_preview();
                            tr!("Preview: {name}", "Örnek: {name}")
                        }),
                ),
        );
    }

    out
}

/// The clips folder and a key that picks another one.
pub fn folder_control(
    app: &RetraceApp,
    id: &'static str,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement + use<> {
    let folder = app.settings.draft.replay.output_dir.display().to_string();
    div()
        .flex()
        .items_center()
        .gap(px(theme::space_sm()))
        .child(
            div()
                .min_w_0()
                .px(px(theme::space_md()))
                .py(px(8.0))
                .rounded(px(theme::radius()))
                .bg(theme::bg_well())
                .text_sm()
                .truncate()
                .child(folder),
        )
        .child(
            key(id, Remedy::ChooseFolder.label())
                .on_click(cx.listener(|this, _, _, cx| this.choose_folder(cx))),
        )
}

pub fn hotkey_recorder_row(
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
            text_key(("hotkey-cancel", slot as usize), tr("Cancel", "Vazgeç")).on_click(
                cx.listener(|this, _, _, cx| {
                    this.cancel_hotkey_capture(cx);
                }),
            ),
        );
    } else if slot.is_optional() && current_value.is_some() {
        controls = controls.child(
            text_key(("hotkey-clear", slot as usize), tr("Clear", "Temizle")).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.apply_hotkey_chord(slot, None, cx);
                }),
            ),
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
fn clip_keys() -> [(&'static str, &'static str); 17] {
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
        ("F", tr("Full screen", "Tam ekran")),
        ("M", tr("Mute", "Sesi kapat")),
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

fn render_clip_keys() -> impl IntoElement {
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

fn render_notifications_section(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let notif = &app.settings.draft.notifications;
    let adv = app.settings.is_advanced();

    let corner_chips = [
        (NotificationCorner::TopLeft, tr("Top left", "Sol üst")),
        (NotificationCorner::TopRight, tr("Top right", "Sağ üst")),
        (NotificationCorner::BottomLeft, tr("Bottom left", "Sol alt")),
        (
            NotificationCorner::BottomRight,
            tr("Bottom right", "Sağ alt"),
        ),
    ]
    .into_iter()
    .enumerate()
    .map(|(idx, (corner, label))| {
        option(
            ("notif-corner-chip", idx),
            label,
            notif.corner == corner,
            change(cx, move |config| config.notifications.corner = corner),
        )
    })
    .collect::<Vec<_>>();

    let mut out = div().flex().flex_col().gap(px(theme::space_lg())).child(
        section(tr("When a clip is saved", "Klip kaydedilince"))
            .child(setting_switch_row(
                "notif-overlay",
                tr("Show a corner notification", "Köşede bildirim göster"),
                tr(
                    "Clicks pass through it, and it never takes focus.",
                    "Tıklamalar içinden geçer, odağı da almaz.",
                ),
                notif.overlay_enabled,
                cx,
                |config| &mut config.notifications.overlay_enabled,
            ))
            .child(field_row(
                tr("Corner", "Köşe"),
                None,
                None,
                option_group(corner_chips),
            ))
            .child(setting_switch_row(
                "notif-chime",
                tr("Play a sound", "Ses çal"),
                tr(
                    "Three quick notes, or two falling ones if something goes wrong.",
                    "Üç kısa nota. Bir sorun olursa alçalan iki nota.",
                ),
                notif.chime_enabled,
                cx,
                |config| &mut config.notifications.chime_enabled,
            )),
    );

    if adv {
        let vol_chips = [0.2f32, 0.4, 0.6, 0.8, 1.0]
            .into_iter()
            .enumerate()
            .map(|(idx, vol)| {
                option(
                    ("notif-vol-chip", idx),
                    percent((vol * 100.0).round() as u32),
                    (notif.chime_volume - vol).abs() < 0.05,
                    change(cx, move |config| config.notifications.chime_volume = vol),
                )
            })
            .collect::<Vec<_>>();

        out = out.child(
            section(tr("Advanced", "Gelişmiş"))
                .child(input_field_box(
                    tr("Duration (500 to 10000 ms)", "Süre (500 - 10000 ms)"),
                    &app.inputs.notification_ms,
                    app.settings.field_error("notifications.duration_ms"),
                    200.0,
                ))
                .child(field_row(
                    tr("Sound volume", "Ses düzeyi"),
                    None,
                    app.settings.field_error("notifications.chime_volume"),
                    option_group(vol_chips),
                )),
        );
    }

    out
}

fn render_updates_section(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let check = &app.state.update_check;
    let version = env!("CARGO_PKG_VERSION");
    let general = &app.settings.draft.general;

    let newer = match check {
        UpdateCheck::Newer(version) => Some(version.as_str()),
        _ => None,
    };
    let download = &app.update_download;
    let status = newer
        .and_then(|version| download.describe(version))
        .unwrap_or_else(|| check.describe());
    let offers_page = newer.is_some()
        && !download.is_ready()
        && download.percent().is_none()
        && !matches!(download, UpdateDownload::Installing);

    let status = if download.is_ready() {
        let after = tr(
            "Retrace closes for a moment and opens again. What is in memory now is lost.",
            "Retrace kısa süre kapanıp yeniden açılır. Şu an bellekte olan kayıt silinir.",
        );
        format!("{status} {after}")
    } else {
        status
    };

    let install_options = [InstallUpdates::OnRequest, InstallUpdates::OnStartOrQuit]
        .into_iter()
        .enumerate()
        .map(|(idx, when)| {
            option(
                ("upd-install-when", idx),
                when.to_string(),
                general.install_updates == when,
                change(cx, move |config| config.general.install_updates = when),
            )
        })
        .collect::<Vec<_>>();

    let keys = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(theme::space_sm()))
        .children(download.percent().map(|done| {
            let label = percent(done);
            progress_bar(
                "upd-progress",
                done,
                Some(tr!("Downloading {label}", "İndiriliyor {label}")),
            )
            .w(px(190.0))
            .h(px(36.0))
        }))
        .children(download.percent().map(|_| {
            text_key("upd-cancel", tr("Cancel", "İptal"))
                .on_click(cx.listener(|this, _, _, cx| this.cancel_update_download(cx)))
        }))
        .children(
            download
                .is_ready()
                .then(|| update_key("upd-install", app, cx)),
        )
        .children((newer.is_some() && download.can_start()).then(|| {
            key("upd-download", tr("Download", "İndir"))
                .on_click(cx.listener(|this, _, _, cx| this.download_update(cx)))
        }))
        .children(offers_page.then(|| {
            key(
                "upd-open-release",
                tr("Open download page", "İndirme sayfasını aç"),
            )
            .on_click(|_, _, cx| cx.open_url(updates::RELEASE_PAGE))
        }))
        .children(newer.is_none().then(|| {
            key("upd-check-now", tr("Check now", "Şimdi denetle"))
                .disabled(*check == UpdateCheck::Running)
                .on_click(cx.listener(|this, _, _, cx| this.look_for_update(cx)))
        }))
        .child(
            text_key("upd-notes", tr("What's new", "Yenilikler"))
                .on_click(|_, _, cx| cx.open_url(&updates::notes_of_this_version())),
        );

    div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(
            section(tr("Version", "Sürüm")).child(field_row(
                tr("Installed version", "Yüklü sürüm"),
                None,
                None,
                div()
                    .flex()
                    .flex_col()
                    .gap(px(theme::space_md()))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .pt(px(7.0))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(format!("Retrace {version}")),
                            )
                            .child(note(status)),
                    )
                    .child(keys),
            )),
        )
        .child(
            section(tr("Automatic", "Otomatik"))
                .child(setting_switch_row(
                    "upd-check-for-updates",
                    tr("Look for new versions", "Yeni sürümleri denetle"),
                    tr(
                        "Asks GitHub when this window opens, and tells you on the dashboard.",
                        "Bu pencere açılınca GitHub'a sorar ve ana sayfada haber verir.",
                    ),
                    general.check_for_updates,
                    cx,
                    |config| &mut config.general.check_for_updates,
                ))
                .children(built_in_key().is_some().then(|| {
                    switch_row(
                        tr("Download new versions", "Yeni sürümleri indir"),
                        tr(
                            "About 50 MB, in the background.",
                            "Yaklaşık 50 MB, arka planda.",
                        ),
                        Switch::new("upd-download-updates")
                            .checked(general.check_for_updates && general.download_updates)
                            .disabled(!general.check_for_updates)
                            .on_click(switch(cx, |config| &mut config.general.download_updates)),
                    )
                }))
                .children(built_in_key().is_some().then(|| {
                    field_row(
                        tr("Install them", "Kurulum zamanı"),
                        Some(tr(
                            "Never in the middle of a recording, unless you ask for it.",
                            "Sen istemedikçe kaydın ortasında kurulmaz.",
                        )),
                        None,
                        option_group(install_options),
                    )
                })),
        )
}

/// Installs a new version that has been downloaded.
pub fn update_key(id: &'static str, app: &RetraceApp, cx: &mut Context<RetraceApp>) -> Button {
    key(id, tr("Restart and update", "Yeniden başlat ve güncelle"))
        .disabled(app.trim_job.is_some())
        .on_click(cx.listener(|this, _, _, cx| this.restart_and_update(cx)))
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
pub fn field_row(
    label: &'static str,
    hint: Option<&'static str>,
    error: Option<String>,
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
                .children(error.map(|e| note(e).text_color(theme::hex(theme::ERROR_TEXT)))),
        )
        .child(div().flex_1().min_w_0().child(control))
}

fn input_field_box(
    label: &'static str,
    input: &Entity<InputState>,
    error: Option<String>,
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

/// Turns a setting on or off.
fn switch(
    cx: &mut Context<RetraceApp>,
    setting: fn(&mut RetraceConfig) -> &mut bool,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static + use<> {
    let app = cx.weak_entity();
    move |&checked, _, cx| {
        let _ = app.update(cx, |app, cx| {
            app.edit_settings(|config| *setting(config) = checked, cx);
        });
    }
}

fn setting_switch_row(
    id: &'static str,
    title: &'static str,
    desc: &'static str,
    checked: bool,
    cx: &mut Context<RetraceApp>,
    setting: fn(&mut RetraceConfig) -> &mut bool,
) -> impl IntoElement + use<> {
    let control = Switch::new(id)
        .checked(checked)
        .on_click(switch(cx, setting));
    switch_row(title, desc, control)
}

fn switch_row(title: &'static str, desc: &'static str, switch: Switch) -> gpui_kit::Div {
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
        .child(switch)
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
