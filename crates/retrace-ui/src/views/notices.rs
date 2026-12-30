//! Message bars at the top of a page. They push the page down as they appear and let it back up as
//! they leave.

use std::cell::RefCell;
use std::time::Instant;

use gpui_kit::{
    AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, RenderOnce, Styled,
    Window, div, px,
};
use retrace_core::tr;
use retrace_ui::theme;
use retrace_ui::trouble::Problem;
use retrace_ui::updates::{self, LastUpdate};

use crate::app::RetraceApp;
use crate::views::motion::{self, notice_arrival, notice_departure};
use crate::views::widgets::{Symbol, key, quiet_symbol_key};

/// What a [`notice`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    /// Something finished as asked.
    Info,
    /// Something needs attention but Retrace keeps working.
    Warning,
    /// Something failed.
    Error,
}

impl NoticeKind {
    /// Text color for this kind on any dark surface.
    pub fn color(self) -> gpui_kit::Rgba {
        match self {
            Self::Info => theme::text_primary(),
            Self::Warning => theme::hex(theme::WARNING_TEXT),
            Self::Error => theme::hex(theme::ERROR_TEXT),
        }
    }
}

/// A full-width message bar.
#[derive(IntoElement)]
pub struct Notice {
    id: &'static str,
    kind: NoticeKind,
    text: String,
    actions: Vec<AnyElement>,
}

/// A full-width message bar. Append the action or dismiss control with `.child(..)`.
pub fn notice(id: &'static str, kind: NoticeKind, text: impl Into<String>) -> Notice {
    Notice {
        id,
        kind,
        text: text.into(),
        actions: Vec::new(),
    }
}

/// Takes a notice away.
pub fn dismiss_key(
    id: &'static str,
    dismiss: fn(&mut RetraceApp),
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement + use<> {
    quiet_symbol_key(id, Symbol::Close, tr("Dismiss", "Kapat"), "").on_click(cx.listener(
        move |this, _, _, cx| {
            dismiss(this);
            cx.notify();
        },
    ))
}

/// Says what went wrong and offers the step that helps.
pub fn problem_notice(
    id: &'static str,
    problem: &Problem,
    dismiss: fn(&mut RetraceApp),
    cx: &mut Context<RetraceApp>,
) -> Notice {
    let remedy = problem.remedy.clone().map(|remedy| {
        key((id, 0usize), remedy.label())
            .on_click(cx.listener(move |this, _, _, cx| this.apply_remedy(remedy.clone(), cx)))
    });
    notice(id, NoticeKind::Error, &problem.text)
        .children(remedy)
        .child(dismiss_key("dismiss-problem", dismiss, cx))
}

/// What went wrong with the recording, the settings, and the last update.
pub fn problem_notices(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> Vec<Notice> {
    let mut notices = Vec::new();
    if let Some(problem) = &app.state.problem {
        let dismiss = |app: &mut RetraceApp| app.state.problem = None;
        notices.push(problem_notice("engine-problem", problem, dismiss, cx));
    }
    if let Some(problem) = &app.settings.problem {
        let dismiss = |app: &mut RetraceApp| app.settings.problem = None;
        notices.push(problem_notice("settings-problem", problem, dismiss, cx));
    }
    if let Some(LastUpdate::Failed(version)) = &app.last_update {
        let current = env!("CARGO_PKG_VERSION");
        let text = tr!(
            "Retrace {version} could not be installed. You still have {current}.",
            "Retrace {version} kurulamadı. Hâlâ {current} sürümünü kullanıyorsun.",
        );
        let dismiss = |app: &mut RetraceApp| {
            app.last_update = None;
            updates::forget_failed_update();
        };
        notices.push(
            notice("update-failed", NoticeKind::Error, text).child(dismiss_key(
                "dismiss-update-failed",
                dismiss,
                cx,
            )),
        );
    }
    notices
}

impl ParentElement for Notice {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.actions.extend(elements);
    }
}

impl RenderOnce for Notice {
    fn render(self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .id(self.id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_between()
            .gap(px(theme::space_md()))
            .w_full()
            .min_h(px(44.0))
            .pl(px(16.0))
            .pr(px(6.0))
            .py(px(4.0))
            .rounded(px(theme::radius()))
            .bg(theme::bg_panel())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_sm()
                    .text_color(self.kind.color())
                    .child(self.text),
            )
            .children(self.actions)
    }
}

/// The notices of one page, kept so that one that is gone can leave.
#[derive(Default)]
pub struct NoticeBoard(RefCell<Board>);

#[derive(Default)]
struct Board {
    shown: Vec<Shown>,
    leaving: Vec<Leaving>,
    seq: usize,
}

#[derive(Clone)]
struct Shown {
    id: &'static str,
    kind: NoticeKind,
    text: String,
}

struct Leaving {
    notice: Shown,
    /// How many notices were above it.
    place: usize,
    since: Instant,
    seq: usize,
}

impl NoticeBoard {
    /// Renders `notices` for a page whose parts are `gap` apart. A page that just opened shows
    /// them in place.
    pub fn render(&self, notices: Vec<Notice>, page_settled: bool, gap: f32) -> Vec<AnyElement> {
        let mut board = self.0.borrow_mut();
        board.update(&notices, page_settled);

        let mut bars = notices
            .into_iter()
            .map(|notice| {
                notice_arrival((notice.id, 0usize), page_settled, gap, notice).into_any_element()
            })
            .collect::<Vec<_>>();
        for leaving in &board.leaving {
            let Shown { id, kind, text } = leaving.notice.clone();
            let bar = notice_departure(leaving.seq, gap, notice(id, kind, text));
            bars.insert(leaving.place.min(bars.len()), bar.into_any_element());
        }
        bars
    }
}

impl Board {
    fn update(&mut self, notices: &[Notice], page_settled: bool) {
        let shown = notices
            .iter()
            .map(|notice| Shown {
                id: notice.id,
                kind: notice.kind,
                text: notice.text.clone(),
            })
            .collect::<Vec<_>>();
        let before = std::mem::replace(&mut self.shown, shown);
        if !page_settled {
            self.leaving.clear();
            return;
        }
        self.leaving
            .retain(|leaving| leaving.since.elapsed() < motion::LEAVING);
        for (place, notice) in before.into_iter().enumerate() {
            if self.shown.iter().all(|shown| shown.id != notice.id) {
                self.seq += 1;
                self.leaving.push(Leaving {
                    notice,
                    place,
                    since: Instant::now(),
                    seq: self.seq,
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dismissed_notice_leaves_once() {
        let mut board = Board::default();
        let saved = || notice("saved", NoticeKind::Info, "Saved");
        let error = || notice("error", NoticeKind::Error, "Failed");

        board.update(&[error(), saved()], true);
        assert!(board.leaving.is_empty());
        board.update(&[error()], true);
        assert_eq!(board.leaving.len(), 1);
        assert_eq!(board.leaving[0].place, 1);
        board.update(&[error()], true);
        assert_eq!(board.leaving.len(), 1);

        // Another page does not show what left this one.
        board.update(&[], false);
        assert!(board.leaving.is_empty());
    }
}
