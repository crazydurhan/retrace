//! Clips that games save by themselves.

use gpui_kit::{Context, IntoElement, ParentElement, Styled, div, px};
use retrace_config::MIN_KILLS_RANGE;
use retrace_core::tr;
use retrace_ui::theme;

use crate::app::RetraceApp;
use crate::views::widgets::{note, option, option_group};

use super::rows::{change, field_row, section, setting_switch_row, space_limit};

pub(super) fn render_auto_clips_section(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement {
    let auto_clips = &app.settings.draft.auto_clips;

    let mut cs2 = section("Counter-Strike 2").child(setting_switch_row(
        "auto-cs2",
        tr("Save good rounds", "İyi rauntları kaydet"),
        tr(
            "CS2 reports your kills itself, because of a small file in its settings folder. Its memory is not read. Start CS2 again after turning this on.",
            "CS2 leşlerini kendisi bildirir. Bunun için ayar klasörüne küçük bir dosya konur, oyunun belleği okunmaz. Açtıktan sonra CS2'yi yeniden başlat.",
        ),
        auto_clips.cs2,
        cx,
        |config| &mut config.auto_clips.cs2,
    ));
    if auto_clips.cs2 {
        let kills = MIN_KILLS_RANGE
            .map(|kills| {
                option(
                    ("auto-cs2-kills", kills as usize),
                    kills.to_string(),
                    auto_clips.cs2_min_kills == kills,
                    change(cx, move |config| config.auto_clips.cs2_min_kills = kills),
                )
            })
            .collect::<Vec<_>>();
        cs2 = cs2.child(field_row(
            tr("Kills in one round", "Bir raunttaki leş sayısı"),
            Some(tr(
                "With this many or more, the round becomes one clip. It begins 10 seconds before the first kill, ends 5 seconds after the last, and is saved when you die or the round ends.",
                "Bu kadar ya da daha fazla leş aldığın raunt tek klip olur. İlk leşten 10 saniye önce başlar, son leşten 5 saniye sonra biter. Ölünce ya da raunt bitince kaydedilir.",
            )),
            app.settings.field_error("auto_clips.cs2_min_kills"),
            option_group(kills),
        ));
    }

    let limit = Some(auto_clips.max_gb).filter(|&gb| gb > 0);
    let space = section(tr("Space", "Yer")).child(field_row(
        tr("Space for automatic clips", "Otomatik klipler için yer"),
        Some(tr(
            "Over the limit, a new automatic clip deletes the oldest ones for good, not to the Recycle Bin. Clips that you saved, kept, or named stay.",
            "Sınır aşılınca yeni otomatik klip en eskilerini kalıcı olarak siler, Geri Dönüşüm Kutusu'na gitmez. Kendi kaydettiğin, sakladığın ve ad verdiğin klipler durur.",
        )),
        app.settings.field_error("auto_clips.max_gb"),
        space_limit("auto-space-chip", limit, cx, |config, gb| {
            config.auto_clips.max_gb = gb.unwrap_or(0);
        }),
    ));

    div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .child(cs2)
        .child(space)
        .child(note(tr(
            "This only works while Retrace is recording. Warmup, Deathmatch, and Arms Race do not count.",
            "Yalnızca Retrace kayıttayken çalışır. Isınma, Ölüm Maçı ve Silahlanma Yarışı sayılmaz.",
        )))
}
