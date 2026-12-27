//! Scrolling that glides. A mouse wheel moves the page in steps, and a step without motion makes
//! it hard to see where the text went. Touchpads send smooth movement and keep their own.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::{
    App, DispatchPhase, Div, ElementId, HitboxBehavior, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, ScrollEvent, ScrollHandle, StatefulInteractiveElement, Styled,
    Window, canvas, div, point, px,
};

/// Seconds in which about two thirds of the way are done.
const PACE_SECS: f32 = 0.075;
/// Longest time one frame counts for, so a slow frame does not make the page jump.
const MAX_FRAME_SECS: f32 = 0.04;

#[derive(Clone, Copy)]
struct Travel {
    target: f32,
    /// Where the page was put last. If it is elsewhere, something else moved it.
    placed: f32,
    at: Instant,
}

/// Turns the steps of a mouse wheel into motion for one scroll handle.
#[derive(Clone, Default)]
pub struct WheelGlide {
    handle: ScrollHandle,
    travel: Rc<Cell<Option<Travel>>>,
}

impl WheelGlide {
    pub fn new(handle: ScrollHandle) -> Self {
        Self {
            handle,
            travel: Rc::default(),
        }
    }

    pub fn handle(&self) -> &ScrollHandle {
        &self.handle
    }

    /// How far the page is scrolled down.
    pub fn scrolled(&self) -> f32 {
        -f32::from(self.handle.offset().y)
    }

    /// Height of the part that can be seen, or nothing before it was on screen.
    pub fn view_height(&self) -> Option<f32> {
        let height = f32::from(self.handle.bounds().size.height);
        (height > 0.0).then_some(height)
    }

    /// Goes back to the top at once.
    pub fn to_top(&self) {
        self.jump(0.0);
    }

    fn jump(&self, top: f32) {
        self.travel.set(None);
        self.handle.set_offset(point(px(0.0), px(-top)));
    }

    /// Scrolls just far enough to show what is between `top` and `bottom`.
    pub fn reveal(&self, top: f32, bottom: f32, smoothly: bool) {
        let Some(height) = self.view_height() else {
            // Somewhere in the first view, with a part of what comes before.
            return self.jump((top - 100.0).max(0.0));
        };
        let offset = self.scrolled();
        let from = self.travel.get().map_or(offset, |travel| -travel.target);
        let to = if top < from {
            top
        } else if bottom > from + height {
            bottom - height
        } else {
            return;
        };
        if smoothly {
            self.travel.set(Some(Travel {
                target: -to,
                placed: -offset,
                at: Instant::now(),
            }));
        } else {
            self.jump(to);
        }
    }

    /// Aims `delta` further than before. Returns `false` at the end of the page.
    fn push(&self, delta: f32) -> bool {
        let offset = f32::from(self.handle.offset().y);
        let travel = self.travel.get();
        let start = travel.map_or(offset, |travel| travel.target);
        let target = (start + delta).clamp(-f32::from(self.handle.max_offset().y), 0.0);
        if (target - offset).abs() < 0.5 {
            return false;
        }
        self.travel.set(Some(Travel {
            target,
            placed: offset,
            at: travel.map_or_else(Instant::now, |travel| travel.at),
        }));
        true
    }

    /// Moves the page for the frame that is about to be drawn. Returns whether it goes on.
    pub fn advance(&self, now: Instant) -> bool {
        let Some(travel) = self.travel.get() else {
            return false;
        };
        let offset = self.handle.offset();
        if (f32::from(offset.y) - travel.placed).abs() > 1.0 {
            self.travel.set(None);
            return false;
        }
        let elapsed = now.duration_since(travel.at).as_secs_f32();
        let placed = approach(travel.placed, travel.target, elapsed);
        let done = placed == travel.target;
        self.handle.set_offset(point(offset.x, px(placed)));
        self.travel.set((!done).then_some(Travel {
            placed,
            at: now,
            ..travel
        }));
        !done
    }
}

/// Where something at `from` is `secs` later on its way to `target`, fast at first.
fn approach(from: f32, target: f32, secs: f32) -> f32 {
    let left = (from - target) * (-secs.min(MAX_FRAME_SECS) / PACE_SECS).exp();
    if left.abs() < 0.5 {
        target
    } else {
        target + left
    }
}

/// Listens to the wheel. Put it in the parent of the scrolling element, before that element.
#[derive(IntoElement)]
pub struct WheelLayer(pub WheelGlide);

impl RenderOnce for WheelLayer {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let wheel = self.0;
        if wheel.advance(Instant::now()) {
            window.request_animation_frame();
        }
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox, window, _| {
                let line_height = window.line_height();
                let view = window.current_view();
                // Before the scrolling element, which would jump by the whole step.
                window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture
                        || event.delta.precise()
                        || cx.reduce_motion()
                        || !hitbox.should_handle_scroll(window)
                    {
                        return;
                    }
                    if wheel.push(event.delta.pixel_delta(line_height).y.into()) {
                        cx.stop_propagation();
                        cx.notify(view);
                    }
                });
            },
        )
        .absolute()
        .inset_0()
    }
}

/// A part of a page that scrolls from top to bottom.
#[derive(IntoElement)]
pub struct ScrollArea {
    id: ElementId,
    content: Div,
}

/// Scrolls `content`, which is at least as tall as the area. The area takes the space that is
/// left in its column.
pub fn scroll_area(id: impl Into<ElementId>, content: Div) -> ScrollArea {
    ScrollArea {
        id: id.into(),
        content,
    }
}

impl RenderOnce for ScrollArea {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let wheel = window
            .use_keyed_state(self.id.clone(), cx, |_, _| WheelGlide::default())
            .read(cx)
            .clone();
        let handle = wheel.handle.clone();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(WheelLayer(wheel))
            .child(
                div()
                    .id((self.id, "view"))
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .overflow_y_scroll()
                    .track_scroll(&handle)
                    .child(self.content.w_full().min_h_full().flex_shrink_0()),
            )
            .child(Scrollbar::vertical(&handle))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling_arrives_at_the_same_pace_at_any_frame_rate() {
        let after = |frames_per_sec: f32, secs: f32| {
            let frames = (frames_per_sec * secs) as usize;
            (0..frames).fold(0.0, |place, _| {
                approach(place, -300.0, 1.0 / frames_per_sec)
            })
        };
        assert!((after(60.0, 0.1) - after(240.0, 0.1)).abs() < 1.0);
        assert!(after(60.0, 0.1) < -200.0);
        assert_eq!(after(60.0, 1.0), -300.0);
        // One slow frame does not jump to the end.
        assert!(approach(0.0, -300.0, 2.0) > -150.0);
    }
}
