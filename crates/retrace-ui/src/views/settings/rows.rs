//! The rows that settings are made of.

use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    App, ClickEvent, Context, Entity, FontWeight, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use retrace_config::RetraceConfig;
use retrace_core::tr;
use retrace_ui::theme;

use crate::app::RetraceApp;
use crate::views::widgets::{group_title, note, option, option_group};

pub(super) const LABEL_WIDTH_PX: f32 = 232.0;

/// Changes a setting on a click.
pub(super) fn change<F: Fn(&mut RetraceConfig) + 'static>(
    cx: &mut Context<RetraceApp>,
    edit: F,
) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<F> {
    let app = cx.weak_entity();
    move |_, _, cx| {
        let _ = app.update(cx, |app, cx| app.edit_settings(&edit, cx));
    }
}

/// A titled group of settings rows.
pub(super) fn section(title: &'static str) -> gpui_kit::Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .pt(px(theme::space_lg()))
        .child(group_title(title).pb(px(theme::space_md())))
}

/// Label, description, and error on the left, control on the right.
pub fn field_row(
    label: &'static str,
    hint: Option<&'static str>,
    error: Option<String>,
    control: impl IntoElement,
) -> gpui_kit::Div {
    div()
        .flex()
        .items_start()
        .gap(px(theme::space_xl()))
        .w_full()
        .py(px(theme::space_md()))
        .border_t_1()
        .border_color(theme::line())
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .w(px(LABEL_WIDTH_PX))
                .flex_shrink_0()
                .pt(px(7.0))
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label))
                .children(hint.map(note))
                .children(error.map(|e| note(e).text_color(theme::hex(theme::ERROR_TEXT)))),
        )
        .child(div().flex_1().min_w_0().child(control))
}

/// Chooses how much space clips may take in GB, or no limit.
pub(super) fn space_limit(
    id: &'static str,
    current: Option<u32>,
    cx: &mut Context<RetraceApp>,
    set: fn(&mut RetraceConfig, Option<u32>),
) -> impl IntoElement + use<> {
    let choices = [None, Some(10), Some(25), Some(50), Some(100), Some(250)];
    // A value written into the config file by hand.
    let other = (!choices.contains(&current)).then_some(current);
    let options = choices.into_iter().chain(other).map(|limit| {
        option(
            (id, limit.unwrap_or(0) as usize),
            limit.map_or(tr("No limit", "Sınırsız").to_string(), |gb| {
                format!("{gb} GB")
            }),
            current == limit,
            change(cx, move |config| set(config, limit)),
        )
    });
    option_group(options.collect::<Vec<_>>())
}

pub(super) fn input_field_box(
    label: &'static str,
    input: &Entity<InputState>,
    error: Option<String>,
    max_width_px: f32,
) -> impl IntoElement {
    field_row(
        label,
        None,
        error,
        div()
            .w_full()
            .max_w(px(max_width_px))
            .child(Input::new(input)),
    )
}

/// Turns a setting on or off.
pub(super) fn switch(
    cx: &mut Context<RetraceApp>,
    setting: fn(&mut RetraceConfig) -> &mut bool,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static + use<> {
    let app = cx.weak_entity();
    move |&checked, _, cx| {
        let _ = app.update(cx, |app, cx| {
            app.edit_settings(|config| *setting(config) = checked, cx);
        });
    }
}

pub(super) fn setting_switch_row(
    id: &'static str,
    title: &'static str,
    desc: &'static str,
    checked: bool,
    cx: &mut Context<RetraceApp>,
    setting: fn(&mut RetraceConfig) -> &mut bool,
) -> impl IntoElement + use<> {
    let control = Switch::new(id)
        .checked(checked)
        .on_click(switch(cx, setting));
    switch_row(title, desc, control)
}

pub(super) fn switch_row(title: &'static str, desc: &'static str, switch: Switch) -> gpui_kit::Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::space_xl()))
        .py(px(theme::space_md()))
        .border_t_1()
        .border_color(theme::line())
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .flex_1()
                .min_w_0()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                .child(note(desc)),
        )
        .child(switch)
}

pub(super) trait OptionalTooltipExt: StatefulInteractiveElement + Sized {
    fn when_tooltip_if(self, condition: bool, text: &'static str) -> Self {
        if condition {
            self.tooltip(move |win, cx| Tooltip::new(text).build(win, cx))
        } else {
            self
        }
    }
}

impl<T: StatefulInteractiveElement> OptionalTooltipExt for T {}
