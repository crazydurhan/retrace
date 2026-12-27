//! Pages of the setup window.

use gpui_kit::component::{Icon, IconName, Sizable};
use gpui_kit::{
    AnyElement, Context, Div, FontWeight, InteractiveElement, IntoElement, ParentElement,
    PathBuilder, StatefulInteractiveElement, Styled, Window, WindowControlArea, canvas, div, point,
    px,
};
use retrace_core::{Language, language, tr};
use retrace_ui::installation::Occasion;
use retrace_ui::theme;

use crate::installer::{Installer, Page, title};
use crate::views::motion::page;
use crate::views::scroll::scroll_area;
use crate::views::widgets::{heading, key, main_key, mark, note, option, option_group, text_key};

const BAR_HEIGHT_PX: f32 = 44.0;
const SIDE_WIDTH_PX: f32 = 344.0;
const MARK_PX: f32 = 250.0;
const KEY_HEIGHT_PX: f32 = 44.0;
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Of FFmpeg and of the typeface.
const LICENSES: [&str; 2] = [
    include_str!("../../../../installer/LICENSES/FFMPEG-LGPL-2.1.txt"),
    include_str!("../../assets/fonts/OFL.txt"),
];

pub(crate) fn render_installer(this: &Installer, cx: &mut Context<Installer>) -> impl IntoElement {
    let (name, content) = match &this.page {
        Page::Welcome => ("welcome", beside_mark(100.0, render_welcome(this, cx))),
        Page::Licenses => ("licenses", render_licenses(cx)),
        // The same page for both, so that nothing moves when the last file is there.
        Page::Installing | Page::Opening => ("installing", render_progress(this)),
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
            let content = column(texts).child(keys.flex().gap(px(10.0)).mt(px(8.0)));
            ("failed", beside_mark(this.drawn, content))
        }
    };
    div()
        .flex()
        .flex_col()
        .size_full()
        .bg(theme::bg_window())
        .text_color(theme::text_primary())
        .child(render_bar(this))
        .child(page(name, point(1.0, 0.0), content.flex_1().min_h_0()))
}

/// The title and the window's own keys.
fn render_bar(this: &Installer) -> impl IntoElement + use<> {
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
    let close = if this.is_busy() {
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
                .child(note(title()).font_weight(FontWeight::MEDIUM)),
        )
        .child(
            control("minimize", IconName::WindowMinimize, WindowControlArea::Min)
                .on_click(on_click(|window| window.minimize_window())),
        )
        .child(close)
}

fn beside_mark(percent: f32, content: Div) -> Div {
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
                .child(written_mark(percent)),
        )
        .child(content.flex_1().min_w_0().justify_center().px(px(48.0)))
}

fn column(content: Div) -> Div {
    content.flex().flex_col().gap(px(16.0))
}

fn title_line(text: impl Into<gpui_kit::SharedString>) -> Div {
    heading(text).text_size(px(36.0)).line_height(px(41.0))
}

fn text(text: impl Into<gpui_kit::SharedString>) -> Div {
    note(text).text_size(px(16.0)).line_height(px(24.0))
}

fn tall(key: gpui_kit::component::button::Button) -> gpui_kit::component::button::Button {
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
            .on_click(cx.listener(|this, _, _, cx| this.choose_folder(cx)))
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

fn render_progress(this: &Installer) -> Div {
    let percent = this.drawn.round() as u32;
    let headline = tr!("Installing, {percent}%", "Kuruluyor, yüzde {percent}");
    let step = match (&this.page, percent) {
        (Page::Opening, _) => tr("Opening Retrace.", "Retrace açılıyor."),
        (_, 0) if this.occasion != Occasion::First => {
            tr("Closing Retrace.", "Retrace kapatılıyor.")
        }
        _ => tr("Copying files.", "Dosyalar kopyalanıyor."),
    };
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(26.0))
        .child(written_mark(this.drawn))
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
fn written_mark(percent: f32) -> AnyElement {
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
    .w(px(MARK_PX))
    .h(px(MARK_PX))
    .into_any_element()
}
