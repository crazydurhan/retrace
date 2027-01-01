//! How far a trim is: in place of its key, in the bar at the top, and while the window waits for it
//! to close.

use std::time::Duration;

use gpui_kit::{
    AnimationExt, Context, Div, InteractiveElement, IntoElement, ParentElement, Rgba,
    SpringAnimation, Styled, div, px, relative,
};
use retrace_core::{percent, tr};
use retrace_ui::state::AppTab;
use retrace_ui::theme;

use crate::app::RetraceApp;
use crate::trimming::JobKind;
use crate::views::motion::{self, arrival};
use crate::views::widgets::{heading, key, note, text_key};

fn trimming_label(app: &RetraceApp, done: u32) -> String {
    let done = percent(done);
    match app.job_kind() {
        Some(JobKind::Discord) => tr!(
            "Fitting for Discord {done}",
            "Discord'a sığdırılıyor {done}"
        ),
        Some(JobKind::Join) => tr!("Joining {done}", "Birleştiriliyor {done}"),
        _ => tr!("Trimming {done}", "Kırpılıyor {done}"),
    }
}

pub fn progress_bar(id: &'static str, done: u32, label: Option<String>) -> Div {
    // A label has to stay legible on both sides of the edge.
    let fill = match label {
        Some(_) => theme::key(),
        None => theme::text_primary(),
    };
    div()
        .relative()
        .flex()
        .items_center()
        .rounded(px(theme::radius()))
        .overflow_hidden()
        .bg(theme::bg_well())
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .bg(fill)
                .with_spring(
                    id,
                    SpringAnimation::new(motion::FILL).to(done as f32 / 100.0),
                    |fill, done: f32| fill.w(relative(done.clamp(0.0, 1.0))),
                ),
        )
        .children(label.map(|label| div().relative().px(px(15.0)).text_sm().child(label)))
}

fn cancel_key(id: &'static str, cx: &mut Context<RetraceApp>) -> impl IntoElement + use<> {
    text_key(id, tr("Cancel", "İptal")).on_click(cx.listener(|this, _, _, cx| this.cancel_trim(cx)))
}

/// Takes the place of the key that started the trim.
pub fn render_trim_progress(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> Option<impl IntoElement + use<>> {
    let done = app.trimmed_percent()?;
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(theme::space_sm()))
            .child(
                progress_bar("trim-progress", done, Some(trimming_label(app, done)))
                    .w(px(230.0))
                    .h(px(36.0)),
            )
            .child(cancel_key("cancel-trim-btn", cx)),
    )
}

/// Tells about the trim on every page but the one it was started on.
pub fn render_trim_status(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> Option<impl IntoElement + use<>> {
    let on_player_page = app.state.active_tab == AppTab::Clips && !app.library.grid;
    let done = app.trimmed_percent().filter(|_| !on_player_page)?;
    Some(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .mr(px(theme::space_lg()))
            .child(div().text_sm().child(trimming_label(app, done)))
            .child(cancel_key("nav-cancel-trim-btn", cx)),
    )
}

/// How far an upload is, with a key that stops it.
pub fn render_upload_progress(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> Option<impl IntoElement + use<>> {
    let (done, label) = match app.uploaded_percent() {
        Some(done) => shown_upload(app, done),
        None if app.drive_connecting() => (
            0,
            tr("Continue in the browser", "Tarayıcıda devam et").to_string(),
        ),
        None => return None,
    };
    Some(
        div()
            .flex()
            .items_center()
            .gap(px(theme::space_sm()))
            .child(
                progress_bar("upload-progress", done, Some(label))
                    .w(px(230.0))
                    .h(px(36.0)),
            )
            .child(
                text_key("cancel-upload-btn", tr("Cancel", "İptal"))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_drive(cx))),
            ),
    )
}

/// The step that an upload is at, with its part in percent.
fn shown_upload(app: &RetraceApp, uploaded: u32) -> (u32, String) {
    match app.copied_percent() {
        Some(part) => {
            let done = percent(part);
            (part, tr!("Preparing {done}", "Hazırlanıyor {done}"))
        }
        None => {
            let done = percent(uploaded);
            (uploaded, tr!("Uploading {done}", "Yükleniyor {done}"))
        }
    }
}

/// Tells about the upload on every page but the player's.
pub fn render_upload_status(
    app: &RetraceApp,
    cx: &mut Context<RetraceApp>,
) -> Option<impl IntoElement + use<>> {
    let on_player_page = app.state.active_tab == AppTab::Clips && !app.library.grid;
    let done = app.uploaded_percent().filter(|_| !on_player_page)?;
    Some(
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .mr(px(theme::space_lg()))
            .child(div().text_sm().child(shown_upload(app, done).1))
            .child(
                text_key("nav-cancel-upload-btn", tr("Cancel", "İptal"))
                    .on_click(cx.listener(|this, _, _, cx| this.cancel_drive(cx))),
            ),
    )
}

/// Covers the window that waits to close.
pub fn render_closing(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement + use<> {
    // A clip that is being made comes first if both go on.
    let uploading = app.uploaded_percent().filter(|_| app.trim_job.is_none());
    let (title, explanation, discard) = if uploading.is_some() {
        (
            tr("Uploading your clip", "Klibin yükleniyor"),
            tr(
                "The window closes by itself when the clip is in your Google Drive. Its link is copied then.",
                "Klip Google Drive'ına yüklenince pencere kendiliğinden kapanır ve linki kopyalanır.",
            ),
            tr("Stop and close", "Yüklemeyi bırak ve kapat"),
        )
    } else {
        (
            tr("Finishing your clip", "Klibin tamamlanıyor"),
            tr(
                "The window closes by itself when the clip is saved.",
                "Klip kaydedilince pencere kendiliğinden kapanır.",
            ),
            tr("Discard and close", "Klibi bırak ve kapat"),
        )
    };
    let done = uploading
        .map(|done| shown_upload(app, done).0)
        .or(app.trimmed_percent())
        .unwrap_or(0);
    let panel = div()
        .flex()
        .flex_col()
        .gap(px(theme::space_lg()))
        .w(px(480.0))
        .p(px(theme::space_xl()))
        .rounded(px(theme::radius()))
        .bg(theme::bg_panel())
        .child(
            div()
                .flex()
                .flex_col()
                .child(heading(title))
                .child(note(explanation)),
        )
        .child(progress_bar("closing-progress", done, None).h(px(8.0)))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::space_sm()))
                .child(
                    key(
                        "keep-open-btn",
                        tr("Keep window open", "Pencereyi açık tut"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.keep_window_open(cx))),
                )
                .child(text_key("discard-trim-btn", discard).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.cancel_trim(cx);
                        this.cancel_drive(cx);
                    },
                ))),
        );
    div()
        .id("closing")
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(Rgba {
            a: 0.86,
            ..theme::bg_window()
        })
        .child(arrival("closing-panel", Some(Duration::ZERO), panel))
}
