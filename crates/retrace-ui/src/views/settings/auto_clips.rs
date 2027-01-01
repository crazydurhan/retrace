//! Clips that games save by themselves.

use gpui_kit::{ClipboardItem, Context, IntoElement, ParentElement, Styled, div, px};
use retrace_config::{MIN_KILLS_RANGE, RetraceConfig};
use retrace_core::{DOTA2_LAUNCH_OPTION, tr};
use retrace_ui::theme;

use crate::app::RetraceApp;
use crate::views::widgets::{key, note, option, option_group};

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
        cs2 = cs2.child(field_row(
            tr("Kills in one round", "Bir raunttaki leş sayısı"),
            Some(tr(
                "With this many or more, the round becomes one clip. It begins 10 seconds before the first kill, ends 5 seconds after the last, and is saved when you die or the round ends.",
                "Bu kadar ya da daha fazla leş aldığın raunt tek klip olur. İlk leşten 10 saniye önce başlar, son leşten 5 saniye sonra biter. Ölünce ya da raunt bitince kaydedilir.",
            )),
            app.settings.field_error("auto_clips.cs2_min_kills"),
            kill_options("auto-cs2-kills", auto_clips.cs2_min_kills, cx, |config, kills| {
                config.auto_clips.cs2_min_kills = kills;
            }),
        ));
    }

    let mut dota2 = section("Dota 2").child(setting_switch_row(
        "auto-dota2",
        tr("Save multi-kills", "Çoklu leşleri kaydet"),
        tr(
            "Works like in CS2, but also needs a launch option in Steam. It may make Dota 2 run a little slower.",
            "CS2'deki gibi çalışır, ama Steam'de bir başlatma seçeneği de ister. Dota 2'yi biraz yavaşlatabilir.",
        ),
        auto_clips.dota2,
        cx,
        |config| &mut config.auto_clips.dota2,
    ));
    if auto_clips.dota2 {
        dota2 = dota2
            .child(launch_option_row("copy-dota2-option"))
            .child(field_row(
                tr("Kills in a row", "Art arda leş sayısı"),
                Some(tr(
                    "Kills count together while the next one comes within about 18 seconds, as in the game. 3 is a triple kill, 5 a rampage.",
                    "Bir sonraki leş yaklaşık 18 saniye içinde gelirse birlikte sayılır, oyundaki gibi. 3 triple kill, 5 rampage demek.",
                )),
                app.settings.field_error("auto_clips.dota2_min_kills"),
                kill_options("auto-dota2-kills", auto_clips.dota2_min_kills, cx, |config, kills| {
                    config.auto_clips.dota2_min_kills = kills;
                }),
            ));
    }

    let mut lol = section("League of Legends").child(setting_switch_row(
        "auto-lol",
        tr("Save multi-kills", "Çoklu leşleri kaydet"),
        tr(
            "Experimental. Retrace asks the game for your kills during a match, over an interface that Riot made for this. Its memory is not read, and nothing is put into its folder.",
            "Deneysel. Retrace maç sırasında leşlerini Riot'un bunun için sunduğu arayüzle oyuna sorar. Oyunun belleği okunmaz, klasörüne dosya konmaz.",
        ),
        auto_clips.lol,
        cx,
        |config| &mut config.auto_clips.lol,
    ));
    if auto_clips.lol {
        lol = lol.child(field_row(
            tr("Kills in a row", "Art arda leş sayısı"),
            Some(tr(
                "Kills count together while the next one comes within about 10 seconds, or 30 for the fifth, as in the game. 3 is a triple kill, 5 a pentakill.",
                "Bir sonraki leş yaklaşık 10 saniye içinde gelirse birlikte sayılır, beşincisi için 30 saniye var, oyundaki gibi. 3 triple kill, 5 pentakill demek.",
            )),
            app.settings.field_error("auto_clips.lol_min_kills"),
            kill_options("auto-lol-kills", auto_clips.lol_min_kills, cx, |config, kills| {
                config.auto_clips.lol_min_kills = kills;
            }),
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
        .child(dota2)
        .child(lol)
        .child(space)
        .child(note(tr(
            "This only works while Retrace is recording. In CS2, warmup, Deathmatch, and Arms Race do not count.",
            "Yalnızca Retrace kayıttayken çalışır. CS2'de ısınma, Ölüm Maçı ve Silahlanma Yarışı sayılmaz.",
        )))
}

/// What Dota 2 needs before it tells anything.
pub(super) fn launch_option_row(copy_id: &'static str) -> impl IntoElement {
    field_row(
        tr("Launch option for Dota 2", "Dota 2 başlatma seçeneği"),
        Some(tr(
            "In Steam, right-click Dota 2, choose Properties, and paste this under Launch options. Then start Dota 2 again.",
            "Steam'de Dota 2'ye sağ tıkla, Özellikler'i aç ve bunu Başlatma Seçenekleri'ne yapıştır. Sonra Dota 2'yi yeniden aç.",
        )),
        None,
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(theme::space_md()))
            .child(div().text_sm().child(DOTA2_LAUNCH_OPTION))
            .child(key(copy_id, tr("Copy", "Kopyala")).on_click(|_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(DOTA2_LAUNCH_OPTION.to_string()));
            })),
    )
}

/// Chooses how many kills are worth a clip.
fn kill_options(
    id: &'static str,
    current: u32,
    cx: &mut Context<RetraceApp>,
    set: fn(&mut RetraceConfig, u32),
) -> impl IntoElement + use<> {
    let options = MIN_KILLS_RANGE.map(|kills| {
        option(
            (id, kills as usize),
            kills.to_string(),
            current == kills,
            change(cx, move |config| set(config, kills)),
        )
    });
    option_group(options.collect::<Vec<_>>())
}
