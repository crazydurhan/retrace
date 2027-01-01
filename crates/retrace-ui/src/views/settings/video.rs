//! What is recorded, and how it is encoded.

use gpui_kit::{Context, IntoElement, ParentElement, Styled, div, px};
use retrace_config::{NvencMultipass, NvencPreset, NvencTuning, VideoProfile};
use retrace_core::{CaptureTarget, EncoderBackendKind, GpuVendor, RateControl, tr};
use retrace_ui::encoder_speed::{TooSlow, too_slow};
use retrace_ui::settings::SettingsEditorState;
use retrace_ui::theme;

use crate::app::RetraceApp;
use crate::views::widgets::{note, option, option_group, unavailable_option};

use super::rows::{change, field_row, input_field_box, section, setting_switch_row};

pub(super) fn render_video_section(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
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

    let refresh_note = hw
        .refresh_rate_below(&cfg.capture_target, cfg.fps)
        .map(|hz| {
            div().pb(px(theme::space_md())).child(note(tr!(
                "This monitor shows {hz} frames per second, so {hz} is the most that can be recorded.",
                "Bu monitör saniyede {hz} kare gösteriyor. Kayıtta da en çok {hz} farklı kare olur.",
            )))
        });

    let speed_note = too_slow(hw, &app.settings.draft).map(|TooSlow { fps, preset }| {
        let text = match preset {
            Some(preset) => tr!(
                "Your graphics card encodes about {fps} frames per second with these settings, so clips may stutter. Choose a lower frame rate or resolution, or the preset {preset} in the Advanced view under Encoder.",
                "Ekran kartın bu ayarlarla saniyede yaklaşık {fps} kare kodlayabilir, klipler takılabilir. Daha düşük bir kare hızı ya da çözünürlük seç veya Gelişmiş görünümde Kodlayıcı altından {preset} ön ayarını kullan.",
            ),
            None => tr!(
                "Your graphics card encodes about {fps} frames per second with these settings, so clips may stutter. Choose a lower frame rate or resolution.",
                "Ekran kartın bu ayarlarla saniyede yaklaşık {fps} kare kodlayabilir, klipler takılabilir. Daha düşük bir kare hızı ya da çözünürlük seç.",
            ),
        };
        div().pb(px(theme::space_md())).child(note(text))
    });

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
                "Going above the game's own FPS only repeats frames. A higher rate needs more memory and more of the graphics card.",
                "Oyunun kendi FPS'inden fazlası yalnızca kare tekrarı olur. Yüksek hız daha çok bellek ve ekran kartı gücü ister.",
            )),
            app.settings.field_error("video.fps"),
            option_group(fps_chips),
        ))
        .children(refresh_note)
        .children(speed_note)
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

pub(super) fn render_encoder_section(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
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

pub(super) fn render_nvenc_subpanel(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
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

pub(super) fn render_hmft_subpanel(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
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
