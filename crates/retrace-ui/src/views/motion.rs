//! Motion that shows what an action changed. See `docs/DESIGN.md`.
//!
//! Everything here runs once and stops, so an idle window draws nothing. While the window is in
//! the background, such as behind a game, [`follow_window`] turns motion off.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{
    Animation, AnimationElement, AnimationExt, App, Bounds, Div, ElementId, IntoElement,
    ParentElement, Pixels, RenderOnce, Rgba, SpringConfig, Styled, Window, canvas, div,
    ease_out_quint, fill, point, px, size,
};

/// A page or section replacing another.
const PAGE: Duration = Duration::from_millis(140);
const PAGE_START_OPACITY: f32 = 0.35;
/// A selection moving to another option.
const GLIDE: Duration = Duration::from_millis(220);
/// Something new on a page that is already open.
const ARRIVAL: Duration = Duration::from_millis(240);
/// The first frame of a clip replacing its thumbnail.
pub const CLIP_OPENING: Duration = Duration::from_millis(180);
/// What is on a page this soon after it opened belongs to it and does not arrive separately.
pub const PAGE_SETTLED: Duration = Duration::from_millis(300);
/// Height that a notice grows to before it takes the height it needs.
const NOTICE_GROWTH_PX: f32 = 60.0;

/// Spring without overshoot for controls that slide in and out.
pub const SLIDE: SpringConfig = SpringConfig::new(420.0, 41.0, 1.0);
/// Slower spring without overshoot for the memory strip, which gets a new value each second.
pub const FILL: SpringConfig = SpringConfig::new(120.0, 22.0, 1.0);

fn once(duration: Duration) -> Animation {
    Animation::new(duration).with_easing(ease_out_quint())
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

/// Fades in the content of a page. A different `key` is a different page.
pub fn page(key: impl Into<ElementId>, content: Div) -> AnimationElement<Div> {
    content.with_animation(key, once(PAGE), |content, t| {
        // Never quite gone, or every change of page would blink.
        content.opacity(PAGE_START_OPACITY + (1.0 - PAGE_START_OPACITY) * t)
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
        once(CLIP_OPENING),
        move |layers, t| {
            layers
                .children(if t < 1.0 { poster() } else { None })
                .children(video.take().map(|video| video.opacity(t)))
        },
    )
}

/// An element that fades in if it is added to a page that was already open.
#[derive(IntoElement)]
pub struct Arrival<E: Styled + IntoElement + 'static> {
    id: ElementId,
    page_settled: bool,
    element: E,
    /// Space after the element in its column, for elements that push the page down.
    grows_with_gap: Option<f32>,
}

/// A card or row that appears in its place.
pub fn arrival<E: Styled + IntoElement + 'static>(
    id: impl Into<ElementId>,
    page_settled: bool,
    element: E,
) -> Arrival<E> {
    Arrival {
        id: id.into(),
        page_settled,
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
        ..arrival(id, page_settled, element)
    }
}

impl<E: Styled + IntoElement + 'static> RenderOnce for Arrival<E> {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let page_settled = self.page_settled;
        // Decided once, or an element that came with the page would arrive when the page settles.
        let moves = *window
            .use_keyed_state(self.id.clone(), cx, |_, _| page_settled)
            .read(cx);
        if !moves {
            return self.element.into_any_element();
        }
        let gap = self.grows_with_gap;
        self.element
            .with_animation((self.id, "arrival"), once(ARRIVAL), move |element, t| {
                let element = element.opacity(t);
                match gap {
                    Some(gap) if t < 1.0 => element
                        .max_h(px(NOTICE_GROWTH_PX * t))
                        .mb(px(gap * (t - 1.0))),
                    _ => element,
                }
            })
            .into_any_element()
    }
}

#[derive(Clone, Copy, Default)]
struct GlidePlace {
    selected: usize,
    target: Bounds<Pixels>,
    from: Option<Bounds<Pixels>>,
    drawn: Option<Bounds<Pixels>>,
}

/// The highlight of a selected option, which moves there from the option selected before.
#[derive(Clone, Default)]
pub struct Glide(Rc<Cell<GlidePlace>>);

impl Glide {
    /// Put this inside the selected option to tell the highlight where that is.
    pub fn target(&self) -> impl IntoElement + use<> {
        let place = self.0.clone();
        canvas(
            move |bounds, _, _| {
                place.set(GlidePlace {
                    target: bounds,
                    ..place.get()
                });
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0()
    }

    /// The highlight. Put it before the options in an element with a relative position.
    pub fn highlight(&self, selected: usize, color: Rgba, radius: f32) -> impl IntoElement + use<> {
        let glide = self.clone();
        div().absolute().inset_0().with_animation(
            ("glide", selected),
            once(GLIDE),
            move |layer, t| {
                let glide = glide.clone();
                layer.child(
                    canvas(
                        |_, _, _| {},
                        move |_, (), window, _| {
                            let bounds = glide.advance(selected, t);
                            window.paint_quad(fill(bounds, color).corner_radii(px(radius)));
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

    /// Where the highlight is at `t` of its way to `selected`.
    fn advance(&self, selected: usize, t: f32) -> Bounds<Pixels> {
        let mut place = self.0.get();
        if place.selected != selected || place.from.is_none() {
            place.selected = selected;
            // From where it is now, which can be half way if the selection changes quickly.
            place.from = place.drawn.or(Some(place.target));
        }
        let bounds = between(place.from.unwrap_or(place.target), place.target, t);
        place.drawn = Some(bounds);
        self.0.set(place);
        bounds
    }
}

fn between(from: Bounds<Pixels>, to: Bounds<Pixels>, t: f32) -> Bounds<Pixels> {
    let mix = |from: Pixels, to: Pixels| from + (to - from) * t;
    Bounds::new(
        point(
            mix(from.origin.x, to.origin.x),
            mix(from.origin.y, to.origin.y),
        ),
        size(
            mix(from.size.width, to.size.width),
            mix(from.size.height, to.size.height),
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(0.0)), size(px(10.0), px(10.0)))
    }

    fn aim(glide: &Glide, x: f32) {
        glide.0.set(GlidePlace {
            target: at(x),
            ..glide.0.get()
        });
    }

    #[test]
    fn highlight_starts_in_place_and_glides_from_where_it_is() {
        let glide = Glide::default();
        aim(&glide, 100.0);
        assert_eq!(glide.advance(0, 0.0), at(100.0));

        aim(&glide, 200.0);
        assert_eq!(glide.advance(1, 0.0), at(100.0));
        assert_eq!(glide.advance(1, 0.5), at(150.0));

        // Going back before it arrived does not jump to the end first.
        aim(&glide, 100.0);
        assert_eq!(glide.advance(0, 0.0), at(150.0));
        assert_eq!(glide.advance(0, 1.0), at(100.0));

        // Scrolling moves the option and its highlight together.
        aim(&glide, 90.0);
        assert_eq!(glide.advance(0, 1.0), at(90.0));
    }
}
