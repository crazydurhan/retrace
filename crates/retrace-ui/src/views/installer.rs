//! Pages of the setup window.

use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, IconName, Sizable};
use gpui_kit::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement,
    PathBuilder, StatefulInteractiveElement, Styled, Window, WindowControlArea, canvas, div, point,
    px, relative,
};
use retrace_config::InstallUpdates;
use retrace_core::{Language, file_size, language, tr};
use retrace_ui::installation::{Answers, Occasion};
use retrace_ui::state::{QUICK_DURATIONS, format_span};
use retrace_ui::theme;

use crate::installer::{Folder, Installer, Page, Step, log_path, title};
use crate::views::motion::page;
use crate::views::scroll::scroll_area;
use crate::views::widgets::{
    Choice, heading, key, main_key, mark, note, option, option_group, text_key,
};

const BAR_HEIGHT_PX: f32 = 44.0;
const SIDE_WIDTH_PX: f32 = 344.0;
const MARK_PX: f32 = 250.0;
const KEY_HEIGHT_PX: f32 = 44.0;
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Of Retrace, FFmpeg, and the typeface.
const LICENSES: [&str; 3] = [
    include_str!("../../../../LICENSE-MIT"),
    include_str!("../../../../installer/LICENSES/FFMPEG-LGPL-2.1.txt"),
    include_str!("../../assets/fonts/OFL.txt"),
];

pub(crate) fn render_installer(this: &Installer, cx: &mut Context<Installer>) -> impl IntoElement {
    let (name, content) = match &this.page {
        Page::Welcome => ("welcome", beside_mark(100.0, render_welcome(this, cx))),
        Page::Questions(step) => {
            let name = match step {
                Step::Recording => "recording",
                Step::Clips => "clips",
                Step::Computer => "computer",
            };
            (name, render_questions(this, *step, cx))
        }
        Page::Licenses => ("licenses", render_licenses(cx)),
        // The same page for both, so that nothing moves when the last file is there.
        Page::Installing | Page::Opening => ("installing", render_progress(this, cx)),
        Page::Failed(problem) => {
            let texts = div()
                .child(title_line(tr(
                    "Retrace was not installed",
                    "Retrace kurulamadı",
                )))
                .child(text(problem.clone()));
            let keys = div()
                .child(
                    tall(main_key("retry", tr("Try again", "Yeniden dene")))
                        .on_click(cx.listener(|this, _, _, cx| this.install(cx))),
                )
                .child(
                    tall(text_key("back", tr("Back", "Geri")))
                        .on_click(cx.listener(|this, _, _, cx| this.show(Page::Welcome, cx))),
                );
            let log = link("log", tr("Show the log", "Günlüğü göster"))
                .on_click(|_, _, cx| cx.reveal_path(&log_path()));
            let content = column(texts)
                .child(keys.flex().gap(px(10.0)).mt(px(8.0)))
                .children(log_path().exists().then(|| div().flex().child(log)));
            ("failed", beside_mark(this.drawn, content))
        }
    };
    div()
        .flex()
        .flex_col()
        .size_full()
        .bg(theme::bg_window())
        .text_color(theme::text_primary())
        .track_focus(&this.focus)
        .on_key_down(cx.listener(|this, event, _, cx| this.on_key(event, cx)))
        .child(render_bar(title(), this.is_busy()))
        .child(page(
            name,
            point(this.direction, 0.0),
            content.flex_1().min_h_0(),
        ))
}

/// The title and the window's own keys.
pub(super) fn render_bar(title: &'static str, is_busy: bool) -> impl IntoElement + use<> {
    let control = |id: &'static str, icon: IconName, area: WindowControlArea| {
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w(px(46.0))
            .h_full()
            .text_color(theme::text_secondary())
            .hover(|s| s.bg(theme::key()).text_color(theme::text_primary()))
            .window_control_area(area)
            .child(Icon::new(icon).small())
    };
    // Windows handles these areas itself.
    let on_click = |act: fn(&mut Window)| {
        move |_: &gpui_kit::ClickEvent, window: &mut Window, _: &mut gpui_kit::App| {
            if cfg!(not(windows)) {
                act(window);
            }
        }
    };
    // It keeps its place while Retrace is being installed, or the other key would move under the
    // pointer.
    let close = if is_busy {
        control("close", IconName::WindowClose, WindowControlArea::Drag).opacity(0.3)
    } else {
        control("close", IconName::WindowClose, WindowControlArea::Close)
            .on_click(on_click(|window| window.remove_window()))
    };
    div()
        .flex()
        .flex_shrink_0()
        .h(px(BAR_HEIGHT_PX))
        .bg(theme::bg_well())
        .child(
            div()
                .flex()
                .flex_1()
                .items_center()
                .gap(px(10.0))
                .pl(px(16.0))
                .window_control_area(WindowControlArea::Drag)
                .child(mark(18.0))
                .child(note(title).font_weight(FontWeight::MEDIUM)),
        )
        .child(
            control("minimize", IconName::WindowMinimize, WindowControlArea::Min)
                .on_click(on_click(|window| window.minimize_window())),
        )
        .child(close)
}

pub(super) fn beside_mark(percent: f32, content: Div) -> Div {
    div()
        .flex()
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .w(px(SIDE_WIDTH_PX))
                .bg(theme::bg_panel())
                .child(written_mark(MARK_PX, percent)),
        )
        .child(content.flex_1().min_w_0().justify_center().px(px(48.0)))
}

pub(super) fn column(content: Div) -> Div {
    content.flex().flex_col().gap(px(16.0))
}

pub(super) fn title_line(text: impl Into<gpui_kit::SharedString>) -> Div {
    heading(text).text_size(px(36.0)).line_height(px(41.0))
}

pub(super) fn text(text: impl Into<gpui_kit::SharedString>) -> Div {
    note(text).text_size(px(16.0)).line_height(px(24.0))
}

pub(super) fn tall(
    key: gpui_kit::component::button::Button,
) -> gpui_kit::component::button::Button {
    key.h(px(KEY_HEIGHT_PX)).px(px(20.0))
}

fn render_welcome(this: &Installer, cx: &mut Context<Installer>) -> Div {
    let installed = this.request.installed.as_deref().unwrap_or_default();
    let (headline, texts, action) = match this.occasion {
        Occasion::First => (
            tr("Keep what just happened", "Az önce olan kaçmasın").to_string(),
            tr(
                "Retrace keeps the last moments of your screen in memory. Press the shortcut, and they become a clip.",
                "Retrace ekranının son anlarını bellekte tutar. Kısayola basınca klip olur.",
            )
            .to_string(),
            tr("Install", "Hemen kur"),
        ),
        Occasion::Update => (
            tr!("Retrace {VERSION} is ready", "Retrace {VERSION} hazır"),
            tr!(
                "You have {installed} now. Your settings and clips stay as they are.",
                "Şu an {installed} yüklü. Ayarların ve kliplerin olduğu gibi kalır."
            ),
            tr("Update", "Güncelle"),
        ),
        Occasion::Again => (
            tr!(
                "Retrace {VERSION} is installed already",
                "Retrace {VERSION} zaten yüklü"
            ),
            tr(
                "Installing it again replaces its files. Your settings and clips stay as they are.",
                "Yeniden kurmak dosyalarını yeniler. Ayarların ve kliplerin olduğu gibi kalır.",
            )
            .to_string(),
            tr("Install again", "Yeniden kur"),
        ),
        Occasion::Back => (
            tr("You have a newer version", "Daha yeni bir sürüm yüklü").to_string(),
            tr!(
                "You have {installed}, and this is {VERSION}. The older version may not understand all of your settings.",
                "Sende {installed} yüklü, bu ise {VERSION}. Eski sürüm bazı ayarlarını tanımayabilir."
            ),
            tr("Install anyway", "Yine de kur"),
        ),
    };
    let first = this.occasion == Occasion::First;
    let closes = (!first).then(|| {
        text(tr(
            "Retrace closes for a short time. What it holds in memory is lost.",
            "Retrace kısa süre kapanıp yeniden açılır. Bellekteki kayıt silinir.",
        ))
    });
    let folder = this.folder.as_ref().map(|folder| {
        let folder = folder.display();
        note(tr!("Installs to {folder}", "Kurulacağı yer: {folder}"))
    });
    let problem = this
        .folder_problem
        .clone()
        .map(|problem| note(problem).text_color(theme::hex(theme::ERROR_TEXT)));
    let choose = first.then(|| {
        link("folder", tr("Installation folder", "Kurulum klasörü"))
            .on_click(cx.listener(|this, _, _, cx| this.choose_folder(Folder::Retrace, cx)))
    });
    column(div())
        .child(title_line(headline))
        .child(text(texts))
        .children(closes)
        // Later it is one of the settings.
        .children(first.then(|| render_languages(cx)))
        .child(
            tall(main_key("install", action))
                .w_full()
                .mt(px(8.0))
                .on_click(cx.listener(|this, _, _, cx| this.install(cx))),
        )
        .children(first.then(|| {
            tall(key(
                "choose",
                tr("Choose my settings", "Ayarlarımı seçeyim"),
            ))
            .w_full()
            .on_click(cx.listener(|this, _, _, cx| {
                this.show(Page::Questions(Step::Recording), cx);
            }))
        }))
        .children(folder)
        .children(problem)
        .child(
            div().flex().gap(px(18.0)).children(choose).child(
                link("licenses", tr("Licenses", "Lisanslar"))
                    .on_click(cx.listener(|this, _, _, cx| this.show(Page::Licenses, cx))),
            ),
        )
}

fn link(id: &'static str, label: &'static str) -> gpui_kit::Stateful<Div> {
    note(label)
        .id(id)
        .py(px(6.0))
        .underline()
        .cursor_pointer()
        .hover(|s| s.text_color(theme::text_primary()))
}

fn render_languages(cx: &mut Context<Installer>) -> impl IntoElement + use<> {
    let languages = [
        (Language::Turkish, "tr", "Türkçe"),
        (Language::English, "en", "English"),
    ]
    .map(|(each, code, name)| {
        option(
            ("setup-language", each as usize),
            name,
            language() == each,
            cx.listener(move |this, _, window, cx| this.choose_language(each, code, window, cx)),
        )
    });
    option_group(languages)
}

/// One page of questions with the keys below it.
fn render_questions(this: &Installer, step: Step, cx: &mut Context<Installer>) -> Div {
    let (headline, hint, rows) = match step {
        Step::Recording => (
            tr("What should be recorded?", "Ne kaydedilsin?"),
            tr(
                "You can change all of this in the settings later.",
                "Hepsini sonra ayarlardan değiştirebilirsin.",
            ),
            render_recording(this, cx),
        ),
        Step::Clips => (
            tr("Which keys, and where to?", "Klipler nereye, hangi tuşla?"),
            tr(
                "The shortcut works in every game.",
                "Kısayol her oyunda çalışır.",
            ),
            render_clips(this, cx),
        ),
        Step::Computer => (
            tr("How should it run?", "Bilgisayarında nasıl çalışsın?"),
            tr(
                "Recording goes on in the system tray when you close the window.",
                "Pencereyi kapatsan da kayıt sistem tepsisinde sürer.",
            ),
            render_computer(this, cx),
        ),
    };
    let index = Step::ALL.iter().position(|each| *each == step).unwrap_or(0);
    let place = [
        tr("Step 1 of 3", "Üç adımdan ilki"),
        tr("Step 2 of 3", "Üç adımdan ikincisi"),
        tr("Last step", "Son adım"),
    ][index];
    let go_on = if step == Step::Computer {
        tr("Install", "Kur")
    } else {
        tr("Continue", "Devam")
    };
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .px(px(44.0))
                .pt(px(28.0))
                .child(heading(headline).text_size(px(29.0)).line_height(px(34.0)))
                .child(text(hint).mt(px(4.0)).mb(px(20.0)))
                .child(rows),
        )
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_between()
                .h(px(80.0))
                .px(px(44.0))
                .bg(theme::bg_panel())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(written_mark(34.0, [30.0, 64.0, 88.0][index]))
                        .child(note(place)),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(10.0))
                        .child(tall(key("questions-back", tr("Back", "Geri"))).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.go_back(step, cx);
                            }),
                        ))
                        .child(tall(main_key("questions-on", go_on)).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.go_on(step, cx);
                            },
                        ))),
                ),
        )
}

pub(super) fn row(
    label: &'static str,
    hint: impl Into<gpui_kit::SharedString>,
    problem: Option<gpui_kit::SharedString>,
    control: impl IntoElement,
) -> Div {
    let hint = match problem {
        Some(problem) => note(problem).text_color(theme::hex(theme::ERROR_TEXT)),
        None => note(hint),
    };
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(24.0))
        .min_h(px(78.0))
        .border_t_1()
        .border_color(theme::line())
        .child(
            div()
                .flex()
                .flex_col()
                .min_w(px(180.0))
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child(label),
                )
                .child(hint),
        )
        .child(div().flex().flex_shrink_0().child(control))
}

/// An option that puts `value` into the answers.
fn answer<T: Copy + PartialEq + 'static>(
    id: (&'static str, usize),
    label: impl Into<gpui_kit::SharedString>,
    now: T,
    value: T,
    set: fn(&mut Answers, T),
    cx: &mut Context<Installer>,
) -> Choice {
    option(
        id,
        label,
        now == value,
        cx.listener(move |this, _, _, cx| {
            set(&mut this.answers, value);
            cx.notify();
        }),
    )
}

fn switch(
    id: &'static str,
    on: bool,
    set: fn(&mut Answers, bool),
    cx: &mut Context<Installer>,
) -> Switch {
    Switch::new(id)
        .checked(on)
        .on_click(cx.listener(move |this, on: &bool, _, cx| {
            set(&mut this.answers, *on);
            cx.notify();
        }))
}

fn render_recording(this: &Installer, cx: &mut Context<Installer>) -> Div {
    let settings = &this.answers.settings;
    let secs = settings.replay.duration_secs;
    let mut lengths = QUICK_DURATIONS.to_vec();
    if !lengths.contains(&secs) {
        lengths.push(secs);
        lengths.sort_unstable();
    }
    let lengths = lengths.into_iter().map(|each| {
        let set = |answers: &mut Answers, secs| answers.settings.replay.duration_secs = secs;
        answer(
            ("length", each as usize),
            format_span(each),
            secs,
            each,
            set,
            cx,
        )
    });
    let lengths = option_group(lengths.collect::<Vec<_>>());

    let general = &settings.general;
    // Whether games start the recording, and whether it starts with Retrace.
    let now = (
        general.record_in_games,
        general.auto_start_buffer && !general.record_in_games,
    );
    let when = [
        ((true, false), tr("While a game runs", "Oyun açıkken")),
        ((false, true), tr("Always", "Her zaman")),
        ((false, false), tr("When I start it", "Ben başlatınca")),
    ];
    let hint = match now {
        (true, _) => tr(
            "Stops after the game is closed.",
            "Oyun kapanınca kayıt da durur.",
        ),
        (_, true) => tr(
            "The desktop and the browser are recorded too.",
            "Masaüstü ve tarayıcı da kayda girer.",
        ),
        _ => tr(
            "You start each recording yourself.",
            "Kaydı her seferinde sen açarsın.",
        ),
    };
    let when = when.into_iter().enumerate().map(|(index, (value, label))| {
        let set = |answers: &mut Answers, (in_games, at_start): (bool, bool)| {
            answers.settings.general.record_in_games = in_games;
            answers.settings.general.auto_start_buffer = at_start || in_games;
        };
        answer(("when", index), label, now, value, set, cx)
    });
    let when = option_group(when.collect::<Vec<_>>());

    let [.., longest] = QUICK_DURATIONS;
    let span = format_span(longest.max(secs));
    let strip = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .mb(px(12.0))
        .child(
            div()
                .flex()
                .justify_end()
                .h(px(56.0))
                .rounded(px(theme::radius()))
                .overflow_hidden()
                .bg(theme::bg_well())
                .child(div().h_full().w(relative(this.strip)).bg(theme::signal())),
        )
        .child(
            div()
                .flex()
                .justify_between()
                .child(note(tr!("{span} ago", "{span} önce")))
                .child(note(tr("now", "şimdi"))),
        );
    let mb = this.answers.memory_mb();
    div()
        .child(strip)
        .child(row(
            tr("How much stays in memory?", "Ne kadarı bellekte kalsın?"),
            tr!(
                "Takes about {mb} MB of memory.",
                "Yaklaşık {mb} MB bellek kullanır."
            ),
            None,
            lengths,
        ))
        .child(row(
            tr("When should it record?", "Ne zaman kaydetsin?"),
            hint,
            None,
            when,
        ))
        .child(row(
            tr("Record my microphone too", "Mikrofonum da kaydedilsin"),
            tr(
                "Your own voice is in the clips.",
                "Kendi sesin de klipte olur.",
            ),
            None,
            switch(
                "microphone",
                this.answers.records_microphone(),
                Answers::set_records_microphone,
                cx,
            ),
        ))
}

fn render_clips(this: &Installer, cx: &mut Context<Installer>) -> Div {
    let replay = &this.answers.settings.replay;
    let shortcut = if this.listening {
        tr("Press the keys", "Tuşlara bas").to_string()
    } else {
        this.answers.settings.hotkeys.save_replay.clone()
    };
    let border = if this.listening {
        theme::text_primary()
    } else {
        theme::line()
    };
    let shortcut = div()
        .id("shortcut")
        .flex()
        .items_center()
        .justify_center()
        .min_w(px(170.0))
        .h(px(KEY_HEIGHT_PX))
        .px(px(16.0))
        .rounded(px(theme::radius()))
        .border_1()
        .border_color(border)
        .bg(theme::bg_well())
        .text_size(px(16.0))
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .hover(|s| s.border_color(theme::text_secondary()))
        .on_click(cx.listener(|this, _, window, cx| this.listen(window, cx)))
        .child(shortcut);

    let folder = div()
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .max_w(px(330.0))
                .px(px(14.0))
                .py(px(9.0))
                .rounded(px(theme::radius()))
                .bg(theme::bg_well())
                .text_sm()
                .truncate()
                .child(replay.output_dir.display().to_string()),
        )
        .child(
            key("clips-folder", tr("Change", "Değiştir"))
                .on_click(cx.listener(|this, _, _, cx| this.choose_folder(Folder::Clips, cx))),
        );
    let space = match this.free_bytes.map(file_size) {
        Some(free) => tr!("{free} are free there.", "Orada {free} boş yer var."),
        None => tr(
            "A drive with free space is best.",
            "Boş yeri olan bir sürücü en iyisi.",
        )
        .to_string(),
    };

    let limit = replay.max_clips_gb;
    let mut limits = vec![None, Some(50), Some(100)];
    if !limits.contains(&limit) {
        limits.push(limit);
        limits.sort_unstable();
    }
    let limits = limits.into_iter().map(|each| {
        let label = each.map_or(tr("No limit", "Sınırsız").to_string(), |gb| {
            format!("{gb} GB")
        });
        let set = |answers: &mut Answers, limit| answers.settings.replay.max_clips_gb = limit;
        answer(
            ("limit", each.unwrap_or(0) as usize),
            label,
            limit,
            each,
            set,
            cx,
        )
    });
    let limits = option_group(limits.collect::<Vec<_>>());

    div()
        .child(row(
            tr("Shortcut for saving", "Kaydetme kısayolu"),
            if this.listening {
                tr("Press Esc to cancel.", "Vazgeçmek için Esc'ye bas.")
            } else {
                tr(
                    "Click the box to change it, then press the new keys.",
                    "Değiştirmek için kutuya tıkla, yeni tuşlara bas.",
                )
            },
            this.shortcut_problem.clone(),
            shortcut,
        ))
        .child(row(
            tr("Clips folder", "Klip klasörü"),
            space,
            this.folder_problem.clone(),
            folder,
        ))
        .child(row(
            tr("Space for clips", "Klipler ne kadar yer kaplasın?"),
            tr(
                "When it is full, the oldest clips are deleted. Clips that you keep stay.",
                "Dolunca en eski klipler silinir. Sakladıkların kalır.",
            ),
            None,
            limits,
        ))
}

fn render_computer(this: &Installer, cx: &mut Context<Installer>) -> Div {
    let updates = this.answers.settings.general.install_updates;
    let choices = [
        (
            InstallUpdates::OnRequest,
            tr("When I ask for it", "Ben isteyince"),
        ),
        (
            InstallUpdates::OnStartOrQuit,
            tr("When it starts or quits", "Açılışta ya da kapanışta"),
        ),
    ];
    let choices = choices
        .into_iter()
        .enumerate()
        .map(|(index, (value, label))| {
            let set = |answers: &mut Answers, when| answers.settings.general.install_updates = when;
            answer(("updates", index), label, updates, value, set, cx)
        });
    let choices = option_group(choices.collect::<Vec<_>>());
    div()
        .child(row(
            tr("Start with Windows", "Windows açılınca başlasın"),
            tr(
                "In the background, without a window.",
                "Arka planda, pencere açmadan.",
            ),
            None,
            switch(
                "autostart",
                this.answers.start_with_windows,
                |answers, on| answers.start_with_windows = on,
                cx,
            ),
        ))
        .child(row(
            tr("Icon on the desktop", "Masaüstüne simge koy"),
            tr(
                "The Start menu gets one either way.",
                "Başlat menüsüne her durumda eklenir.",
            ),
            None,
            switch(
                "desktop-icon",
                this.answers.desktop_icon,
                |answers, on| answers.desktop_icon = on,
                cx,
            ),
        ))
        .child(row(
            tr(
                "When to install updates?",
                "Güncellemeler ne zaman kurulsun?",
            ),
            tr(
                "Never by itself during a recording.",
                "Kayıt sürerken kendiliğinden kurulmaz.",
            ),
            None,
            choices,
        ))
}

fn render_licenses(cx: &mut Context<Installer>) -> Div {
    let texts = LICENSES.map(|license| note(license).child(div().h(px(32.0))));
    div()
        .flex()
        .flex_col()
        .child(
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_between()
                .px(px(44.0))
                .py(px(20.0))
                .child(heading(tr("Licenses", "Lisanslar")))
                .child(
                    key("licenses-back", tr("Back", "Geri"))
                        .on_click(cx.listener(|this, _, _, cx| this.show(Page::Welcome, cx))),
                ),
        )
        .child(scroll_area("licenses", div().px(px(44.0)).children(texts)))
}

fn render_progress(this: &Installer, cx: &mut Context<Installer>) -> Div {
    let percent = this.drawn.round() as u32;
    let cancelling = this.is_cancelling();
    let headline = if cancelling {
        tr("Cancelling", "Vazgeçiliyor").to_string()
    } else {
        tr!("Installing, {percent}%", "Kuruluyor, yüzde {percent}")
    };
    let step = match (&this.page, percent) {
        _ if cancelling => tr(
            "Removing the copied files.",
            "Kopyalanan dosyalar siliniyor.",
        ),
        (Page::Opening, _) => tr("Opening Retrace.", "Retrace açılıyor."),
        (_, 0) if this.occasion != Occasion::First => {
            tr("Closing Retrace.", "Retrace kapatılıyor.")
        }
        _ => tr("Copying files.", "Dosyalar kopyalanıyor."),
    };
    let can_cancel = matches!(this.page, Page::Installing) && !cancelling && this.can_cancel();
    let cancel = can_cancel.then(|| {
        text_key("cancel", tr("Cancel", "Vazgeç"))
            .on_click(cx.listener(|this, _, _, cx| this.cancel(cx)))
    });
    below_mark(this.drawn, headline, step)
        // Its place stays, or the mark would jump when the key goes.
        .child(div().h(px(36.0)).children(cancel))
}

/// The mark, drawn as far as `percent`, with what is going on below it.
pub(super) fn below_mark(
    percent: f32,
    headline: impl Into<gpui_kit::SharedString>,
    step: impl Into<gpui_kit::SharedString>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(22.0))
        .child(written_mark(MARK_PX, percent))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.0))
                .child(
                    title_line(headline)
                        .text_size(px(28.0))
                        .line_height(px(33.0)),
                )
                .child(text(step)),
        )
}

type Corners = [(f32, f32); 4];
type Stroke = (Corners, f32, f32);

/// Bars and return strokes of the mark on its 64 units wide grid: the four corners in the order in
/// which the beam draws them, and the percentages between which that happens.
const STROKES: [Stroke; 6] = [
    (
        [(6.0, 8.5), (6.0, 17.5), (58.0, 8.5), (58.0, 17.5)],
        0.0,
        30.0,
    ),
    (
        [(50.0, 17.5), (58.0, 17.5), (6.0, 27.5), (14.0, 27.5)],
        30.0,
        34.0,
    ),
    (
        [(6.0, 27.5), (6.0, 36.5), (58.0, 27.5), (58.0, 36.5)],
        34.0,
        64.0,
    ),
    (
        [(50.0, 36.5), (58.0, 36.5), (6.0, 46.5), (14.0, 46.5)],
        64.0,
        68.0,
    ),
    (
        [(6.0, 46.5), (6.0, 55.5), (28.0, 46.5), (28.0, 55.5)],
        68.0,
        88.0,
    ),
    (
        [(28.0, 46.5), (28.0, 55.5), (39.0, 46.5), (39.0, 55.5)],
        88.0,
        100.0,
    ),
];

/// The mark, drawn as far as `percent`. The rest of it is dim.
fn written_mark(size: f32, percent: f32) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let unit = bounds.size.width / 64.0;
            let mut paint = |corners: Corners, part: f32, color: gpui_kit::Rgba| {
                let between = |from: (f32, f32), to: (f32, f32)| {
                    let x = from.0 + (to.0 - from.0) * part;
                    let y = from.1 + (to.1 - from.1) * part;
                    (x, y)
                };
                let [a, b, c, d] = corners;
                let mut path = PathBuilder::fill();
                for (index, (x, y)) in [a, b, between(b, d), between(a, c)].into_iter().enumerate()
                {
                    let at = bounds.origin + point(unit * x, unit * y);
                    if index == 0 {
                        path.move_to(at);
                    } else {
                        path.line_to(at);
                    }
                }
                path.close();
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            };
            for (index, (corners, from, to)) in STROKES.into_iter().enumerate() {
                let part = ((percent - from) / (to - from)).clamp(0.0, 1.0);
                if part < 1.0 {
                    paint(corners, 1.0, theme::key());
                }
                if part > 0.0 {
                    let is_end = index == STROKES.len() - 1;
                    paint(
                        corners,
                        part,
                        if is_end {
                            theme::signal()
                        } else {
                            theme::text_primary()
                        },
                    );
                }
            }
        },
    )
    .w(px(size))
    .h(px(size))
    .into_any_element()
}
