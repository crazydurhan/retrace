//! Shared building blocks for all views: keys, option groups, and the logo.

use std::sync::{Arc, LazyLock};

use gpui_kit::component::button::{Button, ButtonCustomVariant, ButtonVariants};
use gpui_kit::component::{Disableable, Icon, Selectable};
use gpui_kit::{
    App, ClickEvent, Div, ElementId, FontWeight, Image, ImageFormat, IntoElement, ParentElement,
    RenderOnce, SharedString, Styled, Window, div, img, px,
};
use retrace_ui::theme;

use crate::views::motion::Glide;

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

/// The symbols of Retrace. They take the color of the text around them.
#[derive(Debug, Clone, Copy)]
pub enum Symbol {
    Play,
    Pause,
    Sound,
    Muted,
    Previous,
    Next,
    Enlarge,
    Shrink,
    Back,
    Close,
    Delete,
    Folder,
    Refresh,
    Rename,
    Search,
}

impl Symbol {
    pub fn icon(self) -> Icon {
        let svg: &[u8] = match self {
            Self::Play => include_bytes!("../../assets/icons/play.svg"),
            Self::Pause => include_bytes!("../../assets/icons/pause.svg"),
            Self::Sound => include_bytes!("../../assets/icons/sound.svg"),
            Self::Muted => include_bytes!("../../assets/icons/muted.svg"),
            Self::Previous => include_bytes!("../../assets/icons/previous.svg"),
            Self::Next => include_bytes!("../../assets/icons/next.svg"),
            Self::Enlarge => include_bytes!("../../assets/icons/enlarge.svg"),
            Self::Shrink => include_bytes!("../../assets/icons/shrink.svg"),
            Self::Back => include_bytes!("../../assets/icons/back.svg"),
            Self::Close => include_bytes!("../../assets/icons/close.svg"),
            Self::Delete => include_bytes!("../../assets/icons/delete.svg"),
            Self::Folder => include_bytes!("../../assets/icons/folder.svg"),
            Self::Refresh => include_bytes!("../../assets/icons/refresh.svg"),
            Self::Rename => include_bytes!("../../assets/icons/rename.svg"),
            Self::Search => include_bytes!("../../assets/icons/search.svg"),
        };
        Icon::default().data(svg).size(px(20.0))
    }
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

/// A [`key`] with only a symbol. `name` says what it does, and `keys` do the same if not empty.
pub fn symbol_key(id: impl Into<ElementId>, symbol: Symbol, name: &str, keys: &str) -> Button {
    let button = Button::new(id).secondary();
    named(
        raised(button, theme::current().key_edge).w(px(44.0)),
        symbol,
        name,
        keys,
    )
}

/// A [`text_key`] with only a symbol, like [`symbol_key`].
pub fn quiet_symbol_key(
    id: impl Into<ElementId>,
    symbol: Symbol,
    name: &str,
    keys: &str,
) -> Button {
    let button = Button::new(id)
        .ghost()
        .size(px(34.0))
        .text_color(theme::text_secondary());
    named(button, symbol, name, keys)
}

fn named(button: Button, symbol: Symbol, name: &str, keys: &str) -> Button {
    let tooltip = if keys.is_empty() {
        name.to_string()
    } else {
        format!("{name} ({keys})")
    };
    button
        .child(symbol.icon())
        .flex_shrink_0()
        .px(px(0.0))
        .accessibility_label(name.to_string())
        .tooltip(tooltip)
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
        // The face sinks as far as its lower edge gets shorter.
        .active(move |s| s.top(px(1.0)).shadow(theme::key_edge_pressed(edge)))
}

type OnChoose = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// One choice inside an [`option_group`].
pub struct Choice {
    id: ElementId,
    label: SharedString,
    selected: bool,
    on_click: Option<OnChoose>,
    tooltip: Option<&'static str>,
}

impl Choice {
    /// Explains the choice when the pointer rests on it.
    pub fn tooltip(mut self, text: &'static str) -> Self {
        self.tooltip = Some(text);
        self
    }
}

/// One choice inside an [`option_group`].
pub fn option(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Choice {
    Choice {
        on_click: Some(Box::new(on_click)),
        ..unavailable_option(id, label, selected)
    }
}

/// A choice that is visible but cannot be picked yet.
pub fn unavailable_option(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
) -> Choice {
    Choice {
        id: id.into(),
        label: label.into(),
        selected,
        on_click: None,
        tooltip: None,
    }
}

/// A recessed group holding mutually exclusive [`option`]s.
#[derive(IntoElement)]
pub struct OptionGroup {
    choices: Vec<Choice>,
}

/// A recessed group holding mutually exclusive [`option`]s.
pub fn option_group(choices: impl IntoIterator<Item = Choice>) -> OptionGroup {
    OptionGroup {
        choices: choices.into_iter().collect(),
    }
}

impl RenderOnce for OptionGroup {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(first) = self.choices.first() else {
            return div();
        };
        let group: ElementId = (first.id.clone(), "group").into();
        let glide = window
            .use_keyed_state(group, cx, |_, _| Glide::default())
            .read(cx)
            .clone();
        let selected = self.choices.iter().position(|choice| choice.selected);
        if selected.is_none() {
            glide.forget();
        }
        // The highlight moves behind the options, so the selected one has no fill of its own.
        let on_highlight = ButtonCustomVariant::new(cx)
            .color(gpui_kit::transparent_black())
            .hover(gpui_kit::transparent_black())
            .active(gpui_kit::transparent_black())
            .foreground(theme::hex(theme::INK).into())
            .hover_foreground(theme::hex(theme::INK).into());

        let options = self.choices.into_iter().map(|choice| {
            let button = Button::new(choice.id)
                .label(choice.label)
                .h(px(30.0))
                .px(px(12.0));
            let button = match choice.tooltip {
                Some(text) => button.tooltip(text),
                None => button,
            };
            let button = match choice.on_click {
                Some(on_click) => button.toggled(choice.selected).on_click(on_click),
                None => button.selected(choice.selected).disabled(true),
            };
            if choice.selected {
                div().relative().child(glide.target()).child(
                    button
                        .custom(on_highlight)
                        .font_weight(FontWeight::SEMIBOLD),
                )
            } else {
                div().child(button.ghost().text_color(theme::text_secondary()))
            }
        });

        // The wrapping row keeps the well as narrow as its options.
        div().flex().min_w_0().child(
            div()
                .relative()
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
                .children(selected.map(|selected| {
                    glide.highlight(selected, theme::hex(theme::BONE), theme::radius())
                }))
                .children(options.collect::<Vec<_>>()),
        )
    }
}

/// Page heading.
pub fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(24.0))
        .line_height(px(29.0))
        .text_color(theme::text_primary())
        .child(text.into())
}

/// Heading of a group inside a page.
pub fn group_title(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(16.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_primary())
        .child(text.into())
}

/// Secondary text at the regular UI size.
pub fn note(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(14.0))
        .line_height(px(19.0))
        .text_color(theme::text_secondary())
        .child(text.into())
}
