//! Where the window goes and how big it is.
//!
//! One thing decides at a time: the view in front, or in the conversation the
//! latest drawing. What it asks for lasts as long as it is in front, and is
//! never combined with anyone else's. Widgets, previews and background code
//! have no say. Everything is kept on screen and within the limits here.

use mlua::{Table, Value};

use crate::node::get;

/// Wide enough for the approval bar, which must always be readable.
const WIDTHS: (f32, f32) = (560., 1600.);
const HEIGHTS: (f32, f32) = (240., 1200.);
/// Space left at the edges of the screen.
const MARGIN: f32 = 24.;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum Height {
    #[default]
    Usual,
    Points(f32),
    /// As tall as what it shows.
    Fit,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Layout {
    pub width: Option<f32>,
    pub height: Height,
    /// Which part of the screen: -1, 0 or 1 across, then up.
    pub anchor: (i8, i8),
    /// The text area is under the results rather than over them.
    pub input_below: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// In AppKit's coordinates, where y goes up.
#[derive(Debug, Clone, Copy)]
pub struct Screen {
    pub frame: Rect,
    /// Without the menu bar and Dock.
    pub visible: Rect,
}

impl Screen {
    /// The most a window may take up.
    pub fn room(&self) -> (f32, f32) {
        (self.visible.width - MARGIN * 2., self.visible.height - MARGIN * 2.)
    }
}

impl Layout {
    pub fn parse(value: Value) -> Result<Self, String> {
        let t: Table = match value {
            Value::Nil => return Ok(Layout::default()),
            Value::Table(t) => t,
            v => return Err(format!("layout: the view's second value must be a table, got {}", v.type_name())),
        };
        for pair in t.pairs::<String, Value>() {
            let (key, _) = pair.map_err(|e| format!("layout: {e}"))?;
            if !["width", "height", "anchor", "input"].contains(&key.as_str()) {
                return Err(format!("layout: unknown `{key}`; use width, height, anchor, input"));
            }
        }
        let points = |v: f32, (low, high): (f32, f32)| if v.is_finite() { v.clamp(low, high) } else { low };
        let anchor: Option<String> = get(&t, "anchor", "layout")?;
        Ok(Layout {
            width: get::<f32>(&t, "width", "layout")?.map(|w| points(w, WIDTHS)),
            height: match t.get("height").map_err(|e| e.to_string())? {
                Value::Nil => Height::Usual,
                Value::String(s) if s == "fit" => Height::Fit,
                Value::Integer(h) => Height::Points(points(h as f32, HEIGHTS)),
                Value::Number(h) => Height::Points(points(h as f32, HEIGHTS)),
                _ => return Err("layout: `height` is a number or \"fit\"".into()),
            },
            anchor: match anchor.as_deref().unwrap_or("center") {
                "center" => (0, 0),
                "top" => (0, 1),
                "bottom" => (0, -1),
                "left" => (-1, 0),
                "right" => (1, 0),
                "top-left" => (-1, 1),
                "top-right" => (1, 1),
                "bottom-left" => (-1, -1),
                "bottom-right" => (1, -1),
                other => {
                    return Err(format!(
                        "layout: unknown anchor `{other}`; use center, top, bottom, left, right, top-left, \
                         top-right, bottom-left, bottom-right"
                    ));
                }
            },
            input_below: match get::<String>(&t, "input", "layout")?.as_deref() {
                None | Some("top") => false,
                Some("bottom") => true,
                Some(other) => return Err(format!("layout: `input` is top or bottom, not `{other}`")),
            },
        })
    }

    /// The window's frame, given its size now and its height with results.
    ///
    /// The full height is reserved at the anchor and the text area's edge of
    /// that is fixed, so the text area stays still while results come and go.
    pub fn frame(&self, screen: &Screen, (width, height): (f32, f32), full: f32) -> Rect {
        let (frame, visible) = (&screen.frame, &screen.visible);
        let place = |side: i8, start: f32, length: f32, middle: f32, taken: f32| match side {
            0 => middle - taken / 2.,
            1 => start + length - MARGIN - taken,
            _ => start + MARGIN,
        };
        let x = place(self.anchor.0, visible.x, visible.width, frame.x + frame.width / 2., width);
        let bottom = place(self.anchor.1, visible.y, visible.height, frame.y + frame.height / 2., full);
        let y = if self.input_below { bottom } else { bottom + full - height };
        let within = |at: f32, start: f32, length: f32, taken: f32| at.min(start + length - taken).max(start);
        Rect {
            x: within(x, visible.x, visible.width, width).round(),
            y: within(y, visible.y, visible.height, height).round(),
            width,
            height,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Screen = Screen {
        frame: Rect { x: 0., y: 0., width: 1440., height: 900. },
        visible: Rect { x: 0., y: 80., width: 1440., height: 795. },
    };

    fn parse(source: &str) -> Result<Layout, String> {
        Layout::parse(mlua::Lua::new().load(source).eval().unwrap())
    }

    #[test]
    fn the_text_area_stays_still() {
        for anchor in ["center", "top", "bottom", "left", "top-right", "bottom-left"] {
            for (input, edge) in [("top", 1.), ("bottom", 0.)] {
                let layout = parse(&format!("return {{ anchor = '{anchor}', input = '{input}' }}")).unwrap();
                let at = |height: f32| {
                    let r = layout.frame(&SCREEN, (760., height), 480.);
                    (r.x, r.y + r.height * edge)
                };
                assert_eq!(at(96.), at(480.), "{anchor} {input}");
                assert_eq!(at(96.), at(300.), "{anchor} {input}");
            }
        }
    }

    #[test]
    fn it_goes_where_asked_and_stays_on_screen() {
        let at = |source: &str, size, full| parse(source).unwrap().frame(&SCREEN, size, full);
        let usual = at("return nil", (760., 480.), 480.);
        assert_eq!((usual.x, usual.y), (340., 210.));
        let corner = at("return { anchor = 'bottom-right' }", (600., 300.), 300.);
        assert_eq!((corner.x, corner.y), (816., 104.));
        // Taller than was reserved for it: moves only as far as it must.
        let tall = at("return { height = 'fit' }", (760., 760.), 480.);
        assert_eq!(tall.y, 80.);
    }

    #[test]
    fn requests_are_limited() {
        let layout = parse("return { width = 9999, height = 1 }").unwrap();
        assert_eq!((layout.width, layout.height), (Some(1600.), Height::Points(240.)));
        assert_eq!(parse("return { width = 0/0 }").unwrap().width, Some(560.));
        for (source, why) in [
            ("return { x = 1 }", "unknown `x`"),
            ("return { anchor = 'middle' }", "top-left"),
            ("return { input = 'gone' }", "top or bottom"),
            ("return { height = 'big' }", "fit"),
            ("return 3", "must be a table"),
        ] {
            assert!(parse(source).unwrap_err().contains(why), "{source}");
        }
    }
}
