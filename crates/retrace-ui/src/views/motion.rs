//! Motion that shows what an action changed. See `docs/DESIGN.md`.
//!
//! While the window is in the background, such as behind a game, [`follow_window`] turns all of
//! it off.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::{
    Animation, AnimationElement, AnimationExt, AnyElement, App, Bounds, Corners, Div, ElementId,
    FontWeight, ImgResourceLoader, InteractiveElement, IntoElement, ObjectFit, ParentElement,
    PathBuilder, Pixels, Point, RenderImage, RenderOnce, Resource, Rgba, SpringAnimation,
    SpringConfig, Stateful, StatefulInteractiveElement, Styled, Window, canvas, div, fill, point,
    px, size,
};
use retrace_core::{kills, tr};
use retrace_gallery::ClipRecord;
use retrace_ui::library::Slot;
use retrace_ui::theme;

/// A page or section replacing another.
const PAGE: Duration = Duration::from_millis(340);
const PAGE_TRAVEL_PX: f32 = 40.0;
/// A selection moving to another option.
const GLIDE: Duration = Duration::from_millis(340);
/// Something new taking its place on a page.
const ARRIVAL: Duration = Duration::from_millis(380);
const ARRIVAL_TRAVEL_PX: f32 = 16.0;
/// Between one element and the next when several arrive together.
const STAGGER: Duration = Duration::from_millis(34);
/// Elements after this one arrive together with it, so nobody waits for a long list.
const MAX_STAGGERED: usize = 12;
/// A notice that goes away.
pub const LEAVING: Duration = Duration::from_millis(240);
/// Clips moving over for one that was added or deleted.
const SHIFT: Duration = Duration::from_millis(340);
/// A thumbnail growing into the player.
const FLIGHT: Duration = Duration::from_millis(380);
/// The sign that a click started or paused the video.
const MARK: Duration = Duration::from_millis(520);
/// The first frame of a clip replacing its thumbnail.
pub const CLIP_OPENING: Duration = Duration::from_millis(220);
/// What is on a page this soon after it opened arrives with it.
pub const PAGE_SETTLED: Duration = Duration::from_millis(300);
/// Height that a notice grows to before it takes the height it needs.
const NOTICE_GROWTH_PX: f32 = 60.0;
/// Height of a notice with one line.
const NOTICE_HEIGHT_PX: f32 = 46.0;

/// Spring without overshoot for controls that slide in and out.
pub const SLIDE: SpringConfig = SpringConfig::new(300.0, 33.0, 1.0);
/// Slower spring without overshoot for the memory strip, which gets a new value each second.
pub const FILL: SpringConfig = SpringConfig::new(90.0, 19.0, 1.0);
/// Quick spring for what the pointer rests on.
const HOVER: SpringConfig = SpringConfig::new(420.0, 40.0, 1.0);

/// Starts fast and comes to rest slowly.
pub fn settle(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(4)
}

/// Allows motion only in the active window, and only if the system has it turned on.
pub fn follow_window(window: &Window, cx: &mut App) {
    cx.set_reduce_motion(!window.is_window_active() || system_reduces_motion());
}

/// Whether "Animation effects" is off in the Windows accessibility settings.
#[cfg(windows)]
fn system_reduces_motion() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    let mut enabled = windows::core::BOOL(1);
    // SAFETY: this action writes one BOOL to the pointer, which outlives the call.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut enabled).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && !enabled.as_bool()
}

#[cfg(not(windows))]
fn system_reduces_motion() -> bool {
    false
}

/// Moves in the content of a page. A different `key` is a different page. `from` is the side it
/// comes from: -1 for the left or top, 1 for the right or bottom, and 0 to stay in place.
pub fn page(key: impl Into<ElementId>, from: Point<f32>, content: Div) -> AnimationElement<Div> {
    content.with_animation(key, Animation::new(PAGE), move |content, t| {
        let left = 1.0 - settle(t);
        content
            .relative()
            .left(px(from.x * PAGE_TRAVEL_PX * left))
            .top(px(from.y * PAGE_TRAVEL_PX * left))
            // Never quite gone, or every change of page would blink.
            .opacity(1.0 - 0.8 * left)
    })
}

/// Fades in a clip's first frame over `poster`, which goes away at the end.
pub fn clip_opening(
    clip_id: i64,
    poster: impl Fn() -> Option<Div> + 'static,
    video: Div,
) -> AnimationElement<Div> {
    let video = Cell::new(Some(video));
    div().relative().size_full().with_animation(
        ("clip-opening", clip_id as usize),
        Animation::new(CLIP_OPENING),
        move |layers, t| {
            layers
                .children(if t < 1.0 { poster() } else { None })
                .children(video.take().map(|video| video.opacity(settle(t))))
        },
    )
}

/// The last frame of the clip that was open before.
pub fn clip_leaving(seq: usize, video: Div) -> AnimationElement<Div> {
    video.with_animation(
        ("clip-leaving", seq),
        Animation::new(CLIP_OPENING),
        |video, t| video.opacity(1.0 - settle(t)),
    )
}

/// Grows the video to the whole screen.
pub fn fullscreen_opening(video: Div) -> AnimationElement<Div> {
    video.with_animation("fullscreen-opening", Animation::new(PAGE), |video, t| {
        video.p(px(90.0 * (1.0 - settle(t))))
    })
}

/// Shows over the video that a click started or paused it.
#[derive(Debug, Clone, Copy)]
pub struct PlaybackMark {
    pub plays: bool,
    pub since: Instant,
    pub seq: usize,
}

impl PlaybackMark {
    pub fn render(self) -> Option<impl IntoElement + use<>> {
        const SIZE: f32 = 76.0;
        if self.since.elapsed() > MARK {
            return None;
        }
        let mark = div()
            .rounded(px(theme::radius()))
            .bg(theme::bg_panel())
            .with_animation(
                ("playback-mark", self.seq),
                Animation::new(MARK),
                move |key, t| {
                    let size = SIZE * (0.8 + 0.35 * settle(t));
                    key.w(px(size))
                        .h(px(size))
                        .opacity(0.92 * (1.0 - t * t))
                        .child(playback_symbol(self.plays))
                },
            );
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(mark),
        )
    }
}

/// A triangle for playing or two bars for paused, in the middle of its parent.
fn playback_symbol(plays: bool) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _| {
            let at = |x: f32, y: f32| {
                bounds.origin + point(bounds.size.width * x, bounds.size.height * y)
            };
            let color = theme::hex(theme::BONE);
            if plays {
                let mut triangle = PathBuilder::fill();
                triangle.move_to(at(0.38, 0.3));
                triangle.line_to(at(0.38, 0.7));
                triangle.line_to(at(0.72, 0.5));
                triangle.close();
                if let Ok(triangle) = triangle.build() {
                    window.paint_path(triangle, color);
                }
            } else {
                for x in [0.35, 0.54] {
                    let bar = Bounds::from_corners(at(x, 0.31), at(x + 0.11, 0.69));
                    window.paint_quad(fill(bar, color));
                }
            }
        },
    )
    .size_full()
}

/// When the element at `order` arrives if several arrive together.
pub fn staggered(order: usize) -> Duration {
    STAGGER * order.min(MAX_STAGGERED) as u32
}

/// An element that takes its place on the page after a delay, or is there from the start.
#[derive(IntoElement)]
pub struct Arrival<E: Styled + IntoElement + 'static> {
    id: ElementId,
    delay: Option<Duration>,
    element: E,
    /// Space after the element in its column, for elements that push the page down.
    grows_with_gap: Option<f32>,
}

/// A card or row that rises into its place. Without a `delay` it is just there.
pub fn arrival<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    delay: Option<Duration>,
    element: E,
) -> Arrival<E> {
    Arrival {
        id: id.into(),
        delay,
        element,
        grows_with_gap: None,
    }
}

/// A notice that pushes the page down as it appears. `gap` is the space between the page's parts.
pub fn notice_arrival(
    id: impl Into<ElementId>,
    page_settled: bool,
    gap: f32,
    notice: impl IntoElement,
) -> Arrival<Div> {
    let element = div()
        .w_full()
        .flex_shrink_0()
        .overflow_hidden()
        .child(notice);
    Arrival {
        grows_with_gap: Some(gap),
        ..arrival(id, page_settled.then_some(Duration::ZERO), element)
    }
}

/// The reverse of [`notice_arrival`], for a notice that is no longer there.
pub fn notice_departure(seq: usize, gap: f32, notice: impl IntoElement) -> AnimationElement<Div> {
    div()
        .w_full()
        .flex_shrink_0()
        .overflow_hidden()
        .child(notice)
        .with_animation(
            ("notice-departure", seq),
            Animation::new(LEAVING),
            move |element, t| {
                let left = 1.0 - settle(t);
                element
                    .opacity(left)
                    .max_h(px(NOTICE_HEIGHT_PX * left))
                    .mb(px(gap * (left - 1.0)))
            },
        )
}

impl<E: Styled + IntoElement + 'static> RenderOnce for Arrival<E> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        // Decided once, or an element would arrive again when the page has settled.
        let delay = self.delay;
        let delay = *window
            .use_keyed_state(self.id.clone(), cx, |_, _| delay)
            .read(cx);
        let Some(delay) = delay else {
            return self.element.into_any_element();
        };
        let gap = self.grows_with_gap;
        let whole = delay + ARRIVAL;
        let start = delay.as_secs_f32() / whole.as_secs_f32();
        self.element
            .with_animation(
                (self.id, "arrival"),
                Animation::new(whole),
                move |element, t| {
                    let t = settle((t - start) / (1.0 - start));
                    let element = element.opacity(t);
                    match gap {
                        Some(gap) if t < 1.0 => element
                            .max_h(px(NOTICE_GROWTH_PX * t))
                            .mb(px(gap * (t - 1.0))),
                        Some(_) => element,
                        None => element.relative().top(px(ARRIVAL_TRAVEL_PX * (1.0 - t))),
                    }
                },
            )
            .into_any_element()
    }
}

/// One clip added to or removed from a list, so the clips after it move by one place.
#[derive(Debug, Clone, Copy)]
pub struct Shift {
    /// First place that moves.
    at: usize,
    /// Where a clip was before, in places from where it is now.
    by: isize,
    since: Instant,
    seq: usize,
}

impl Shift {
    /// Finds the clip that `new` has more or less than `old`. Any other change is no shift.
    pub fn between(old: &[i64], new: &[i64], seq: usize) -> Option<Self> {
        let at = old
            .iter()
            .zip(new)
            .take_while(|(old, new)| old == new)
            .count();
        let (at, by) = if at < old.len() && new[at..].starts_with(&old[at + 1..]) {
            (at, 1)
        } else if at < new.len()
            && at < old.len()
            // The oldest clip can drop out at the end.
            && (old[at..].starts_with(&new[at + 1..]) || new[at + 1..].starts_with(&old[at..]))
        {
            (at + 1, -1)
        } else {
            return None;
        };
        Some(Self {
            at,
            by,
            since: Instant::now(),
            seq,
        })
    }

    fn runs(&self) -> bool {
        self.since.elapsed() < SHIFT + Duration::from_millis(60)
    }

    /// Whether the clip at `index` was just added.
    pub fn added(&self, index: usize) -> bool {
        self.by < 0 && index + 1 == self.at && self.runs()
    }
}

/// Moves `element` from its old place in a grid. `step` is the distance to the next column and row.
/// An element that comes from another row of the grid fades in instead.
pub fn shifted<E: Styled + IntoElement + 'static>(
    shift: Option<Shift>,
    index: usize,
    columns: usize,
    step: Point<f32>,
    element: E,
) -> AnyElement {
    let Some(shift) = shift.filter(|shift| index >= shift.at && shift.runs()) else {
        return element.into_any_element();
    };
    let before = index.saturating_add_signed(shift.by);
    let cells = |to: usize, from: usize| from as f32 - to as f32;
    let x = step.x * cells(index % columns, before % columns);
    let y = step.y * cells(index / columns, before / columns);
    let turns = x != 0.0 && y != 0.0;
    element
        .with_animation(
            ("shift", shift.seq),
            Animation::new(SHIFT),
            move |element, t| {
                let left = 1.0 - settle(t);
                if turns {
                    return element.opacity(1.0 - left);
                }
                element.relative().left(px(x * left)).top(px(y * left))
            },
        )
        .into_any_element()
}

/// Where clips and headings were on screen before others came between them.
pub struct Regroup {
    before: HashMap<Slot, Point<f32>>,
    since: Instant,
    seq: usize,
}

impl Regroup {
    /// `before` has the places from the top left of the part of the page that can be seen.
    pub fn new(before: HashMap<Slot, Point<f32>>, seq: usize) -> Self {
        Self {
            before,
            since: Instant::now(),
            seq,
        }
    }

    /// Whether anything still moves.
    pub fn runs(&self) -> bool {
        self.since.elapsed() < SHIFT + Duration::from_millis(60)
    }
}

/// Puts `element` at `place` on a page scrolled by `scrolled`. It moves there from where it was
/// before `regroup`, or fades in if it is new.
pub fn regrouped(
    regroup: Option<&Regroup>,
    slot: Slot,
    place: Point<f32>,
    scrolled: f32,
    element: Div,
) -> AnyElement {
    let element = element.absolute();
    let resting = |element: Div| element.left(px(place.x)).top(px(place.y));
    let Some(regroup) = regroup.filter(|regroup| regroup.runs()) else {
        return resting(element).into_any_element();
    };
    let before = regroup.before.get(&slot);
    let from = before.map(|before| point(before.x, before.y + scrolled));
    if from == Some(place) {
        return resting(element).into_any_element();
    }
    let animation = ("regroup", regroup.seq);
    element
        .with_animation(animation, Animation::new(SHIFT), move |element, t| {
            let left = 1.0 - settle(t);
            match from {
                Some(from) => element
                    .left(px(place.x + (from.x - place.x) * left))
                    .top(px(place.y + (from.y - place.y) * left)),
                None => element
                    .left(px(place.x))
                    .top(px(place.y + ARRIVAL_TRAVEL_PX * left))
                    .opacity(1.0 - left),
            }
        })
        .into_any_element()
}

/// Pictures in memory. More than this many thumbnails fit on no screen.
const MAX_PICTURES: usize = 160;

/// Thumbnails that were drawn, so that a long list does not keep all of them in memory.
#[derive(Clone, Default)]
struct Pictures(Rc<RefCell<DrawnPictures>>);

#[derive(Default)]
struct DrawnPictures {
    frame: u64,
    drawn: HashMap<PathBuf, DrawnPicture>,
}

struct DrawnPicture {
    last_frame: u64,
    image: Arc<RenderImage>,
}

impl Pictures {
    fn note(&self, path: &PathBuf, image: &Arc<RenderImage>) {
        let mut pictures = self.0.borrow_mut();
        let last_frame = pictures.frame;
        if let Some(picture) = pictures.drawn.get_mut(path) {
            picture.last_frame = last_frame;
        } else {
            let image = image.clone();
            let picture = DrawnPicture { last_frame, image };
            pictures.drawn.insert(path.clone(), picture);
        }
    }

    /// Frees the pictures that were drawn longest ago.
    fn begin_frame(&self, window: &mut Window, cx: &mut App) {
        let mut pictures = self.0.borrow_mut();
        pictures.frame += 1;
        for path in pictures.surplus(MAX_PICTURES) {
            if let Some(picture) = pictures.drawn.remove(&path) {
                cx.remove_asset::<ImgResourceLoader>(&Resource::from(path));
                let _ = window.drop_image(picture.image);
            }
        }
    }
}

impl DrawnPictures {
    /// What to free so that `max` are left, without anything that was in the last frame.
    fn surplus(&self, max: usize) -> Vec<PathBuf> {
        let count = self.drawn.len().saturating_sub(max);
        if count == 0 {
            return Vec::new();
        }
        let mut unseen: Vec<_> = self
            .drawn
            .iter()
            .filter(|(_, picture)| picture.last_frame + 1 < self.frame)
            .map(|(path, picture)| (picture.last_frame, path))
            .collect();
        unseen.sort_unstable();
        let oldest = unseen.into_iter().take(count);
        oldest.map(|(_, path)| path.clone()).collect()
    }
}

/// Thumbnails on screen, so that they can grow from there.
#[derive(Clone, Default)]
pub struct Thumbnails {
    pictures: Pictures,
    places: Rc<RefCell<HashMap<i64, Bounds<Pixels>>>>,
    /// Whether each file is there. Asking the disk for every thumbnail in every frame is slow.
    files: Rc<RefCell<HashMap<PathBuf, bool>>>,
}

impl Thumbnails {
    /// Call this before each frame, because a page only knows its own thumbnails.
    pub fn begin_frame(&self, window: &mut Window, cx: &mut App) {
        self.places.borrow_mut().clear();
        self.pictures.begin_frame(window, cx);
    }

    /// Looks for the files again.
    pub fn forget_files(&self) {
        self.files.borrow_mut().clear();
    }

    /// The clip's thumbnail file, if there is one.
    pub fn file(&self, clip: &ClipRecord) -> Option<PathBuf> {
        let path = clip.thumbnail_path.as_ref()?;
        let mut files = self.files.borrow_mut();
        let there = match files.get(path) {
            Some(&there) => there,
            None => *files.entry(path.clone()).or_insert_with(|| path.is_file()),
        };
        there.then(|| path.clone())
    }

    /// Where the clip's thumbnail was in the last frame.
    pub fn place(&self, clip_id: i64) -> Option<Bounds<Pixels>> {
        self.places.borrow().get(&clip_id).copied()
    }

    /// Put this inside a clip's thumbnail.
    fn note(&self, clip_id: i64) -> impl IntoElement + use<> {
        let places = self.places.clone();
        canvas(
            move |bounds, _, _| {
                places.borrow_mut().insert(clip_id, bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }
}

/// A picture that fills its parent. `zoom` makes it larger by that share without more space.
fn picture(pictures: Pictures, path: PathBuf, radius: f32, zoom: f32) -> impl IntoElement {
    let file = Resource::from(path.clone());
    canvas(
        |_, _, _| {},
        move |bounds, (), window, cx| {
            let Some(Ok(image)) = window.use_asset::<ImgResourceLoader>(&file, cx) else {
                return;
            };
            pictures.note(&path, &image);
            let place = ObjectFit::Cover.get_bounds(bounds, image.size(0));
            let place =
                Bounds::centered_at(place.center(), place.size.map(|side| side * (1.0 + zoom)));
            let corners = Corners::all(px(radius));
            if let Err(err) = window.paint_image(bounds, place, corners, image, 0, false) {
                tracing::warn!(error = %err, "failed to draw a thumbnail");
            }
        },
    )
    .absolute()
    .inset_0()
}

/// A clip's thumbnail on its way to the player.
#[derive(Clone)]
pub struct Flight {
    pub thumbnail: PathBuf,
    pub thumbnails: Thumbnails,
    pub from: Bounds<Pixels>,
    pub since: Instant,
    pub seq: usize,
    /// What the player showed before.
    pub replaces: Option<Arc<RenderImage>>,
}

impl Flight {
    /// When the thumbnail reaches the player.
    pub fn lands(&self) -> Instant {
        self.since + FLIGHT
    }

    /// The thumbnail over the page. `to` is where the video is, updated on every layout.
    pub fn render(&self, to: Rc<Cell<Bounds<Pixels>>>, radius: f32) -> impl IntoElement + use<> {
        let from = self.from;
        div()
            .absolute()
            .overflow_hidden()
            .rounded(px(radius))
            .child(picture(
                self.thumbnails.pictures.clone(),
                self.thumbnail.clone(),
                radius,
                0.0,
            ))
            .with_animation(
                ("flight", self.seq),
                Animation::new(FLIGHT),
                move |thumbnail, t| {
                    let to = if to.get().is_empty() { from } else { to.get() };
                    let place = between(from, to, settle(t), settle(t));
                    thumbnail
                        .left(place.origin.x)
                        .top(place.origin.y)
                        .w(place.size.width)
                        .h(place.size.height)
                        .opacity(if t < 1.0 { 1.0 } else { 0.0 })
                },
            )
    }
}

/// A clip's thumbnail, which comes a little closer while the pointer is on it.
#[derive(IntoElement)]
pub struct Thumbnail {
    id: ElementId,
    pictures: Pictures,
    frame: Div,
    picture: Option<PathBuf>,
    label: Option<String>,
}

/// Puts a clip's thumbnail into `frame`, which stays empty if there is none. A clip that was saved
/// without a key press says why, and a match says how many kills or else own marks
/// are in it.
pub fn thumbnail(thumbnails: &Thumbnails, clip: &ClipRecord, frame: Div) -> Thumbnail {
    let label = match (
        clip.auto_kills,
        clip.kill_marks.len(),
        clip.user_marks.len(),
    ) {
        (Some(count), ..) => Some(kills(count)),
        (None, 0, 0) => None,
        (None, 0, 1) => Some(tr("1 mark", "1 işaret").to_string()),
        (None, 0, count) => Some(tr!("{count} marks", "{count} işaret")),
        (None, count, _) => Some(kills(u32::try_from(count).unwrap_or(u32::MAX))),
    };
    Thumbnail {
        id: ("thumbnail", clip.id as usize).into(),
        pictures: thumbnails.pictures.clone(),
        frame: frame
            .relative()
            .rounded(px(theme::radius()))
            .bg(theme::bg_well())
            .child(thumbnails.note(clip.id)),
        picture: thumbnails.file(clip),
        label,
    }
}

impl RenderOnce for Thumbnail {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        const ZOOM: f32 = 0.08;
        let label = self.label.map(corner_label);
        let Some(path) = self.picture else {
            return self.frame.children(label).into_any_element();
        };
        let hovered = window.use_keyed_state((self.id.clone(), "hovered"), cx, |_, _| false);
        let zoom = if *hovered.read(cx) { ZOOM } else { 0.0 };
        let pictures = self.pictures;
        self.frame
            .id(self.id)
            .on_hover(move |now, _, cx| {
                hovered.update(cx, |hovered, cx| {
                    *hovered = *now;
                    cx.notify();
                });
            })
            .child(div().absolute().inset_0().with_spring(
                "zoom",
                SpringAnimation::new(HOVER).to(zoom).with_epsilon(0.0005),
                move |layer, zoom: f32| layer.child(picture(pictures, path, theme::radius(), zoom)),
            ))
            .children(label)
            .into_any_element()
    }
}

fn corner_label(text: String) -> Div {
    div()
        .absolute()
        .right(px(4.0))
        .bottom(px(4.0))
        .px(px(5.0))
        .rounded(px(theme::radius()))
        .bg(theme::bg_panel())
        .text_size(px(12.0))
        .line_height(px(16.0))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

/// A row that lights up while the pointer is on it.
#[derive(IntoElement)]
pub struct HoverFill {
    id: ElementId,
    color: Rgba,
    radius: f32,
    row: Stateful<Div>,
}

/// Lights up `row` in `color`. The row must have no background of its own.
pub fn hover_fill(
    id: impl Into<ElementId>,
    color: Rgba,
    radius: f32,
    row: Stateful<Div>,
) -> HoverFill {
    HoverFill {
        id: id.into(),
        color,
        radius,
        row,
    }
}

impl RenderOnce for HoverFill {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let hovered = window.use_keyed_state((self.id.clone(), "hovered"), cx, |_, _| false);
        let strength = if *hovered.read(cx) { 1.0 } else { 0.0 };
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(self.radius))
                    .bg(self.color)
                    .with_spring(
                        (self.id, "fill"),
                        SpringAnimation::new(HOVER).to(strength).with_epsilon(0.01),
                        |fill, strength: f32| fill.opacity(strength.clamp(0.0, 1.0)),
                    ),
            )
            .child(self.row.on_hover(move |now, _, cx| {
                hovered.update(cx, |hovered, cx| {
                    *hovered = *now;
                    cx.notify();
                });
            }))
    }
}

#[derive(Clone, Copy, Default)]
struct GlidePlace {
    selected: Option<usize>,
    /// How far the highlight was in the last frame.
    t: f32,
    /// Nothing while the selected option is scrolled out of view.
    target: Option<Bounds<Pixels>>,
    /// Nothing for a highlight that just appears, which stays on its option.
    from: Option<Bounds<Pixels>>,
    drawn: Option<Bounds<Pixels>>,
}

/// The highlight of a selected option, which moves there from the option selected before.
#[derive(Clone, Default)]
pub struct Glide(Rc<Cell<GlidePlace>>);

impl Glide {
    /// Put this inside the selected option to tell the highlight where that is.
    pub fn target(&self) -> impl IntoElement + use<> {
        let glide = self.clone();
        canvas(move |bounds, _, _| glide.aim(Some(bounds)), |_, _, _, _| {})
            .absolute()
            .inset_0()
    }

    /// The highlight. Put it before the options in an element with a relative position.
    pub fn highlight(&self, selected: usize, color: Rgba, radius: f32) -> impl IntoElement + use<> {
        let glide = self.clone();
        div().absolute().inset_0().with_animation(
            ("glide", selected),
            Animation::new(GLIDE),
            move |layer, t| {
                let (before, glide) = (glide.clone(), glide.clone());
                layer.child(
                    canvas(
                        // The selected option comes after this and sets its place again.
                        move |_, _, _| before.aim(None),
                        move |_, (), window, _| {
                            if let Some(bounds) = glide.advance(selected, t) {
                                window.paint_quad(fill(bounds, color).corner_radii(px(radius)));
                            }
                        },
                    )
                    .size_full(),
                )
            },
        )
    }

    /// Lets the next highlight appear in place, after nothing was selected.
    pub fn forget(&self) {
        self.0.set(GlidePlace::default());
    }

    fn aim(&self, target: Option<Bounds<Pixels>>) {
        self.0.set(GlidePlace {
            target,
            ..self.0.get()
        });
    }

    /// Where the highlight is after the share `t` of the time it takes to get to `selected`.
    fn advance(&self, selected: usize, t: f32) -> Option<Bounds<Pixels>> {
        let mut place = self.0.get();
        if place.selected != Some(selected) {
            // From where it is now, which can be half way if the selection changes quickly.
            place.from = place.selected.and(place.drawn);
            place.selected = Some(selected);
        } else if t < place.t {
            // The page was away and came back with the same selection.
            place.from = None;
        }
        place.t = t;
        // The edge in front is ahead of the one behind, so the highlight stretches on its way.
        place.drawn = place.target.map(|target| {
            between(
                place.from.unwrap_or(target),
                target,
                settle(t * 1.7),
                settle(t),
            )
        });
        self.0.set(place);
        place.drawn
    }
}

/// Between two places, `front` of the way for the edges in the direction of travel and `back` of
/// the way for the others.
fn between(from: Bounds<Pixels>, to: Bounds<Pixels>, front: f32, back: f32) -> Bounds<Pixels> {
    let span = |from: Pixels, from_size: Pixels, to: Pixels, to_size: Pixels| {
        let (start, end) = if to > from {
            (back, front)
        } else {
            (front, back)
        };
        let (from_end, to_end) = (from + from_size, to + to_size);
        let low = from + (to - from) * start;
        let high = from_end + (to_end - from_end) * end;
        (low, high - low)
    };
    let (x, width) = span(from.origin.x, from.size.width, to.origin.x, to.size.width);
    let (y, height) = span(from.origin.y, from.size.height, to.origin.y, to.size.height);
    Bounds::new(point(x, y), size(width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_drawn_longest_ago_go_first() {
        let image = Arc::new(RenderImage::new(Vec::<image::Frame>::new()));
        let mut pictures = DrawnPictures {
            frame: 10,
            ..Default::default()
        };
        for (name, last_frame) in [("a", 3), ("b", 1), ("c", 9), ("d", 10)] {
            let image = image.clone();
            let picture = DrawnPicture { last_frame, image };
            pictures.drawn.insert(name.into(), picture);
        }
        assert!(pictures.surplus(4).is_empty());
        assert_eq!(pictures.surplus(3), [PathBuf::from("b")]);
        // What was just on screen stays, even if it is too much.
        assert_eq!(
            pictures.surplus(0),
            [PathBuf::from("b"), PathBuf::from("a")]
        );
    }

    fn at(x: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(0.0)), size(px(10.0), px(10.0)))
    }

    #[test]
    fn highlight_starts_in_place_and_glides_from_where_it_is() {
        let glide = Glide::default();
        glide.aim(Some(at(100.0)));
        assert_eq!(glide.advance(0, 0.0), Some(at(100.0)));
        // It stays on its option while the page slides in.
        glide.aim(Some(at(110.0)));
        assert_eq!(glide.advance(0, 0.2), Some(at(110.0)));
        glide.aim(Some(at(100.0)));
        assert_eq!(glide.advance(0, 1.0), Some(at(100.0)));

        glide.aim(Some(at(200.0)));
        assert_eq!(glide.advance(1, 0.0), Some(at(100.0)));
        let half = glide.advance(1, 0.2).unwrap();
        assert!(half.origin.x > px(100.0) && half.right() < px(210.0));
        assert!(half.size.width > px(10.0), "it stretches on its way");

        // Going back before it arrived does not jump to the end first.
        glide.aim(Some(at(100.0)));
        assert_eq!(glide.advance(0, 0.0), Some(half));
        assert_eq!(glide.advance(0, 1.0), Some(at(100.0)));

        // Scrolling moves the option and its highlight together, or hides both.
        glide.aim(Some(at(90.0)));
        assert_eq!(glide.advance(0, 1.0), Some(at(90.0)));
        glide.aim(None);
        assert_eq!(glide.advance(0, 1.0), None);
    }

    #[test]
    fn one_clip_more_or_less_moves_the_clips_after_it() {
        let shift = |old: &[i64], new: &[i64]| {
            Shift::between(old, new, 0).map(|shift| (shift.at, shift.by))
        };
        assert_eq!(shift(&[3, 2, 1], &[4, 3, 2, 1]), Some((1, -1)));
        assert_eq!(shift(&[3, 2, 1], &[4, 3, 2]), Some((1, -1)));
        assert_eq!(shift(&[3, 2, 1], &[3, 1]), Some((1, 1)));
        assert_eq!(shift(&[3, 2, 1], &[2, 1, 0]), Some((0, 1)));
        assert_eq!(shift(&[3, 2, 1], &[3, 2, 1]), None);
        assert_eq!(shift(&[3, 2, 1], &[9, 8, 7]), None);
        assert_eq!(shift(&[], &[1, 2]), None);

        let added = Shift::between(&[2, 1], &[3, 2, 1], 0).unwrap();
        assert!(added.added(0) && !added.added(1));
    }
}
