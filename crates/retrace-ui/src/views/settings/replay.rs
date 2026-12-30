//! Length, memory, and the folder of the clips.

use gpui_kit::component::input::Input;
use gpui_kit::{Context, IntoElement, ParentElement, Styled, div, px};
use retrace_core::{ContainerFormat, tr};
use retrace_ui::state::format_span;
use retrace_ui::theme;
use retrace_ui::trouble::Remedy;

use crate::app::RetraceApp;
use crate::views::widgets::{key, option, option_group};

use super::auto_clips::launch_option_row;
use super::hotkeys::mark_key_row;
use super::rows::{change, field_row, input_field_box, section, setting_switch_row, space_limit};

pub(super) fn render_replay_section(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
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
                    "Over the limit, saving a clip deletes the oldest ones for good, not to the Recycle Bin. Clips you keep, trimmed copies, and clips from older versions stay. Automatic clips have their own limit.",
                    "Sınır aşılınca yeni klip kaydedilirken en eskiler kalıcı olarak silinir, Geri Dönüşüm Kutusu'na gitmez. Sakladığın, kırptığın ve eski sürümlerden kalan klipler durur. Otomatik kliplerin sınırı ayrıdır.",
                )),
                app.settings.field_error("replay.max_clips_gb"),
                space_limit("rep-space-chip", replay.max_clips_gb, cx, |config, gb| {
                    config.replay.max_clips_gb = gb;
                }),
            )),
    );

    out = out.child(match_section(app, cx));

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

/// Recording of whole games.
fn match_section(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement + use<> {
    let matches = &app.settings.draft.match_recording;
    let per_hour = app.state.gb_per_hour().map_or_else(
        || {
            tr(
                "Shown here while recording",
                "Kayıt yapılırken burada görünür",
            )
            .to_string()
        },
        |gb| tr!("About {gb} GB", "Yaklaşık {gb} GB"),
    );
    let mut out = section(tr("Match recording", "Maç kaydı"))
        .child(setting_switch_row(
            "match-recording",
            tr("Record whole matches", "Maçların tamamını kaydet"),
            tr(
                "While Retrace records, every game is also written to the disk, from start to end. They are under Matches on the Clips page. The key saves clips as before.",
                "Retrace kaydederken oyun baştan sona diske de yazılır. Klipler sayfasında Maçlar bölümünde durur. Tuşla klip kaydetmek eskisi gibi çalışır.",
            ),
            matches.enabled,
            cx,
            |config| &mut config.match_recording.enabled,
        ))
        .child(field_row(
            tr("Space per hour", "Saatte giden yer"),
            Some(tr(
                "Measured with your current settings. Fast games take more.",
                "Şu anki ayarlarınla ölçülür. Hareketli oyunlar daha çok yer tutar.",
            )),
            None,
            div().pt(px(7.0)).text_sm().child(per_hour),
        ));
    if matches.enabled {
        out = out.child(mark_key_row(app, cx));
        out = out.child(setting_switch_row(
            "match-kill-marks",
            tr(
                "Split CS2 and Dota 2 matches and mark kills",
                "CS2 ve Dota 2'de maçları ayır, leşleri işaretle",
            ),
            tr(
                "Each match becomes a file of its own without the menus, and N jumps from kill to kill. A small file in the settings folder of these games makes them report it. Their memory is not read. Start the game again after turning this on. Dota 2 also needs the launch option below, which may make it run a little slower.",
                "Her maç menüler olmadan ayrı kaydedilir, N tuşu leşten leşe atlar. Bunu oyunlar kendisi bildirir. Bunun için ayar klasörlerine küçük bir dosya konur, oyunun belleği okunmaz. Açtıktan sonra oyunu yeniden başlat. Dota 2 aşağıdaki başlatma seçeneğini de ister, bu onu biraz yavaşlatabilir.",
            ),
            matches.kill_marks,
            cx,
            |config| &mut config.match_recording.kill_marks,
        ));
        if matches.kill_marks {
            out = out.child(launch_option_row("copy-dota2-match-option"));
        }
        let limit = Some(matches.max_gb).filter(|&gb| gb > 0);
        out = out.child(field_row(
            tr("Space for matches", "Maçlar için yer"),
            Some(tr(
                "Over the limit, the oldest matches are deleted for good, not to the Recycle Bin. Clips are not touched. When the disk is almost full, match recording stops.",
                "Sınır aşılınca en eski maçlar kalıcı olarak silinir, Geri Dönüşüm Kutusu'na gitmez. Kliplere dokunulmaz. Disk dolmak üzereyse maç kaydı durur.",
            )),
            app.settings.field_error("match_recording.max_gb"),
            space_limit("match-space-chip", limit, cx, |config, gb| {
                config.match_recording.max_gb = gb.unwrap_or(0);
            }),
        ));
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
