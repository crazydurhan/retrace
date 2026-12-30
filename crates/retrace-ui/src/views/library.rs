//! The user's clips as a list next to the player, or as a grid on the whole page.

use std::cell::Cell;
use std::collections::HashMap;
use std::time::Instant;

use chrono::{Local, NaiveDate};
use gpui_kit::component::Disableable;
use gpui_kit::component::input::Input;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::select::{SearchableVec, Select, SelectItem, SelectState};
use gpui_kit::component::{Icon, IconName, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::{
    AnimationExt, AnyElement, App, AppContext, ClickEvent, Context, Div, Entity, FontWeight,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, ParentElement, Pixels, Point,
    ScrollHandle, SharedString, SpringAnimation, StatefulInteractiveElement, Styled, Window, div,
    point, px,
};
use retrace_core::tr;
use retrace_gallery::ClipRecord;
use retrace_ui::layout;
use retrace_ui::library::{
    ClipSort, Library, LibraryView, Marks, Shelf, Slot, day_label, moment_label, recorded_at,
};
use retrace_ui::player::ClipGroup;
use retrace_ui::state::{clip_title, format_bytes, format_clip_subtitle};
use retrace_ui::theme;

use crate::app::RetraceApp;
use crate::views::clips::{render_notices, render_rename};
use crate::views::motion::{self, Glide, Regroup, arrival, hover_fill, thumbnail};
use crate::views::scroll::{WheelGlide, WheelLayer};
use crate::views::widgets::{
    Symbol, group_title, key, note, option, option_group, quiet_symbol_key, symbol_key, text_key,
};

const ROW_HEIGHT_PX: f32 = 76.0;
const ROW_GAP_PX: f32 = 4.0;
const LIST_HEADING_PX: f32 = 34.0;
const GRID_HEADING_PX: f32 = 48.0;
/// Space between a clip in the grid and the edge of the highlight around it.
const CARD_INSET_PX: f32 = layout::CARD_GAP / 2.0;
/// Two lines of text below a thumbnail in the grid, with the space around them.
const CARD_TEXT_PX: f32 = 66.0;
/// The bar for selected clips below the list and below the grid.
const LIST_BAR_PX: f32 = 96.0;
/// What a second row of keys adds to the bar in the list.
const LIST_BAR_ROW_PX: f32 = 42.0;
const GRID_BAR_PX: f32 = 60.0;

/// Choices of the filter.
pub type GroupChoices = SearchableVec<GroupChoice>;

/// Clips that the filter can show on their own, or all of them.
#[derive(Clone)]
pub struct GroupChoice {
    group: ClipGroup,
    clips: u64,
    /// Whether these are matches.
    matches: bool,
}

impl SelectItem for GroupChoice {
    type Value = ClipGroup;

    fn title(&self) -> SharedString {
        match &self.group {
            ClipGroup::App(app) => app.clone().into(),
            ClipGroup::All if self.matches => tr("All matches", "Tüm maçlar").into(),
            ClipGroup::All => tr("All clips", "Tüm klipler").into(),
            ClipGroup::Automatic => tr("Automatic", "Otomatik").into(),
        }
    }

    fn render(&self, _: &mut Window, _: &mut App) -> impl IntoElement {
        div()
            .flex()
            .w_full()
            .min_w_0()
            .gap(px(theme::space_md()))
            .child(div().flex_1().min_w_0().truncate().child(self.title()))
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(theme::text_secondary())
                    .child(self.clips.to_string()),
            )
    }

    fn value(&self) -> &Self::Value {
        &self.group
    }
}

/// Builds the filter's choices from every app and its number of clips, and the number of clips
/// that were saved without a key press.
pub fn group_choices(apps: &[(String, u64)], automatic: u64, matches: bool) -> GroupChoices {
    let all = GroupChoice {
        group: ClipGroup::All,
        clips: apps.iter().map(|(_, clips)| clips).sum(),
        matches,
    };
    let automatic = (automatic > 0).then_some(GroupChoice {
        group: ClipGroup::Automatic,
        clips: automatic,
        matches,
    });
    let each = apps.iter().map(|(name, clips)| GroupChoice {
        group: ClipGroup::App(name.clone()),
        clips: *clips,
        matches,
    });
    let choices = std::iter::once(all).chain(automatic).chain(each);
    SearchableVec::new(choices.collect::<Vec<_>>())
}

/// Whether some choice of the filter shows other clips than another one.
fn has_groups(apps: &[(String, u64)], automatic: u64) -> bool {
    let all: u64 = apps.iter().map(|(_, clips)| clips).sum();
    apps.len() > 1 || (automatic > 0 && automatic < all)
}

/// One order of the clips.
#[derive(Clone)]
pub struct SortChoice(ClipSort);

impl SelectItem for SortChoice {
    type Value = ClipSort;

    fn title(&self) -> SharedString {
        self.0.label().into()
    }

    fn value(&self) -> &Self::Value {
        &self.0
    }
}

pub type SortSelect = SelectState<Vec<SortChoice>>;

/// How the clips are laid out in one of the two views.
#[derive(Clone, Copy)]
struct Shape {
    columns: usize,
    step: Point<f32>,
    heading: f32,
}

/// The list or the grid, with its own scroll position.
struct Pane {
    wheel: WheelGlide,
    glide: Glide,
    shape: Cell<Shape>,
}

impl Pane {
    fn new() -> Self {
        Self {
            wheel: WheelGlide::new(ScrollHandle::new()),
            glide: Glide::default(),
            shape: Cell::new(Shape {
                columns: 1,
                step: point(0.0, ROW_HEIGHT_PX),
                heading: LIST_HEADING_PX,
            }),
        }
    }
}

/// The clips on the Clips page and how the user looks at them.
pub struct Browser {
    clips: Library,
    /// What the user chose here, which is saved.
    pub view: LibraryView,
    /// Whether the grid is on the page, or the list and the player.
    pub grid: bool,
    /// Whether clips open from the grid, so that there is a way back to it.
    pub back_to_grid: bool,
    pub marks: Marks,
    /// The clip in the grid that keys act on.
    pub cursor: Option<i64>,
    sort_select: Entity<SortSelect>,
    list: Pane,
    tiles: Pane,
    regroup: Option<Regroup>,
    /// Number and size of the selected clips, kept while the bar that shows them leaves.
    marked: Cell<(usize, u64)>,
}

impl Browser {
    pub fn new(view: LibraryView, sort_select: Entity<SortSelect>) -> Self {
        Self {
            clips: Library::default(),
            view,
            grid: false,
            back_to_grid: false,
            marks: Marks::default(),
            cursor: None,
            sort_select,
            list: Pane::new(),
            tiles: Pane::new(),
            regroup: None,
            marked: Cell::default(),
        }
    }

    /// Creates the control for the order of the clips.
    pub fn sort_select(
        sort: ClipSort,
        window: &mut Window,
        cx: &mut Context<RetraceApp>,
    ) -> Entity<SortSelect> {
        cx.new(|cx| {
            let choices = ClipSort::ALL.map(SortChoice).to_vec();
            let mut select = SelectState::new(choices, None, window, cx);
            select.set_selected_value(&sort, window, cx);
            select
        })
    }

    /// Names the orders in the current language.
    pub fn follow_language(&self, window: &mut Window, cx: &mut Context<RetraceApp>) {
        let sort = self.view.sort;
        self.sort_select.update(cx, |select, cx| {
            select.set_items(ClipSort::ALL.map(SortChoice).to_vec(), window, cx);
            select.set_selected_value(&sort, window, cx);
        });
    }

    pub fn clips(&self) -> &Library {
        &self.clips
    }

    /// Changes clips without changing their order.
    pub fn clips_mut(&mut self) -> &mut Library {
        &mut self.clips
    }

    /// Shows nothing until other clips are there.
    pub fn clear(&mut self) {
        self.clips = Library::default();
        self.regroup = None;
    }

    fn pane(&self) -> &Pane {
        if self.grid { &self.tiles } else { &self.list }
    }

    /// Places of the clips in the current view.
    pub fn shelf(&self) -> Shelf {
        let shape = self.pane().shape.get();
        Shelf::new(&self.clips, shape.columns, shape.step, shape.heading)
    }

    /// Shows other clips, or the same ones in another order. With `motion`, those that stay move
    /// to their new places.
    pub fn set_clips(&mut self, clips: Library, to_top: bool, motion: Option<usize>) {
        let before = motion.map(|seq| (self.places(), seq));
        self.clips = clips;
        self.marks.retain(&self.clips);
        if to_top {
            self.pane().wheel.to_top();
        }
        // Reading the same clips again does not stop what still moves.
        if let Some((places, seq)) = before {
            self.regroup = Some(Regroup::new(places, seq));
        }
    }

    /// Where everything near the visible part of the page is, seen from its top.
    fn places(&self) -> HashMap<Slot, Point<f32>> {
        let wheel = &self.pane().wheel;
        let (shelf, scrolled) = (self.shelf(), wheel.scrolled());
        let height = wheel.view_height().unwrap_or_default();
        let (top, bottom) = (scrolled - height, scrolled + 2.0 * height);
        let clips = shelf.visible(top, bottom).map(|index| {
            let place = shelf.place(index);
            (Slot::Clip(self.clips.clips()[index].id), place)
        });
        let days = shelf.headings(top, bottom).map(|(day, top)| {
            let date = self.clips.days()[day].date;
            (Slot::Day(date), point(0.0, top))
        });
        clips
            .chain(days)
            .map(|(slot, place)| (slot, point(place.x, place.y - scrolled)))
            .collect()
    }

    /// Moves the page for the next frame. Returns whether it goes on.
    pub fn advance_scroll(&self) -> bool {
        self.pane().wheel.advance(Instant::now())
    }

    /// Scrolls to a clip if it cannot be seen.
    pub fn reveal(&self, id: i64, smoothly: bool) {
        let Some(index) = self.clips.position(id) else {
            return;
        };
        let shelf = self.shelf();
        let top = shelf.place(index).y;
        // The heading of the day covers the top.
        let above = top - shelf.heading();
        let bar = if self.marks.is_empty() {
            0.0
        } else {
            self.bar_height()
        };
        let bottom = top + shelf.step().y + bar;
        self.pane().wheel.reveal(above, bottom, smoothly);
    }

    /// Lets the highlights appear in place on a page that opens.
    pub fn forget_highlight(&self) {
        self.list.glide.forget();
        self.tiles.glide.forget();
    }

    fn bar_height(&self) -> f32 {
        // It keeps its size while it slides away.
        let count = match self.marks.len() {
            0 => self.marked.get().0,
            count => count,
        };
        match (self.grid, count) {
            (true, _) => GRID_BAR_PX,
            (false, 0 | 1) => LIST_BAR_PX,
            (false, _) => LIST_BAR_PX + LIST_BAR_ROW_PX,
        }
    }
}

fn search_field(app: &RetraceApp) -> Input {
    let symbol = Symbol::Search
        .icon()
        .size(px(16.0))
        .text_color(theme::text_secondary());
    Input::new(&app.clips_search_input)
        .prefix(symbol)
        .cleanable(true)
}

/// The list next to the player.
pub fn render_list(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let padding = theme::space_md();
    let width = layout::clip_list_width(app.viewport.width.into());
    let shape = Shape {
        columns: 1,
        step: point(width - 2.0 * padding, ROW_HEIGHT_PX),
        heading: LIST_HEADING_PX,
    };
    div()
        .relative()
        .flex()
        .flex_col()
        .w(px(width))
        .flex_shrink_0()
        .h_full()
        .min_h_0()
        .overflow_hidden()
        .bg(theme::bg_panel())
        .child(
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(theme::space_sm()))
                .p(px(padding))
                .pb(px(theme::space_sm()))
                .children(kind_switch(app, cx).map(|switch| div().flex().child(switch)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .map(|title| {
                            if app.library.back_to_grid {
                                title.child(
                                    quiet_symbol_key(
                                        "clips-back-btn",
                                        Symbol::Back,
                                        tr("Back", "Geri"),
                                        "Esc",
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| this.back_to_grid(cx))),
                                )
                            } else {
                                title.pl(px(6.0))
                            }
                        })
                        .child(clip_count(app).truncate()),
                )
                .child(search_field(app))
                .child(
                    div()
                        .flex()
                        .gap(px(theme::space_sm()))
                        .children(
                            group_filter(app).map(|select| div().flex_1().min_w_0().child(select)),
                        )
                        .child(div().flex_1().min_w_0().child(sort_filter(app))),
                ),
        )
        .child(render_shelf(app, shape, padding, cx))
        .child(render_marks_bar(app, cx))
}

/// The grid on the whole page.
pub fn render_grid(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let padding = theme::space_xl();
    let (columns, card) = layout::clip_columns(app.viewport.width.into(), padding);
    let shape = Shape {
        columns,
        step: point(
            card + layout::CARD_GAP,
            (card * 9.0 / 16.0).round() + CARD_INSET_PX + CARD_TEXT_PX,
        ),
        heading: GRID_HEADING_PX,
    };
    let toolbar = div()
        .flex()
        .items_center()
        .gap(px(theme::space_md()))
        .children(kind_switch(app, cx).map(|switch| div().flex_shrink_0().child(switch)))
        .child(clip_count(app).flex_shrink_0().mr(px(theme::space_sm())))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .max_w(px(320.0))
                .child(search_field(app)),
        )
        .children(group_filter(app).map(|select| div().w(px(200.0)).min_w_0().child(select)))
        .child(div().w(px(130.0)).flex_shrink_0().child(sort_filter(app)));
    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .w_full()
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(theme::space_md()))
                .px(px(padding))
                .pt(px(theme::space_lg()))
                .pb(px(theme::space_sm()))
                .children(render_rename(app, cx))
                .children(render_notices(app, cx))
                .child(toolbar),
        )
        .child(render_shelf(app, shape, padding - CARD_INSET_PX, cx))
        .child(render_marks_bar(app, cx))
}

/// Changes between clips and matches.
fn kind_switch(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> Option<impl IntoElement + use<>> {
    let matches = app.clips_filter.matches;
    app.offers_matches().then(|| {
        option_group([
            option(
                "show-clips",
                tr("Clips", "Klipler"),
                !matches,
                cx.listener(|this, _, _, cx| this.show_matches(false, cx)),
            ),
            option(
                "show-matches",
                tr("Matches", "Maçlar"),
                matches,
                cx.listener(|this, _, _, cx| this.show_matches(true, cx)),
            ),
        ])
    })
}

fn clip_count(app: &RetraceApp) -> Div {
    let clips = app.library.clips.clips();
    let shown = clips.len();
    let all: u64 = app.clips_apps.iter().map(|(_, clips)| clips).sum();
    if app.clips_filter.matches {
        // They are what fills the disk.
        let size = format_bytes(clips.iter().map(|clip| clip.size_bytes).sum());
        return group_title(match shown {
            _ if app.clips_filter.is_active() => {
                tr!("{shown} of {all} matches", "{all} maçtan {shown}")
            }
            0 => tr("No matches", "Maç yok").to_string(),
            1 => tr!("1 match, {size}", "1 maç, {size}"),
            _ => tr!("{shown} matches, {size}", "{shown} maç, {size}"),
        });
    }
    group_title(if app.clips_filter.is_active() {
        tr!("{shown} of {all} clips", "{all} klipten {shown}")
    } else if shown == 1 {
        tr("1 clip", "1 klip").to_string()
    } else {
        tr!("{shown} clips", "{shown} klip")
    })
}

/// Shows only some of the clips. It is not there if it could change nothing.
fn group_filter(app: &RetraceApp) -> Option<impl IntoElement + use<>> {
    let useful = has_groups(&app.clips_apps, app.clips_automatic)
        || app.clips_filter.group != ClipGroup::All;
    useful.then(|| {
        Select::new(&app.clips_group_select)
            .accessibility_label(tr("Clips to show", "Gösterilen klipler"))
            .search_placeholder(tr("Search apps", "Uygulama ara"))
            .menu_width(px(320.0))
            .empty(|_, _| {
                note(tr("No app with this name.", "Bu adda uygulama yok.")).p(px(theme::space_md()))
            })
    })
}

fn sort_filter(app: &RetraceApp) -> impl IntoElement + use<> {
    Select::new(&app.library.sort_select)
        .accessibility_label(tr("Order", "Sıralama"))
        .menu_width(px(150.0))
}

/// The clips in rows below their days. Only what is on screen is built, so the page stays fast
/// with thousands of clips. `left` is the space next to the clips.
fn render_shelf(
    app: &RetraceApp,
    shape: Shape,
    left: f32,
    cx: &mut Context<RetraceApp>,
) -> AnyElement {
    let browser = &app.library;
    let pane = browser.pane();
    if browser.clips.clips().is_empty() {
        let matches = app.clips_filter.matches;
        let text = if app.clips_loading {
            if matches {
                tr("Loading matches", "Maçlar yükleniyor")
            } else {
                tr("Loading clips", "Klipler yükleniyor")
            }
        } else if matches && app.clips_filter.is_active() {
            tr("No matches fit your search.", "Aramana uyan maç yok.")
        } else if matches && app.state.config.match_recording.enabled {
            tr(
                "No matches yet. Each one appears here when its game closes.",
                "Henüz maç yok. Her maç, oyunu kapatınca burada görünür.",
            )
        } else if matches {
            tr(
                "No matches yet. Turn on match recording in the settings, under Clips.",
                "Henüz maç yok. Maç kaydını Ayarlar'da Klipler bölümünden açabilirsin.",
            )
        } else if app.clips_filter.is_active() {
            tr("No clips match your search.", "Aramana uyan klip yok.")
        } else {
            tr(
                "No clips yet. Saved clips appear here.",
                "Henüz klip yok. Kaydettiğin klipler burada görünür.",
            )
        };
        let left = if browser.grid {
            left + CARD_INSET_PX
        } else {
            left + 6.0
        };
        return note(text)
            .px(px(left))
            .pt(px(theme::space_sm()))
            .into_any_element();
    }
    pane.shape.set(shape);
    let shelf = browser.shelf();
    let scrolled = pane.wheel.scrolled();
    let height = pane
        .wheel
        .view_height()
        .unwrap_or(app.viewport.height.into());
    let today = Local::now().date_naive();
    // Pictures take a moment to load, so they start before they are in view.
    let (top, bottom) = (scrolled - 0.15 * height, scrolled + 1.15 * height);
    let regroup = browser.regroup.as_ref();

    let pinned = shelf.pinned(scrolled);
    let headings: Vec<_> = shelf
        .headings(top, bottom)
        .filter(|&(day, _)| pinned.is_none_or(|(pinned, _)| pinned != day))
        .map(|(day, top)| {
            let heading = render_heading(app, day, today, false, cx).w_full();
            let slot = Slot::Day(browser.clips.days()[day].date);
            motion::regrouped(regroup, slot, point(0.0, top), scrolled, heading)
        })
        .collect();
    let visible = shelf.visible(top, bottom);
    let first = shelf.visible(scrolled, scrolled + height).start;
    let clips: Vec<_> = visible
        .map(|index| {
            let clip = &browser.clips.clips()[index];
            let order = index.saturating_sub(first);
            let card = if browser.grid {
                render_card(app, clip, shape, today, cx)
            } else {
                render_row(app, clip, today, cx)
            };
            let slot = div().w(px(shape.step.x)).h(px(shape.step.y)).child(arrival(
                ("library-clip", clip.id as usize),
                (!app.page_settled()).then(|| motion::staggered(order)),
                div().size_full().child(card),
            ));
            let place = shelf.place(index);
            motion::regrouped(regroup, Slot::Clip(clip.id), place, scrolled, slot)
        })
        .collect();

    let bar = if browser.marks.is_empty() {
        0.0
    } else {
        browser.bar_height()
    };
    let handle = pane.wheel.handle();
    let highlighted = if browser.grid {
        browser.cursor
    } else {
        app.selected_clip.as_ref().map(|clip| clip.id)
    };
    let highlight_color = if browser.grid {
        theme::bg_panel()
    } else {
        theme::bg_window()
    };
    div()
        .relative()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .child(WheelLayer(pane.wheel.clone()))
        .children(highlighted.map(|id| {
            pane.glide
                .highlight(id as usize, highlight_color, theme::radius())
        }))
        .child(
            div()
                .id(("library-shelf", usize::from(browser.grid)))
                .absolute()
                .inset_0()
                .overflow_y_scroll()
                .track_scroll(handle)
                .child(
                    div()
                        .relative()
                        .ml(px(left))
                        .w(px(shape.columns as f32 * shape.step.x))
                        .h(px(shelf.height() + theme::space_md() + bar))
                        .children(headings)
                        .children(clips),
                ),
        )
        .children(pinned.map(|(day, pushed)| {
            render_heading(app, day, today, true, cx)
                .absolute()
                .top(px(pushed))
                .left(px(left))
                .w(px(shape.columns as f32 * shape.step.x))
        }))
        .child(Scrollbar::vertical(handle))
        .into_any_element()
}

/// The heading of a day. The `pinned` one stays at the top while its clips scroll below it.
fn render_heading(
    app: &RetraceApp,
    day: usize,
    today: NaiveDate,
    pinned: bool,
    cx: &mut Context<RetraceApp>,
) -> Div {
    let browser = &app.library;
    let label = day_label(browser.clips.days()[day].date, today);
    let clips = &browser.clips.clips()[browser.clips.day_clips(day)];
    let all_marked = clips.iter().all(|clip| browser.marks.contains(clip.id));
    let group = SharedString::from(format!("day-{day}"));
    let (label, inset, height, surface) = if browser.grid {
        let label = group_title(label);
        (label, CARD_INSET_PX, GRID_HEADING_PX, theme::bg_window())
    } else {
        let label = note(label).font_weight(FontWeight::MEDIUM);
        (label, 6.0, LIST_HEADING_PX, theme::bg_panel())
    };
    let select = text_key(
        (if pinned { "pinned-day" } else { "day" }, day),
        if all_marked {
            tr("Deselect", "Seçimi kaldır")
        } else {
            tr("Select", "Seç")
        },
    )
    .h(px(28.0))
    .on_click(cx.listener(move |this, _, _, cx| this.toggle_day_marks(day, cx)));
    div()
        .group(group.clone())
        .flex()
        .items_center()
        .justify_between()
        .h(px(height))
        .pl(px(inset))
        .bg(surface)
        .child(label.truncate())
        .child(
            div()
                .when(!all_marked, |select| {
                    select.invisible().group_hover(group, |s| s.visible())
                })
                .child(select),
        )
}

/// When a clip was recorded. Its day is above it if the clips are in days.
fn recorded_label(app: &RetraceApp, clip: &ClipRecord, today: NaiveDate) -> String {
    let at = recorded_at(clip);
    if app.library.clips.days().is_empty() {
        moment_label(at, today)
    } else {
        at.format("%H:%M").to_string()
    }
}

fn render_row(
    app: &RetraceApp,
    clip: &ClipRecord,
    today: NaiveDate,
    cx: &mut Context<RetraceApp>,
) -> AnyElement {
    let id = clip.id;
    let selected = app.selected_clip.as_ref().is_some_and(|c| c.id == id);
    let group = SharedString::from(format!("clip-{id}"));
    let row = clip_source(div().id(("library-row", id as usize)), clip, cx)
        .group(group.clone())
        .relative()
        .flex()
        .items_center()
        .gap(px(12.0))
        .size_full()
        .px(px(theme::space_sm()))
        .cursor_pointer()
        .children(selected.then(|| app.library.list.glide.target()))
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            this.click_clip(id, event.modifiers(), cx);
        }))
        .child(
            div()
                .relative()
                .flex_shrink_0()
                .child(thumbnail(
                    &app.thumbnails,
                    clip,
                    div().w(px(80.0)).h(px(45.0)),
                ))
                .child(mark_box(app, id, group, cx)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(clip_title(clip).to_string()),
                )
                .child(note(recorded_label(app, clip, today)).truncate())
                .child(note(format_clip_subtitle(clip)).truncate()),
        );
    let lit = if selected {
        gpui_kit::rgba(0)
    } else {
        theme::key()
    };
    let row = hover_fill(("library-row-fill", id as usize), lit, theme::radius(), row);
    div()
        .size_full()
        .pb(px(ROW_GAP_PX))
        .child(row)
        .into_any_element()
}

fn render_card(
    app: &RetraceApp,
    clip: &ClipRecord,
    shape: Shape,
    today: NaiveDate,
    cx: &mut Context<RetraceApp>,
) -> AnyElement {
    let id = clip.id;
    let current = app.library.cursor == Some(id);
    let group = SharedString::from(format!("clip-{id}"));
    let picture_height = shape.step.y - CARD_INSET_PX - CARD_TEXT_PX;
    let card = clip_source(div().id(("library-card", id as usize)), clip, cx)
        .group(group.clone())
        .relative()
        .flex()
        .flex_col()
        .size_full()
        .p(px(CARD_INSET_PX))
        .cursor_pointer()
        .children(current.then(|| app.library.tiles.glide.target()))
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            this.click_clip(id, event.modifiers(), cx);
        }))
        .child(
            div()
                .relative()
                .child(thumbnail(
                    &app.thumbnails,
                    clip,
                    div().w_full().h(px(picture_height)),
                ))
                .child(mark_box(app, id, group, cx)),
        )
        .child(
            div()
                .flex()
                .items_baseline()
                .gap(px(theme::space_sm()))
                .mt(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate()
                        .child(clip_title(clip).to_string()),
                )
                .child(note(recorded_label(app, clip, today)).flex_shrink_0()),
        )
        .child(note(format_clip_subtitle(clip)).truncate());
    let lit = if current {
        gpui_kit::rgba(0)
    } else {
        theme::bg_panel()
    };
    hover_fill(
        ("library-card-fill", id as usize),
        lit,
        theme::radius(),
        card,
    )
    .into_any_element()
}

/// Lets the user drag the clip to another program.
pub fn clip_source<E: InteractiveElement>(
    element: E,
    clip: &ClipRecord,
    cx: &mut Context<RetraceApp>,
) -> E {
    let (id, path) = (clip.id, clip.file_path.clone());
    element.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, event: &MouseDownEvent, _, _| {
            this.drag_out = Some(DragOut {
                from: event.position,
                id,
                path: path.clone(),
            });
        }),
    )
}

/// A clip under the pressed pointer, which may be dragged out of the window.
pub struct DragOut {
    pub from: Point<Pixels>,
    pub id: i64,
    pub path: std::path::PathBuf,
}

/// The box on a thumbnail that selects the clip. It shows under the pointer, and on every clip
/// once one is selected.
fn mark_box(
    app: &RetraceApp,
    id: i64,
    group: SharedString,
    cx: &mut Context<RetraceApp>,
) -> impl IntoElement + use<> {
    let marks = &app.library.marks;
    let marked = marks.contains(id);
    let face = div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(20.0))
        .rounded(px(theme::radius()))
        .border_1()
        .border_color(theme::hex(theme::BONE));
    let face = if marked {
        face.bg(theme::hex(theme::BONE)).child(
            Icon::new(IconName::Check)
                .small()
                .text_color(theme::hex(theme::INK)),
        )
    } else {
        face.bg(theme::bg_panel()).opacity(0.85)
    };
    div()
        .id(("clip-mark", id as usize))
        .absolute()
        .top_0()
        .left_0()
        // Larger than it looks, so that it is easy to hit.
        .p(px(5.0))
        .when(marks.is_empty(), |mark| {
            mark.invisible().group_hover(group, |s| s.visible())
        })
        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            cx.stop_propagation();
            this.mark_clip(id, event.modifiers().shift, cx);
        }))
        .child(face)
}

/// What to do with the selected clips. It comes up from the bottom when there are any.
fn render_marks_bar(app: &RetraceApp, cx: &mut Context<RetraceApp>) -> impl IntoElement {
    let browser = &app.library;
    let shown = !browser.marks.is_empty();
    let marked: Vec<&ClipRecord> = app.marked_clips().collect();
    if shown {
        let size = marked.iter().map(|clip| clip.size_bytes).sum();
        browser.marked.set((marked.len(), size));
    }
    let (count, size) = browser.marked.get();
    let keep = app.keep_change(marked);
    let height = browser.bar_height();

    let summary = div()
        .flex()
        .items_center()
        .gap(px(theme::space_sm()))
        .child(group_title(tr!("{count} selected", "{count} seçili")))
        .child(note(format_bytes(size)));
    let clear = quiet_symbol_key(
        "clear-marks-btn",
        Symbol::Close,
        tr("Clear", "Bırak"),
        "Esc",
    )
    .on_click(cx.listener(|this, _, _, cx| this.clear_marks(cx)));
    let all = text_key("mark-all-btn", tr("Select all", "Hepsini seç"))
        .tooltip("Ctrl+A")
        .on_click(cx.listener(|this, _, _, cx| this.mark_all(cx)));
    let copy = key(
        "copy-marked-btn",
        if browser.grid {
            tr("Copy files", "Dosyaları kopyala")
        } else {
            tr("Copy", "Kopyala")
        },
    )
    .tooltip("Ctrl+C")
    .on_click(cx.listener(|this, _, _, cx| this.copy_clips(this.chosen_clips(), cx)));
    // One file of several matches would be too large for anything.
    let join = (count > 1 && !app.clips_filter.matches).then(|| {
        key("join-marked-btn", tr("Join", "Birleştir"))
            .tooltip(tr(
                "Makes one clip of them, oldest first",
                "En eskisinden başlayıp hepsini tek klip yapar",
            ))
            .disabled(app.trim_job.is_some())
            .on_click(cx.listener(|this, _, _, cx| this.join_marked_clips(cx)))
    });
    let keep = keep.map(|(_, keep)| {
        let label = match (keep, browser.grid) {
            (false, _) => tr("Stop keeping", "Saklama"),
            (true, true) => tr("Always keep", "Hep sakla"),
            (true, false) => tr("Keep", "Sakla"),
        };
        key("keep-marked-btn", label)
            .on_click(cx.listener(|this, _, _, cx| this.toggle_keep(this.chosen_clips(), cx)))
    });
    let delete = symbol_key(
        "delete-marked-btn",
        Symbol::Delete,
        tr("Delete", "Sil"),
        "Del",
    )
    .on_click(cx.listener(|this, _, _, cx| this.delete_clips(this.chosen_clips(), cx)));

    let bar = div()
        .id("marks-bar")
        .occlude()
        .absolute()
        .left_0()
        .right_0()
        .h(px(height))
        .flex()
        .border_t_1()
        .border_color(theme::line())
        .bg(theme::bg_panel());
    let actions = div().flex().gap(px(theme::space_sm()));
    let bar = if browser.grid {
        bar.items_center()
            .gap(px(theme::space_md()))
            .px(px(theme::space_xl()))
            .child(summary)
            .child(all)
            .child(clear)
            .child(
                actions
                    .ml_auto()
                    .child(copy)
                    .children(join)
                    .children(keep)
                    .child(delete),
            )
    } else {
        bar.flex_col()
            .justify_center()
            .gap(px(6.0))
            .px(px(theme::space_md()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pl(px(6.0))
                    .child(summary)
                    .child(clear.size(px(30.0))),
            )
            .map(|bar| match join {
                None => bar.child(actions.child(copy).children(keep).child(delete)),
                // Four keys are too wide for one row.
                Some(join) => {
                    let row = || div().flex().gap(px(theme::space_sm()));
                    bar.child(row().child(copy.flex_1()).child(delete)).child(
                        row()
                            .child(join.flex_1())
                            .children(keep.map(|keep| keep.flex_1())),
                    )
                }
            })
    };
    bar.with_spring(
        ("marks-bar-slide", usize::from(browser.grid)),
        SpringAnimation::new(motion::SLIDE).to(if shown { 1.0 } else { 0.0 }),
        move |bar, shown: f32| bar.bottom(px((height + 2.0) * (shown - 1.0))),
    )
}

#[cfg(test)]
mod tests {
    use gpui_kit::component::IndexPath;
    use gpui_kit::component::searchable_list::SearchableListDelegate;

    use super::*;

    #[test]
    fn all_clips_come_first_and_then_the_automatic_ones() {
        let apps = [("Apex".to_string(), 3), ("Valorant".to_string(), 4)];
        let rows = |automatic| {
            let choices = group_choices(&apps, automatic, false);
            (0..choices.items_count(0))
                .filter_map(|row| choices.item(IndexPath::default().row(row)))
                .map(|choice| (choice.title().to_string(), choice.clips))
                .collect::<Vec<_>>()
        };
        let row = |name: &str, clips| (name.to_string(), clips);
        assert_eq!(
            rows(0),
            [row("All clips", 7), row("Apex", 3), row("Valorant", 4)]
        );
        assert_eq!(
            rows(2),
            [
                row("All clips", 7),
                row("Automatic", 2),
                row("Apex", 3),
                row("Valorant", 4)
            ]
        );
    }

    #[test]
    fn a_filter_that_changes_nothing_is_not_offered() {
        let apps = |names: &[&str]| -> Vec<(String, u64)> {
            names.iter().map(|name| (name.to_string(), 2)).collect()
        };
        assert!(!has_groups(&apps(&["cs2"]), 0));
        assert!(!has_groups(&apps(&["cs2"]), 2));
        assert!(has_groups(&apps(&["cs2"]), 1));
        assert!(has_groups(&apps(&["Apex", "cs2"]), 0));
    }
}
