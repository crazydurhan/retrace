//! Pages of the window that removes Retrace.

use gpui_kit::component::switch::Switch;
use gpui_kit::{Context, Div, IntoElement, ParentElement, Styled, div, point, px};
use retrace_core::tr;
use retrace_ui::theme;

use crate::uninstaller::{Page, Uninstaller, title};
use crate::views::installer::{
    below_mark, beside_mark, column, render_bar, row, tall, text, title_line,
};
use crate::views::motion::page;
use crate::views::widgets::{key, main_key};

pub(crate) fn render_uninstaller(
    this: &Uninstaller,
    cx: &mut Context<Uninstaller>,
) -> impl IntoElement + use<> {
    let (name, content) = match this.page {
        Page::Question => (
            "question",
            beside_mark(this.drawn, render_question(this, cx)),
        ),
        Page::Removing => (
            "removing",
            below_mark(
                this.drawn,
                tr("Removing Retrace", "Retrace kaldırılıyor"),
                tr("Your clips stay.", "Kliplerin kalıyor."),
            ),
        ),
        Page::Done => ("done", beside_mark(this.drawn, render_done(this))),
        Page::Failed => {
            let texts = column(div())
                .child(title_line(tr(
                    "Retrace was not removed completely",
                    "Retrace tam kaldırılamadı",
                )))
                .child(text(tr(
                    "Restart the computer and try again in the Windows settings under Apps.",
                    "Bilgisayarı yeniden başlat ve Windows ayarlarındaki Uygulamalar bölümünden yeniden dene.",
                )))
                .child(render_keys(false, this));
            ("failed", beside_mark(this.drawn, texts))
        }
    };
    div()
        .flex()
        .flex_col()
        .size_full()
        .bg(theme::bg_window())
        .text_color(theme::text_primary())
        .child(render_bar(title(), this.is_busy()))
        .child(page(name, point(1.0, 0.0), content.flex_1().min_h_0()))
}

fn render_question(this: &Uninstaller, cx: &mut Context<Uninstaller>) -> Div {
    let clips = this.clips.display();
    let settings = Switch::new("settings")
        .checked(this.with_settings)
        .on_click(cx.listener(|this, on: &bool, _, cx| {
            this.with_settings = *on;
            cx.notify();
        }));
    let keys = div()
        .flex()
        .gap(px(10.0))
        .child(
            tall(main_key("remove", tr("Remove", "Kaldır")))
                .on_click(cx.listener(|this, _, _, cx| this.remove(cx))),
        )
        .child(
            tall(key("keep", tr("Cancel", "Vazgeç")))
                .on_click(|_, window, _| window.remove_window()),
        );
    column(div())
        .child(title_line(tr("Remove Retrace?", "Retrace kaldırılsın mı?")))
        .child(text(tr!(
            "Your clips stay where they are:\n{clips}",
            "Kliplerin olduğu yerde kalır:\n{clips}"
        )))
        .child(
            row(
                tr("Delete my settings too", "Ayarlarım da silinsin"),
                tr(
                    "Also the names and trims in the gallery.",
                    "Galerideki adlar ve kırpmalar da gider.",
                ),
                None,
                settings,
            )
            .border_b_1()
            .my(px(8.0)),
        )
        .child(keys)
}

fn render_done(this: &Uninstaller) -> Div {
    let has_clips = std::fs::read_dir(&this.clips).is_ok_and(|mut files| files.next().is_some());
    let clips = this.clips.display();
    column(div())
        .child(title_line(tr("Retrace is removed", "Retrace kaldırıldı")))
        .children(has_clips.then(|| {
            text(tr!(
                "Your clips are still here:\n{clips}",
                "Kliplerin hâlâ burada:\n{clips}"
            ))
        }))
        .child(render_keys(has_clips, this))
}

fn render_keys(has_clips: bool, this: &Uninstaller) -> Div {
    let clips = this.clips.clone();
    div()
        .flex()
        .gap(px(10.0))
        .mt(px(8.0))
        .child(
            tall(main_key("close-window", tr("Close", "Kapat")))
                .on_click(|_, window, _| window.remove_window()),
        )
        .children(has_clips.then(|| {
            tall(key("clips", tr("Open my clips", "Kliplerimi aç")))
                .on_click(move |_, _, cx| cx.open_with_system(&clips))
        }))
}
