//! Plain text that wraps. gpui has its own, but once that has been measured in
//! a narrow space it gives the same answer when asked for its natural size,
//! and beside other things in a row it can end up one letter wide. This one
//! works the size out afresh each time; gpui caches the shaping underneath.

use gpui::{
    App, AvailableSpace, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId, Pixels,
    SharedString, Size, Style, TextAlign, TextStyle, Window, WrappedLine, prelude::*, px, size,
};

pub(super) struct Words(pub SharedString);

/// The lines, wrapped only if they do not fit in `width`.
fn lines(text: &SharedString, style: &TextStyle, width: Option<Pixels>, window: &Window) -> Vec<WrappedLine> {
    let font_size = style.font_size.to_pixels(window.rem_size());
    let shape = |wrap: Option<Pixels>| -> Vec<WrappedLine> {
        let runs = [style.to_run(text.len())];
        let shaped = window.text_system().shape_text(text.clone(), font_size, &runs, wrap, None);
        shaped.map(|lines| lines.into_iter().collect()).unwrap_or_default()
    };
    let natural = shape(None);
    match width {
        // Half a point either way is rounding, not a lack of room.
        Some(width) if natural.iter().any(|l| l.width() > width + px(0.5)) => shape(Some(width)),
        _ => natural,
    }
}

impl IntoElement for Words {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Words {
    type RequestLayoutState = TextStyle;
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
        _: &mut App,
    ) -> (LayoutId, TextStyle) {
        let (text, style) = (self.0.clone(), window.text_style());
        let measured = style.clone();
        let id = window.request_measured_layout(Style::default(), move |known: Size<Option<Pixels>>, room, window, _| {
            let width = known.width.or(match room.width {
                AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            let height = measured.line_height_in_pixels(window.rem_size());
            lines(&text, &measured, width, window).iter().map(|l| l.size(height)).fold(
                Size::default(),
                |all: Size<Pixels>, line| size(all.width.max(line.width.ceil()), all.height + line.height),
            )
        });
        (id, style)
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut TextStyle,
        _: &mut Window,
        _: &mut App,
    ) {
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        style: &mut TextStyle,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let height = style.line_height_in_pixels(window.rem_size());
        let mut at = bounds.origin;
        for line in lines(&self.0, style, Some(bounds.size.width), window) {
            let _ = line.paint(at, height, TextAlign::Left, Some(bounds), window, cx);
            at.y += line.size(height).height;
        }
    }
}
