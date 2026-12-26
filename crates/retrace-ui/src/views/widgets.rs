//! Shared building blocks for all views: keys, option groups, notices, and the logo.

use std::sync::{Arc, LazyLock};

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Disableable, Selectable};
use gpui_kit::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, Image, ImageFormat,
    InteractiveElement, IntoElement, ParentElement, SharedString, Stateful, Styled, Window, div,
    img, px,
};
use retrace_ui::theme;

static MARK: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Svg,
        include_bytes!("../../assets/mark.svg").to_vec(),
    ))
});

/// The Retrace mark, `size` logical pixels square.
pub fn mark(size: f32) -> impl IntoElement {
    img(MARK.clone()).w(px(size)).h(px(size)).flex_shrink_0()
}

/// The one main action of a view.
pub fn main_key(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    raised(Button::new(id).primary().label(label), theme::BONE_EDGE)
        .font_weight(FontWeight::SEMIBOLD)
}

/// A secondary action.
pub fn key(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    raised(
        Button::new(id).secondary().label(label),
        theme::current().key_edge,
    )
}

/// Confirms a destructive action. Never use it for the first step.
pub fn danger_key(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    raised(Button::new(id).danger().label(label), theme::DANGER_EDGE)
}

/// A quiet action without a key around it.
pub fn text_key(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id)
        .ghost()
        .label(label)
        .h(px(34.0))
        .px(px(10.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_secondary())
}

/// Disabling for raised keys.
pub trait KeyExt {
    /// Disables the key while `off` holds and flattens it, so it no longer looks pressable.
    fn off_when(self, off: bool) -> Self;
}

impl KeyExt for Button {
    fn off_when(self, off: bool) -> Self {
        if off {
            self.disabled(true).shadow(Vec::new())
        } else {
            self
        }
    }
}

fn raised(button: Button, edge: u32) -> Button {
    button
        .h(px(36.0))
        .px(px(15.0))
        .font_weight(FontWeight::MEDIUM)
        .shadow(theme::key_edge(edge))
        .active(move |s| s.shadow(theme::key_edge_pressed(edge)))
}

/// A recessed group holding mutually exclusive [`option`]s.
pub fn option_group(options: impl IntoIterator<Item = AnyElement>) -> Div {
    // The wrapping row keeps the well as narrow as its options.
    div().flex().min_w_0().child(
        div()
            .flex()
            .flex_wrap()
            .min_w_0()
            .gap(px(2.0))
            .p(px(3.0))
            .rounded(px(if theme::radius() > 0.0 {
                theme::radius() + 2.0
            } else {
                0.0
            }))
            .bg(theme::bg_well())
            .children(options),
    )
}

/// One choice inside an [`option_group`].
pub fn option(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let base = Button::new(id)
        .label(label)
        .h(px(30.0))
        .px(px(12.0))
        .toggled(selected)
        .on_click(on_click);
    if selected {
        base.primary().font_weight(FontWeight::SEMIBOLD)
    } else {
        base.ghost().text_color(theme::text_secondary())
    }
    .into_any_element()
}

/// A choice that is visible but cannot be picked yet.
pub fn unavailable_option(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
) -> Button {
    Button::new(id)
        .ghost()
        .label(label)
        .h(px(30.0))
        .px(px(12.0))
        .selected(selected)
        .disabled(true)
}

/// Page heading.
pub fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .font_family(theme::FONT_HEADING)
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(21.0))
        .line_height(px(27.0))
        .text_color(theme::text_primary())
        .child(text.into())
}

/// Heading of a group inside a page.
pub fn group_title(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(15.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_primary())
        .child(text.into())
}

/// Secondary text at the regular UI size.
pub fn note(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.0))
        .line_height(px(18.0))
        .text_color(theme::text_secondary())
        .child(text.into())
}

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

/// A full-width message bar. Append the action or dismiss control with `.child(..)`.
pub fn notice(id: impl Into<ElementId>, kind: NoticeKind, text: String) -> Stateful<Div> {
    div()
        .id(id)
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
                .text_color(kind.color())
                .child(text),
        )
}
