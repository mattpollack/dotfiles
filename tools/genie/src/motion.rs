//! Movement. Everything here compares what is drawn now with what was drawn
//! last time and closes the gap over a moment, so nothing that changes the
//! interface has to ask for it. What is drawn is always the real thing: clicks
//! land where elements are seen, and a change midway starts from there.

use std::{
    cell::RefCell,
    hash::Hash,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId, Pixels, Point,
    SharedString, Size, Style, Window, div, prelude::*,
};

use crate::layout::Rect;

const GLIDE: Duration = Duration::from_millis(200);
const FADE: Duration = Duration::from_millis(160);
pub const VALUE: Duration = Duration::from_millis(350);
/// Short, to keep up with a held arrow key.
pub const SELECTION: Duration = Duration::from_millis(90);
const WINDOW: Duration = Duration::from_millis(180);

#[cfg(test)]
thread_local! {
    pub static NOW: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
}

fn now() -> Instant {
    #[cfg(test)]
    if let Some(now) = NOW.get() {
        return now;
    }
    Instant::now()
}

/// How far along, from 0 to 1: quick to start and gentle to stop.
fn progress(since: Instant, length: Duration) -> f32 {
    let t = (now().saturating_duration_since(since).as_secs_f32() / length.as_secs_f32()).min(1.);
    1. - (1. - t).powi(3)
}

// ---- values ---------------------------------------------------------------

struct Course {
    from: f32,
    to: f32,
    since: Instant,
}

/// Something drawn from a number, which moves to each new number.
pub struct Follow {
    id: ElementId,
    from: f32,
    to: f32,
    length: Duration,
    draw: Option<Box<dyn FnOnce(f32) -> AnyElement>>,
}

/// `from` is where it starts the first time it is drawn.
pub fn follow(
    id: impl Into<ElementId>,
    from: f32,
    to: f32,
    length: Duration,
    draw: impl FnOnce(f32) -> AnyElement + 'static,
) -> Follow {
    Follow { id: id.into(), from, to, length, draw: Some(Box::new(draw)) }
}

impl IntoElement for Follow {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Follow {
    type RequestLayoutState = AnyElement;
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, AnyElement) {
        let value = window.with_element_state(id.unwrap(), |course: Option<Course>, window| {
            let mut course = course.unwrap_or(Course { from: self.from, to: self.from, since: now() });
            let at = |c: &Course| c.from + (c.to - c.from) * progress(c.since, self.length);
            if course.to != self.to {
                course = Course { from: at(&course), to: self.to, since: now() };
            }
            let value = at(&course);
            if value != course.to {
                window.request_animation_frame();
            }
            (value, course)
        });
        let mut element = self.draw.take().expect("drawn once")(value);
        (element.request_layout(window, cx), element)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        element.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        element: &mut AnyElement,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        element.paint(window, cx);
    }
}

// ---- places ---------------------------------------------------------------

/// The glides around the one being drawn.
struct Around {
    /// It is being drawn for the first time, so what is in it is not news.
    fresh: bool,
    origin: Point<Pixels>,
}

thread_local! {
    static AROUND: RefCell<Vec<Around>> = const { RefCell::new(vec![]) };
}

/// Run `f` for what is inside an element.
fn inside<R>(fresh: bool, origin: Point<Pixels>, f: impl FnOnce() -> R) -> R {
    AROUND.with_borrow_mut(|a| a.push(Around { fresh, origin }));
    let result = f();
    AROUND.with_borrow_mut(|a| a.pop());
    result
}

#[derive(Default)]
struct Memory {
    /// Where layout put it, within the glide around it. So scrolling, or
    /// being carried along by something else, is not a move.
    place: Option<Point<Pixels>>,
    /// How far it was from there when it was last moved, and when that was.
    moved: Option<(Point<Pixels>, Instant)>,
    born: Option<Instant>,
}

impl Memory {
    fn offset(&self) -> Point<Pixels> {
        match self.moved {
            Some((by, since)) => by * (1. - progress(since, GLIDE)),
            None => Point::default(),
        }
    }
}

/// An element that glides to wherever layout next puts it, and fades in if it
/// joins others already on screen. It takes part in layout as if it were not
/// there.
pub struct Glide {
    id: ElementId,
    child: Option<AnyElement>,
}

/// `key` is what makes it the same element as in the last frame.
pub fn glide(key: impl Into<SharedString>, child: AnyElement) -> Glide {
    Glide { id: ElementId::Name(key.into()), child: Some(child) }
}

impl IntoElement for Glide {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Glide {
    type RequestLayoutState = bool;
    type PrepaintState = AnyElement;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, bool) {
        let fresh = window.with_element_state(id.unwrap(), |memory: Option<Memory>, _| {
            let fresh = memory.is_none();
            // Whatever is outermost has its own way of appearing.
            let joins = AROUND.with_borrow(|a| a.last().is_some_and(|around| !around.fresh));
            let memory = memory.unwrap_or_else(|| Memory { born: joins.then(now), ..Default::default() });
            (fresh, memory)
        });
        let child = self.child.as_mut().expect("drawn once");
        (inside(fresh, Point::default(), || child.request_layout(window, cx)), fresh)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        fresh: &mut bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let around = AROUND.with_borrow(|a| a.last().map(|around| around.origin));
        let (offset, shown) = window.with_element_state(id.unwrap(), |memory: Option<Memory>, window| {
            let mut memory = memory.unwrap_or_default();
            if let Some(around) = around {
                let place = bounds.origin - around;
                if let Some(before) = memory.place.filter(|p| (*p - place).magnitude() > 0.5) {
                    memory.moved = Some((before + memory.offset() - place, now()));
                }
                memory.place = Some(place);
            }
            let offset = memory.offset();
            let shown = memory.born.map_or(1., |since| progress(since, FADE));
            if offset.magnitude() > 0.1 || shown < 1. {
                window.request_animation_frame();
            } else {
                (memory.moved, memory.born) = (None, None);
            }
            ((offset, shown), memory)
        });
        let mut child = self.child.take().expect("drawn once");
        inside(*fresh, bounds.origin + offset, move || {
            window.with_element_offset(offset, move |window| {
                if shown < 1. {
                    // Only a div can be see-through, so put it in one of the
                    // size that it already has.
                    let held = Held { child, offset: window.element_offset(), size: bounds.size };
                    child = div().size_full().opacity(shown).child(held).into_any_element();
                    let space = bounds.size.map(gpui::AvailableSpace::Definite);
                    child.prepaint_as_root(bounds.origin + offset, space, window, cx);
                } else {
                    child.prepaint(window, cx);
                }
                child
            })
        })
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut bool,
        child: &mut AnyElement,
        window: &mut Window,
        cx: &mut App,
    ) {
        child.paint(window, cx);
    }
}

/// An element whose layout is already settled, inside another tree.
struct Held {
    child: AnyElement,
    offset: Point<Pixels>,
    size: Size<Pixels>,
}

impl IntoElement for Held {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Held {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style { size: self.size.map(|l| l.into()), ..Default::default() };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        window.with_absolute_element_offset(self.offset, |window| self.child.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}

// ---- the window -----------------------------------------------------------

/// The window on its way to a new frame.
pub struct Slide<K> {
    /// What it was arranged for. Compared rather than the frame itself, as
    /// someone may have moved the window since.
    pub reason: K,
    from: Rect,
    to: Rect,
    since: Instant,
    /// The edge that the text area is at: kept in whole points, so that it
    /// does not tremble.
    by_top: bool,
    /// The window has been put where it was going.
    pub landed: bool,
}

impl<K: PartialEq> Slide<K> {
    pub fn new(reason: K, from: Rect, to: Rect, by_top: bool) -> Self {
        Slide { reason, from, to, since: now(), by_top, landed: false }
    }

    /// Where it should be by now, and whether that is the end of it.
    pub fn step(&self) -> (Rect, bool) {
        let t = progress(self.since, WINDOW);
        if t >= 1. || self.from == self.to {
            return (self.to, true);
        }
        let between = |from: f32, to: f32| (from + (to - from) * t).round();
        let (from, to) = (&self.from, &self.to);
        let height = between(from.height, to.height);
        let y = match self.by_top {
            true => between(from.y + from.height, to.y + to.height) - height,
            false => between(from.y, to.y),
        };
        (Rect { x: between(from.x, to.x), y, width: between(from.width, to.width), height }, false)
    }

    pub fn moving(&self) -> bool {
        !self.step().1
    }
}

/// Make each name its own, for things that come in lists.
pub fn distinct<T: Eq + Hash + Clone + ToString>(names: impl IntoIterator<Item = T>) -> Vec<String> {
    let mut seen = std::collections::HashMap::new();
    names
        .into_iter()
        .map(|name| {
            let times = seen.entry(name.clone()).or_insert(0);
            *times += 1;
            format!("{}#{times}", name.to_string())
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_keeps_the_text_area_still() {
        let start = Instant::now();
        NOW.set(Some(start));
        let small = Rect { x: 340., y: 600., width: 760., height: 107. };
        let large = Rect { x: 240., y: 227., width: 960., height: 480. };
        let slide = Slide::new(1, small, large, true);
        assert_eq!(slide.step(), (small, false));
        let mut last = small.height;
        for ms in (10..180).step_by(10) {
            NOW.set(Some(start + Duration::from_millis(ms)));
            let (at, done) = slide.step();
            assert!(!done && at.height >= last && at.y + at.height == 707., "{at:?}");
            last = at.height;
        }
        NOW.set(Some(start + WINDOW));
        assert_eq!(slide.step(), (large, true));
        NOW.set(None);
    }

    #[test]
    fn repeated_names_stay_apart() {
        assert_eq!(distinct(["a", "b", "a"]), ["a#1", "b#1", "a#2"]);
    }
}
