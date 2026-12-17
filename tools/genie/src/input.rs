//! The prompt input: multi-line, soft-wrapping, IME-aware. Adapted from
//! pr-tour's editor. `enter` submits (extensions may intercept that),
//! `cmd-enter` always goes to Claude, and up/down move the list selection
//! while the text is a single line.

use std::{ops::Range, time::Duration};

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, Hsla, KeyBinding,
    LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point,
    SharedString, Task, TextAlign, TextRun, TextStyle, UTF16Selection, UnderlineStyle, Window,
    WrappedLine, actions, div, fill, point, prelude::*, px, size,
};

use crate::theme;

actions!(
    text_input,
    [
        Backspace, Delete, Left, Right, Up, Down, SelectLeft, SelectRight, SelectUp, SelectDown,
        SelectAll, Home, End, DocStart, DocEnd, Newline, Paste, Cut, Copy, Submit, Cancel,
        ForceSubmit, ToggleMode,
    ]
);

pub fn bind_keys(cx: &mut App) {
    let ctx = Some("TextInput");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, ctx),
        KeyBinding::new("delete", Delete, ctx),
        KeyBinding::new("left", Left, ctx),
        KeyBinding::new("right", Right, ctx),
        KeyBinding::new("shift-left", SelectLeft, ctx),
        KeyBinding::new("shift-right", SelectRight, ctx),
        KeyBinding::new("cmd-a", SelectAll, ctx),
        KeyBinding::new("cmd-v", Paste, ctx),
        KeyBinding::new("cmd-c", Copy, ctx),
        KeyBinding::new("cmd-x", Cut, ctx),
        KeyBinding::new("home", Home, ctx),
        KeyBinding::new("end", End, ctx),
        KeyBinding::new("up", Up, ctx),
        KeyBinding::new("down", Down, ctx),
        KeyBinding::new("shift-up", SelectUp, ctx),
        KeyBinding::new("shift-down", SelectDown, ctx),
        KeyBinding::new("cmd-left", Home, ctx),
        KeyBinding::new("cmd-right", End, ctx),
        KeyBinding::new("cmd-up", DocStart, ctx),
        KeyBinding::new("cmd-down", DocEnd, ctx),
        KeyBinding::new("shift-enter", Newline, ctx),
        KeyBinding::new("alt-enter", Newline, ctx),
        KeyBinding::new("ctrl-a", Home, ctx),
        KeyBinding::new("ctrl-e", End, ctx),
        KeyBinding::new("enter", Submit, ctx),
        KeyBinding::new("escape", Cancel, ctx),
        KeyBinding::new("cmd-enter", ForceSubmit, ctx),
        KeyBinding::new("tab", ToggleMode, ctx),
    ]);
    // Left alone here, they go on to the shortcuts of the view in front.
    cx.bind_keys(["cmd-left", "cmd-right", "cmd-up", "cmd-down"].map(|key| {
        KeyBinding::new(key, gpui::NoAction {}, Some(&format!("view-has-{key} > TextInput")))
    }));
}

const BLINK: Duration = Duration::from_millis(530);

pub enum InputEvent {
    /// Left (-1) or right (1) with no text for the cursor to move through.
    Turn(isize),
    Changed(String),
    Submit(String),
    /// Straight to Claude, whatever extension is active.
    ForceSubmit(String),
    /// Move the list selection by this many rows.
    Nav(isize),
    /// Switch between text and AI.
    ToggleMode,
    Cancel,
}

/// The shaped text from the last paint: one entry per hard line, each of
/// which may wrap onto several visual rows.
struct Layout {
    lines: Vec<WrappedLine>,
    /// Byte offset at which each hard line starts.
    starts: Vec<usize>,
    line_height: Pixels,
    bounds: Bounds<Pixels>,
}

fn line_starts(text: &str) -> Vec<usize> {
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(i, _)| i + 1));
    starts
}

impl Layout {
    fn top(&self, line: usize) -> Pixels {
        self.lines[..line]
            .iter()
            .fold(px(0.), |y, l| y + l.size(self.line_height).height)
    }

    fn height(&self) -> Pixels {
        self.top(self.lines.len())
    }

    /// The hard line holding `offset`, and the offset within it.
    fn locate(&self, offset: usize) -> (usize, usize) {
        let line = self.starts.partition_point(|&s| s <= offset).saturating_sub(1);
        let line = line.min(self.lines.len().saturating_sub(1));
        (line, (offset - self.starts[line]).min(self.lines[line].len()))
    }

    /// Top-left of the caret for `offset`, relative to the text origin.
    fn position(&self, offset: usize) -> Point<Pixels> {
        if self.lines.is_empty() {
            return point(px(0.), px(0.));
        }
        let (line, local) = self.locate(offset);
        let within = self.lines[line]
            .position_for_index(local, self.line_height)
            .unwrap_or_default();
        point(within.x, within.y + self.top(line))
    }

    /// The offset closest to a point relative to the text origin.
    fn index_at(&self, position: Point<Pixels>) -> usize {
        if self.lines.is_empty() || position.y < px(0.) {
            return 0;
        }
        let mut top = px(0.);
        for (i, line) in self.lines.iter().enumerate() {
            let height = line.size(self.line_height).height;
            if position.y < top + height {
                let local = point(position.x.max(px(0.)), position.y - top);
                let ix = match line.closest_index_for_position(local, self.line_height) {
                    Ok(ix) | Err(ix) => ix,
                };
                return self.starts[i] + ix.min(line.len());
            }
            top += height;
        }
        self.starts.last().copied().unwrap_or(0) + self.lines.last().map_or(0, |l| l.len())
    }
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    pub placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    layout: Option<Layout>,
    is_selecting: bool,
    /// Whether the blinking caret is in its visible half.
    caret: bool,
    /// Dropping this stops the blinking.
    blink: Option<Task<()>>,
}

impl EventEmitter<InputEvent> for TextInput {}

impl TextInput {
    pub fn new(cx: &mut Context<Self>) -> Self {
        TextInput {
            focus_handle: cx.focus_handle(),
            content: "".into(),
            placeholder: "".into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            layout: None,
            is_selecting: false,
            caret: true,
            blink: None,
        }
    }

    /// Show the caret and restart its cycle, so it stays solid while typing.
    fn wake_caret(&mut self, cx: &mut Context<Self>) {
        self.caret = true;
        self.blink = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(BLINK).await;
                let flip = this.update(cx, |this, cx| {
                    this.caret = !this.caret;
                    cx.notify();
                });
                if flip.is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    /// Blink only while the window is in use; hidden, there is nothing to draw.
    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if active {
            self.wake_caret(cx);
        } else {
            self.caret = false;
            self.blink = None;
            cx.notify();
        }
    }

    #[cfg(test)]
    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.content = text.to_string().into();
        self.selected_range = self.content.len()..self.content.len();
        self.selection_reversed = false;
        self.marked_range = None;
        self.wake_caret(cx);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.content.is_empty() {
            return cx.emit(InputEvent::Turn(-1));
        }
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx)
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.content.is_empty() {
            return cx.emit(InputEvent::Turn(1));
        }
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx)
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx)
    }

    /// Start of the hard line the cursor is on.
    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        let cursor = self.cursor_offset();
        let start = self.content[..cursor].rfind('\n').map_or(0, |i| i + 1);
        self.move_to(start, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        let cursor = self.cursor_offset();
        let end = self.content[cursor..].find('\n').map_or(self.content.len(), |i| cursor + i);
        self.move_to(end, cx);
    }

    fn doc_start(&mut self, _: &DocStart, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn doc_end(&mut self, _: &DocEnd, _: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), cx);
    }

    /// The offset one visual row above (`-1`) or below (`1`) the cursor,
    /// keeping its horizontal position. Past the first or last row it goes
    /// to the start or end of the text.
    fn vertical(&self, direction: f32) -> usize {
        let Some(layout) = &self.layout else {
            return self.cursor_offset();
        };
        let at = layout.position(self.cursor_offset());
        let target = point(at.x, at.y + layout.line_height * direction + layout.line_height / 2.);
        if target.y < px(0.) {
            0
        } else if target.y >= layout.height() {
            self.content.len()
        } else {
            layout.index_at(target)
        }
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Self>) {
        if self.content.contains('\n') {
            self.move_to(self.vertical(-1.), cx);
        } else {
            cx.emit(InputEvent::Nav(-1));
        }
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Self>) {
        if self.content.contains('\n') {
            self.move_to(self.vertical(1.), cx);
        } else {
            cx.emit(InputEvent::Nav(1));
        }
    }

    fn select_up(&mut self, _: &SelectUp, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.vertical(-1.), cx);
    }

    fn select_down(&mut self, _: &SelectDown, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.vertical(1.), cx);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, "\n", window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), cx)
        }
        self.replace_text_in_range(None, "", window, cx)
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::Submit(self.content.trim().to_string()));
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::Cancel);
    }

    fn force_submit(&mut self, _: &ForceSubmit, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::ForceSubmit(self.content.trim().to_string()));
    }

    fn toggle_mode(&mut self, _: &ToggleMode, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::ToggleMode);
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.is_selecting = true;
        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text.replace("\r\n", "\n"), window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.wake_caret(cx);
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        match &self.layout {
            Some(layout) if !self.content.is_empty() => {
                layout.index_at(position - layout.bounds.origin)
            }
            _ => 0,
        }
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.wake_caret(cx);
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content[..offset.min(self.content.len())]
            .char_indices()
            .next_back()
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content[offset.min(self.content.len())..]
            .chars()
            .next()
            .map(|c| offset + c.len_utf8())
            .unwrap_or(self.content.len())
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..]).into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.marked_range.take();
        cx.emit(InputEvent::Changed(self.content.to_string()));
        self.wake_caret(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());

        self.content =
            (self.content[0..range.start].to_owned() + new_text + &self.content[range.end..]).into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        self.selected_range = new_selected_range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .map(|new_range| new_range.start + range.start..new_range.end + range.end)
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        cx.emit(InputEvent::Changed(self.content.to_string()));
        self.wake_caret(cx);
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        let start = bounds.origin + layout.position(range.start);
        let end = bounds.origin + layout.position(range.end);
        Some(Bounds::from_corners(start, point(end.x, end.y + layout.line_height)))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let layout = self.layout.as_ref()?;
        let index = layout.index_at(point - layout.bounds.origin);
        Some(self.offset_to_utf16(index))
    }
}

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    layout: Option<Layout>,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
}

/// Shape `text` (or the placeholder when it is empty), wrapping at `width`.
fn shape(
    text: &SharedString,
    placeholder: &SharedString,
    marked: Option<&Range<usize>>,
    style: &TextStyle,
    width: Option<Pixels>,
    window: &mut Window,
) -> Vec<WrappedLine> {
    let faint: Hsla = theme::faint().into();
    let (display, color) = if text.is_empty() {
        (placeholder.clone(), faint)
    } else {
        (text.clone(), style.color)
    };
    let run = TextRun {
        len: display.len(),
        font: style.font(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let runs: Vec<TextRun> = match marked.filter(|_| !text.is_empty()) {
        Some(marked) => vec![
            TextRun { len: marked.start, ..run.clone() },
            TextRun {
                len: marked.end - marked.start,
                underline: Some(UnderlineStyle { color: Some(color), thickness: px(1.0), wavy: false }),
                ..run.clone()
            },
            TextRun { len: display.len() - marked.end, ..run },
        ]
        .into_iter()
        .filter(|run| run.len > 0)
        .collect(),
        None => vec![run],
    };
    let font_size = style.font_size.to_pixels(window.rem_size());
    window
        .text_system()
        .shape_text(display, font_size, &runs, width, None)
        .map(|lines| lines.into_iter().collect())
        .unwrap_or_default()
}

impl IntoElement for TextElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        // The height depends on how the text wraps at the width we are given.
        let input = self.input.read(cx);
        let (text, placeholder) = (input.content.clone(), input.placeholder.clone());
        let style = window.text_style();
        let line_height = window.line_height();
        let id = window.request_measured_layout(Default::default(), move |known, available, window, _| {
            let width = known.width.or(match available.width {
                gpui::AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            let lines = shape(&text, &placeholder, None, &style, width, window);
            let height = lines
                .iter()
                .fold(px(0.), |h, l| h + l.size(line_height).height)
                .max(line_height);
            size(width.unwrap_or(px(0.)), height)
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let text = input.content.clone();
        let selected = input.selected_range.clone();
        let cursor = input.cursor_offset();
        let style = window.text_style();
        let line_height = window.line_height();

        let lines = shape(
            &text,
            &input.placeholder,
            input.marked_range.as_ref(),
            &style,
            Some(bounds.size.width),
            window,
        );
        // With only the placeholder showing, the caret sits at the origin.
        let layout = Layout {
            starts: if text.is_empty() { vec![0] } else { line_starts(&text) },
            lines,
            line_height,
            bounds,
        };
        let caret_at = |offset: usize| {
            if text.is_empty() {
                bounds.origin
            } else {
                bounds.origin + layout.position(offset)
            }
        };

        let mut selection = Vec::new();
        let cursor = if selected.is_empty() {
            Some(fill(
                Bounds::new(caret_at(cursor), size(px(1.5), line_height)),
                theme::accent(),
            ))
        } else {
            // One quad per visual row the selection touches.
            let (start, end) = (caret_at(selected.start), caret_at(selected.end));
            let mut y = start.y;
            while y <= end.y {
                let left = if y == start.y { start.x } else { bounds.left() };
                let right = if y == end.y { end.x } else { bounds.right() };
                selection.push(fill(
                    Bounds::from_corners(point(left, y), point(right.max(left), y + line_height)),
                    theme::select_border(),
                ));
                y += line_height;
            }
            None
        };
        PrepaintState { layout: Some(layout), cursor, selection }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        for quad in prepaint.selection.drain(..) {
            window.paint_quad(quad);
        }
        let layout = prepaint.layout.take().unwrap();
        let mut top = bounds.top();
        for line in &layout.lines {
            let _ = line.paint(
                point(bounds.left(), top),
                layout.line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
            top += line.size(layout.line_height).height;
        }
        if focus_handle.is_focused(window)
            && self.input.read(cx).caret
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }
        self.input.update(cx, |input, _cx| input.layout = Some(layout));
    }
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex_1()
            .min_w_0()
            .key_context("TextInput")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::doc_start))
            .on_action(cx.listener(Self::doc_end))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::force_submit))
            .on_action(cx.listener(Self::toggle_mode))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .line_height(theme::sz(20.))
            .child(TextElement { input: cx.entity() })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn open(cx: &mut TestAppContext) -> (Entity<TextInput>, &mut VisualTestContext) {
        cx.update(bind_keys);
        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new(cx));
        cx.update(|window, cx| window.focus(&input.focus_handle(cx)));
        cx.run_until_parked();
        (input, cx)
    }

    #[gpui::test]
    fn edits_across_several_lines(cx: &mut TestAppContext) {
        let (input, cx) = open(cx);
        cx.simulate_input("first");
        cx.simulate_keystrokes("shift-enter");
        cx.simulate_input("second");
        input.read_with(cx, |i, _| assert_eq!(i.text(), "first\nsecond"));

        // Up keeps the column (clamped to the shorter line), then edits there.
        cx.simulate_keystrokes("up");
        input.read_with(cx, |i, _| assert_eq!(i.cursor_offset(), 5, "end of `first`"));
        cx.simulate_input("!");
        input.read_with(cx, |i, _| assert_eq!(i.text(), "first!\nsecond"));

        // Home and end are per line; cmd-up / cmd-down span the text.
        cx.simulate_keystrokes("down home");
        input.read_with(cx, |i, _| assert_eq!(i.cursor_offset(), 7));
        cx.simulate_keystrokes("end");
        input.read_with(cx, |i, _| assert_eq!(i.cursor_offset(), 13));
        cx.simulate_keystrokes("cmd-up");
        input.read_with(cx, |i, _| assert_eq!(i.cursor_offset(), 0));
        // Up on the first row goes to the start; down on the last to the end.
        cx.simulate_keystrokes("down down down");
        input.read_with(cx, |i, _| assert_eq!(i.cursor_offset(), 13));

        // Backspace joins lines; selecting up two rows from the end of line
        // three reaches the end of line one, and typing replaces all of it.
        cx.simulate_keystrokes("home backspace");
        input.read_with(cx, |i, _| assert_eq!(i.text(), "first!second"));
        input.update(cx, |i, cx| i.set_text("one\ntwo\nthree", cx));
        cx.run_until_parked();
        cx.simulate_keystrokes("shift-up shift-up");
        cx.simulate_input("X");
        input.read_with(cx, |i, _| assert_eq!(i.text(), "oneX"));
    }

    #[gpui::test]
    fn caret_blinks_and_stays_solid_while_typing(cx: &mut TestAppContext) {
        let (input, cx) = open(cx);
        let shown = |cx: &mut VisualTestContext| input.read_with(cx, |i, _| i.caret);
        let wait = |cx: &mut VisualTestContext, by: Duration| {
            cx.executor().advance_clock(by);
            cx.run_until_parked();
        };
        cx.simulate_input("a");
        assert!(shown(cx));
        wait(cx, BLINK);
        assert!(!shown(cx));
        wait(cx, BLINK);
        assert!(shown(cx));
        for _ in 0..4 {
            wait(cx, BLINK / 2);
            cx.simulate_input("b");
            assert!(shown(cx), "typing restarts the cycle");
        }
        input.update(cx, |i, cx| i.set_active(false, cx));
        wait(cx, BLINK);
        assert!(!shown(cx), "no blinking while inactive");
    }

    #[gpui::test]
    fn grows_with_its_content_and_keeps_newlines(cx: &mut TestAppContext) {
        let (input, cx) = open(cx);
        let height = |cx: &mut VisualTestContext| {
            input.read_with(cx, |i, _| i.layout.as_ref().unwrap().height())
        };
        input.update(cx, |i, cx| i.set_text("one line", cx));
        cx.run_until_parked();
        let one = height(cx);
        input.update(cx, |i, cx| i.set_text("a\n\n```suggestion\nfixed();\n```", cx));
        cx.run_until_parked();
        assert_eq!(height(cx), one * 5., "five hard lines, including the blank one");
        input.read_with(cx, |i, _| assert_eq!(i.text(), "a\n\n```suggestion\nfixed();\n```"));

        // A long line soft-wraps instead of running off the side.
        input.update(cx, |i, cx| i.set_text(&"word ".repeat(400), cx));
        cx.run_until_parked();
        assert!(height(cx) > one, "wrapped onto more than one row");
    }
}
