//! Terminals that extensions start and arrange. The program runs on a pty,
//! `alacritty_terminal` keeps the screen, and this draws it and turns keys
//! and clicks into what programs expect.
//!
//! A terminal belongs to one extension and outlives its view and reloads, so
//! editing the file does not kill what is running. It ends with its program,
//! `genie.terminal.stop`, the extension's file, or genie.

use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

use alacritty_terminal::{
    Term,
    event::{Event, EventListener, WindowSize},
    event_loop::{EventLoop, EventLoopSender, Msg},
    grid::{Dimensions, Scroll},
    index::{Column, Line, Point as Spot, Side},
    selection::{Selection, SelectionType},
    sync::FairMutex,
    term::{Config, Osc52, TermMode, cell::Flags, color::Colors, point_to_viewport, viewport_to_point},
    tty,
    vte::ansi::{Color, CursorShape, NamedColor, Rgb},
};
use gpui::{
    App, Bounds, ContentMask, Element, ElementId, Font, FontStyle, FontWeight, GlobalElementId,
    InspectorElementId, Keystroke, LayoutId, Pixels, Point, Rgba, ShapedLine, SharedString, Size,
    StrikethroughStyle, Style, TextRun, UnderlineStyle, Window, fill, font, outline, point,
    prelude::*, px, relative, rgb, size,
};
use smol::channel::Sender;

use crate::theme;

const SCROLLBACK: usize = 5_000;
/// How many one extension may have at a time.
const MOST: usize = 12;
const FONT_SIZE: f32 = 12.;
const PAD: f32 = 4.;

/// Which terminal something happened to, and what.
pub type News = (u64, Event);

#[derive(Clone)]
struct Listener {
    serial: u64,
    news: Sender<News>,
}

impl EventListener for Listener {
    fn send_event(&self, event: Event) {
        let _ = self.news.try_send((self.serial, event));
    }
}

#[derive(Clone, Copy)]
struct Grid {
    columns: usize,
    lines: usize,
}

impl Dimensions for Grid {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.columns
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Running,
    /// With its exit code, unless a signal ended it.
    Ended(Option<i32>),
}

pub struct Terminal {
    pub id: String,
    pub argv: Vec<String>,
    serial: u64,
    /// The version of the extension allowed to type into it. Another has to
    /// ask, as it would to run the program itself.
    pub source: RefCell<String>,
    title: RefCell<String>,
    status: Cell<Status>,
    code: Cell<Option<i32>>,
    term: Arc<FairMutex<Term<Listener>>>,
    input: EventLoopSender,
    grid: Cell<Grid>,
    /// Where it was last drawn, for finding the cell under the mouse.
    bounds: Cell<Bounds<Pixels>>,
    cell: Cell<Size<Pixels>>,
    /// The mouse button is down, and whether the program is told about it.
    pressed: Cell<Option<bool>>,
    scrolled: Cell<f32>,
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.input.send(Msg::Shutdown); // hangs up on the program
    }
}

type Key = (String, String);

thread_local! {
    static ALL: RefCell<BTreeMap<Key, Rc<Terminal>>> = const { RefCell::new(BTreeMap::new()) };
    /// The one each extension's keys go to, of those on screen.
    static CURRENT: RefCell<HashMap<String, String>> = RefCell::default();
    static SERIAL: Cell<u64> = const { Cell::new(0) };
}

fn key(owner: &str, id: &str) -> Key {
    (owner.to_string(), id.to_string())
}

pub fn get(owner: &str, id: &str) -> Option<Rc<Terminal>> {
    ALL.with_borrow(|all| all.get(&key(owner, id)).cloned())
}

pub fn all(owner: &str) -> Vec<Rc<Terminal>> {
    ALL.with_borrow(|all| all.iter().filter(|((o, _), _)| o == owner).map(|(_, t)| t.clone()).collect())
}

pub fn by_serial(serial: u64) -> Option<(String, Rc<Terminal>)> {
    ALL.with_borrow(|all| {
        all.iter().find(|(_, t)| t.serial == serial).map(|((owner, _), t)| (owner.clone(), t.clone()))
    })
}

pub fn stop(owner: &str, id: &str) {
    let gone = ALL.with_borrow_mut(|all| all.remove(&key(owner, id)));
    drop(gone);
}

pub fn stop_all(owner: &str) {
    let gone: Vec<_> = ALL.with_borrow_mut(|all| all.extract_if(.., |(o, _), _| o == owner).collect());
    drop(gone);
    CURRENT.with_borrow_mut(|c| c.remove(owner));
}

pub fn current(owner: &str) -> Option<String> {
    CURRENT.with_borrow(|c| c.get(owner).cloned())
}

pub fn select(owner: &str, id: &str) {
    CURRENT.with_borrow_mut(|c| c.insert(owner.to_string(), id.to_string()));
}

/// What `genie.terminal.start` runs when not told.
pub fn shell() -> Vec<String> {
    vec![std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into()), "-l".into()]
}

/// Start a program, in place of an ended one with the same id.
pub fn start(
    owner: &str,
    id: &str,
    source: &str,
    argv: Vec<String>,
    cwd: Option<String>,
    news: Sender<News>,
) -> Result<(), String> {
    let others = all(owner).iter().filter(|t| t.id != id).count();
    if others >= MOST {
        return Err(format!("an extension can have {MOST} terminals at a time; stop one first"));
    }
    let home = || std::env::var("HOME").unwrap_or_else(|_| "/".into());
    let cwd = PathBuf::from(cwd.unwrap_or_else(home));
    if !cwd.is_dir() {
        return Err(format!("there is no folder {}", cwd.display()));
    }
    let serial = SERIAL.get();
    SERIAL.set(serial + 1);
    let grid = Grid { columns: 80, lines: 24 };
    let listener = Listener { serial, news };
    let config = Config { scrolling_history: SCROLLBACK, osc52: Osc52::Disabled, ..Config::default() };
    let term = Arc::new(FairMutex::new(Term::new(config, &grid, listener.clone())));
    let options = tty::Options {
        shell: Some(tty::Shell::new(argv[0].clone(), argv[1..].to_vec())),
        working_directory: Some(cwd),
        drain_on_exit: true,
        env: [
            ("TERM", "xterm-256color"),
            ("COLORTERM", "truecolor"),
            ("TERM_PROGRAM", "genie"),
            // genie may itself have been started inside tmux, which would
            // then refuse to attach here.
            ("TMUX", ""),
        ]
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .into(),
    };
    let pty = tty::new(&options, window_size(grid, size(px(8.), px(16.))), serial).map_err(|e| e.to_string())?;
    let events = EventLoop::new(term.clone(), listener, pty, true, false).map_err(|e| e.to_string())?;
    let input = events.channel();
    events.spawn();
    let terminal = Terminal {
        id: id.to_string(),
        argv,
        serial,
        source: RefCell::new(source.to_string()),
        title: RefCell::default(),
        status: Cell::new(Status::Running),
        code: Cell::new(None),
        term,
        input,
        grid: Cell::new(grid),
        bounds: Cell::default(),
        cell: Cell::new(size(px(8.), px(16.))),
        pressed: Cell::new(None),
        scrolled: Cell::new(0.),
    };
    let before = ALL.with_borrow_mut(|all| all.insert(key(owner, id), Rc::new(terminal)));
    drop(before);
    Ok(())
}

fn window_size(grid: Grid, cell: Size<Pixels>) -> WindowSize {
    WindowSize {
        num_lines: grid.lines as u16,
        num_cols: grid.columns as u16,
        cell_width: f32::from(cell.width) as u16,
        cell_height: f32::from(cell.height) as u16,
    }
}

impl Terminal {
    pub fn status(&self) -> Status {
        self.status.get()
    }

    pub fn running(&self) -> bool {
        self.status() == Status::Running
    }

    /// What the program calls itself, or else its name.
    pub fn title(&self) -> String {
        let title = self.title.borrow();
        if title.is_empty() { self.argv[0].rsplit('/').next().unwrap_or_default().to_string() } else { title.clone() }
    }

    /// Deal with something the program or its screen asked for. True if it
    /// has just ended.
    pub fn hear(&self, event: Event) -> bool {
        match event {
            Event::PtyWrite(text) => self.write(text.into_bytes()),
            Event::Title(title) => {
                *self.title.borrow_mut() = title.chars().filter(|c| !c.is_control()).take(120).collect()
            }
            Event::ResetTitle => self.title.borrow_mut().clear(),
            Event::ColorRequest(index, reply) => {
                let color = resolve(Color::Indexed(0), index, self.term.lock().colors());
                let part = |v: f32| (v * 255.).round() as u8;
                self.write(reply(Rgb { r: part(color.r), g: part(color.g), b: part(color.b) }).into_bytes());
            }
            Event::TextAreaSizeRequest(reply) => {
                self.write(reply(window_size(self.grid.get(), self.cell.get())).into_bytes())
            }
            Event::ChildExit(status) => self.code.set(status.code()),
            Event::Exit if self.running() => {
                self.status.set(Status::Ended(self.code.get()));
                return true;
            }
            // Programs cannot read or set the clipboard.
            _ => {}
        }
        false
    }

    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let bytes = bytes.into();
        if self.running() && !bytes.is_empty() {
            let _ = self.input.send(Msg::Input(bytes));
        }
    }

    /// As if typed. Also goes back to the bottom, to see what it does.
    pub fn send(&self, text: &str) {
        self.term.lock().scroll_display(Scroll::Bottom);
        self.write(text.replace("\r\n", "\r").replace('\n', "\r").into_bytes());
    }

    pub fn paste(&self, text: &str) {
        let bracketed = self.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        if bracketed {
            // Text must not be able to end the paste early and then be run.
            let text = text.replace('\x1b', "");
            self.send("");
            self.write(format!("\x1b[200~{text}\x1b[201~").into_bytes());
        } else {
            self.send(text);
        }
    }

    /// False if the key means nothing to a terminal.
    pub fn press(&self, stroke: &Keystroke) -> bool {
        let mut term = self.term.lock();
        let Some(bytes) = encode(stroke, *term.mode()) else { return false };
        term.selection = None;
        term.scroll_display(Scroll::Bottom);
        drop(term);
        self.write(bytes);
        true
    }

    /// The last `lines` lines, or the screen.
    pub fn text(&self, lines: Option<usize>) -> String {
        let term = self.term.lock();
        let screen = term.screen_lines();
        let back = lines.unwrap_or(screen).saturating_sub(screen).min(term.history_size());
        let text = term.bounds_to_string(
            Spot::new(Line(-(back as i32)), Column(0)),
            Spot::new(term.bottommost_line(), term.last_column()),
        );
        let text = text.trim_end();
        let all: Vec<&str> = text.lines().collect();
        all[all.len().saturating_sub(lines.unwrap_or(usize::MAX))..].join("\n")
    }

    pub fn selected(&self) -> Option<String> {
        self.term.lock().selection_to_string().filter(|t| !t.is_empty())
    }

    // ---- mouse ----------------------------------------------------------

    fn under(&self, at: Point<Pixels>) -> (Spot<usize>, Side) {
        let (bounds, cell, grid) = (self.bounds.get(), self.cell.get(), self.grid.get());
        let x = ((at.x - bounds.left() - px(PAD)) / cell.width).clamp(0., grid.columns as f32 - 0.01);
        let y = ((at.y - bounds.top() - px(PAD)) / cell.height).clamp(0., grid.lines as f32 - 0.01);
        let side = if x.fract() < 0.5 { Side::Left } else { Side::Right };
        (Spot::new(y as usize, Column(x as usize)), side)
    }

    fn report(&self, button: u8, at: Point<Pixels>, down: bool) {
        let (spot, _) = self.under(at);
        let end = if down { 'M' } else { 'm' };
        self.write(format!("\x1b[<{button};{};{}{end}", spot.column.0 + 1, spot.line + 1).into_bytes());
    }

    /// Programs such as tmux and vim can ask for the mouse. Shift keeps it.
    fn wants_mouse(&self, shift: bool) -> bool {
        let mode = *self.term.lock().mode();
        !shift && self.running() && mode.intersects(TermMode::MOUSE_MODE) && mode.contains(TermMode::SGR_MOUSE)
    }

    pub fn mouse_down(&self, at: Point<Pixels>, clicks: usize, shift: bool) {
        let theirs = self.wants_mouse(shift);
        self.pressed.set(Some(theirs));
        if theirs {
            return self.report(0, at, true);
        }
        let (spot, side) = self.under(at);
        let kind = match clicks {
            0 | 1 => SelectionType::Simple,
            2 => SelectionType::Semantic,
            _ => SelectionType::Lines,
        };
        let mut term = self.term.lock();
        let spot = viewport_to_point(term.grid().display_offset(), spot);
        term.selection = Some(Selection::new(kind, spot, side));
    }

    /// True if that changed what is drawn.
    pub fn mouse_move(&self, at: Point<Pixels>) -> bool {
        match self.pressed.get() {
            None => false,
            Some(true) => {
                if self.term.lock().mode().intersects(TermMode::MOUSE_DRAG | TermMode::MOUSE_MOTION) {
                    self.report(32, at, true);
                }
                false
            }
            Some(false) => {
                let (spot, side) = self.under(at);
                let mut term = self.term.lock();
                let spot = viewport_to_point(term.grid().display_offset(), spot);
                if let Some(selection) = &mut term.selection {
                    selection.update(spot, side);
                }
                true
            }
        }
    }

    pub fn mouse_up(&self, at: Point<Pixels>) {
        if self.pressed.take() == Some(true) {
            self.report(0, at, false);
        }
    }

    /// `by` is in points, positive towards older text.
    pub fn scroll(&self, by: Pixels, at: Point<Pixels>, shift: bool) {
        let total = self.scrolled.get() + by / self.cell.get().height;
        let lines = total.trunc() as i32;
        self.scrolled.set(total.fract());
        if lines == 0 {
            return;
        }
        let mode = *self.term.lock().mode();
        let times = lines.unsigned_abs().min(20) as usize;
        if self.wants_mouse(shift) {
            (0..times).for_each(|_| self.report(if lines > 0 { 64 } else { 65 }, at, true));
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            // A pager has no scrollback of ours; arrows move it.
            let arrow = if lines > 0 { "up" } else { "down" };
            let arrow = encode(&Keystroke { key: arrow.into(), ..Default::default() }, mode).unwrap_or_default();
            self.write(arrow.repeat(times));
        } else {
            self.term.lock().scroll_display(Scroll::Delta(lines));
        }
    }

    // ---- drawing --------------------------------------------------------

    fn fit(&self, bounds: Bounds<Pixels>, cell: Size<Pixels>) {
        self.bounds.set(bounds);
        self.cell.set(cell);
        let room = |length: Pixels, each: Pixels| ((length - px(PAD * 2.)) / each).floor().clamp(0., 1000.) as usize;
        let grid = Grid {
            columns: room(bounds.size.width, cell.width).max(2),
            lines: room(bounds.size.height, cell.height).max(1),
        };
        let now = self.grid.get();
        if (grid.columns, grid.lines) != (now.columns, now.lines) {
            self.grid.set(grid);
            self.term.lock().resize(grid);
            let _ = self.input.send(Msg::Resize(window_size(grid, cell)));
        }
    }
}

/// What a key sends. None for those with cmd, which are genie's.
fn encode(stroke: &Keystroke, mode: TermMode) -> Option<Vec<u8>> {
    let m = stroke.modifiers;
    if m.platform {
        return None;
    }
    // How xterm writes modifiers into the keys that have no character.
    let held = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.control as u8;
    let letter = |c: char| match held {
        1 if mode.contains(TermMode::APP_CURSOR) => format!("\x1bO{c}"),
        1 => format!("\x1b[{c}"),
        _ => format!("\x1b[1;{held}{c}"),
    };
    let tilde = |n: u8| if held == 1 { format!("\x1b[{n}~") } else { format!("\x1b[{n};{held}~") };
    let text = match stroke.key.as_str() {
        // A new line without sending, in programs that know the difference.
        "enter" if m.alt || m.shift => "\x1b\r".into(),
        "enter" => "\r".into(),
        "escape" => "\x1b".into(),
        "tab" if m.shift => "\x1b[Z".into(),
        "tab" => "\t".into(),
        "backspace" if m.alt => "\x1b\x7f".into(),
        "backspace" if m.control => "\x08".into(),
        "backspace" => "\x7f".into(),
        "space" if m.control => "\0".into(),
        "up" => letter('A'),
        "down" => letter('B'),
        // Word by word, as shells have it.
        "left" if held == 3 => "\x1bb".into(),
        "right" if held == 3 => "\x1bf".into(),
        "right" => letter('C'),
        "left" => letter('D'),
        "home" => letter('H'),
        "end" => letter('F'),
        "insert" => tilde(2),
        "delete" => tilde(3),
        "pageup" => tilde(5),
        "pagedown" => tilde(6),
        f if f.len() > 1 && f.starts_with('f') && f[1..].parse::<u8>().is_ok() => {
            match f[1..].parse::<usize>().unwrap() {
                n @ 1..=4 => {
                    let c = ['P', 'Q', 'R', 'S'][n - 1];
                    if held == 1 { format!("\x1bO{c}") } else { format!("\x1b[1;{held}{c}") }
                }
                n @ 5..=12 => tilde([15, 17, 18, 19, 20, 21, 23, 24][n - 5]),
                _ => return None,
            }
        }
        key if m.control => {
            let mut chars = key.chars();
            let (Some(c), None) = (chars.next(), chars.next()) else { return None };
            let code = match c.to_ascii_lowercase() {
                c @ 'a'..='z' => c as u8 & 0x1f,
                '@' | '2' => 0,
                '[' | '3' => 27,
                '\\' | '4' => 28,
                ']' | '5' => 29,
                '^' | '6' => 30,
                '_' | '-' | '/' | '7' => 31,
                '?' | '8' => 127,
                _ => return None,
            };
            let code = code as char;
            if m.alt { format!("\x1b{code}") } else { code.into() }
        }
        // Option is meta, as programs in a terminal expect.
        key if m.alt && key.chars().count() == 1 && key.is_ascii() => {
            format!("\x1b{}", if m.shift { key.to_uppercase() } else { key.into() })
        }
        "space" => " ".into(),
        _ => stroke.key_char.clone()?,
    };
    Some(text.into_bytes())
}

/// The sixteen colours programs pick from, in the same family as the rest.
const BASE: [u32; 16] = [
    0x090618, 0xC34043, 0x76946A, 0xC0A36E, 0x7E9CD8, 0x957FB8, 0x6A9589, 0xC8C093, //
    0x727169, 0xE82424, 0x98BB6C, 0xE6C384, 0x7FB4CA, 0x938AA9, 0x7AA89F, 0xDCD7BA,
];

/// A colour by its number in the terminal's table. `color` is only used for
/// those given in full.
fn resolve(color: Color, index: usize, changed: &Colors) -> Rgba {
    let full = |c: Rgb| rgb(u32::from_be_bytes([0, c.r, c.g, c.b]));
    if let Color::Spec(c) = color {
        return full(c);
    }
    if index < alacritty_terminal::term::color::COUNT && let Some(c) = changed[index] {
        return full(c);
    }
    match index {
        0..16 => rgb(BASE[index]),
        16..232 => {
            let step = |n: usize| if n == 0 { 0 } else { 55 + 40 * n as u32 };
            let n = index - 16;
            rgb(step(n / 36) << 16 | step(n / 6 % 6) << 8 | step(n % 6))
        }
        232..256 => rgb((8 + 10 * (index as u32 - 232)) * 0x010101),
        i if i == NamedColor::Background as usize => theme::bg_dark(),
        i if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) => {
            theme::tint(rgb(BASE[i - NamedColor::DimBlack as usize]), 0.66)
        }
        i if i == NamedColor::DimForeground as usize => theme::tint(theme::fg(), 0.66),
        _ => theme::fg(),
    }
}

fn color(color: Color, changed: &Colors) -> Rgba {
    let index = match color {
        Color::Named(name) => name as usize,
        Color::Indexed(index) => index as usize,
        Color::Spec(_) => 0,
    };
    resolve(color, index, changed)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Look {
    color: Rgba,
    flags: Flags,
}

const DRAWN_FLAGS: Flags = Flags::BOLD.union(Flags::ITALIC).union(Flags::ALL_UNDERLINES).union(Flags::STRIKEOUT);

/// Text in one look, starting at a cell.
struct Piece {
    line: usize,
    column: usize,
    /// The column after it.
    end: usize,
    text: String,
    look: Look,
}

struct Wash {
    line: usize,
    columns: std::ops::Range<usize>,
    color: Rgba,
}

/// What is on screen, copied out so that the program is not kept waiting
/// while it is drawn.
struct Picture {
    pieces: Vec<Piece>,
    washes: Vec<Wash>,
    cursor: Option<(Spot<usize>, CursorShape, bool)>,
}

fn picture<T: EventListener>(term: &Term<T>, typing: bool) -> Picture {
    let content = term.renderable_content();
    let offset = content.display_offset;
    let cursor = point_to_viewport(offset, content.cursor.point)
        .filter(|spot| spot.line < term.screen_lines() && content.cursor.shape != CursorShape::Hidden);
    let mut out = Picture { pieces: vec![], washes: vec![], cursor: None };
    for cell in content.display_iter {
        let Some(spot) = point_to_viewport(offset, cell.point) else { continue };
        let (line, column) = (spot.line, spot.column.0);
        let flags = cell.flags;
        if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
            continue;
        }
        let wide = flags.contains(Flags::WIDE_CHAR);
        let end = column + 1 + wide as usize;
        let (mut front, mut back) = (color(cell.fg, content.colors), color(cell.bg, content.colors));
        let mut plain = cell.bg == Color::Named(NamedColor::Background);
        if flags.contains(Flags::INVERSE) {
            (front, back, plain) = (back, front, false);
        }
        if flags.contains(Flags::DIM) {
            front = theme::tint(front, 0.66);
        }
        if content.selection.is_some_and(|s| s.contains(cell.point)) {
            (back, plain) = (theme::select_border(), false);
        }
        if cursor == Some(spot) {
            out.cursor = Some((spot, content.cursor.shape, wide));
            if typing && content.cursor.shape == CursorShape::Block {
                (front, back, plain) = (theme::bg_dark(), theme::fg(), false);
            }
        }
        if !plain {
            match out.washes.last_mut() {
                Some(w) if w.line == line && w.columns.end == column && w.color == back => w.columns.end = end,
                _ => out.washes.push(Wash { line, columns: column..end, color: back }),
            }
        }
        let look = Look { color: front, flags: flags & DRAWN_FLAGS };
        let lined = look.flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
        if flags.contains(Flags::HIDDEN) || matches!(cell.c, ' ' | '\t') && !lined {
            continue;
        }
        let c = if cell.c == '\t' { ' ' } else { cell.c };
        // Only plain letters are sure to be one cell wide in any font; place
        // everything else by itself, so that nothing drifts out of line.
        let joins = c.is_ascii();
        match out.pieces.last_mut() {
            Some(p) if joins && p.line == line && p.end == column && p.look == look && p.text.is_ascii() => {
                p.text.push(c);
                p.end = end;
            }
            _ => {
                let mut text = String::from(c);
                text.extend(cell.zerowidth().into_iter().flatten());
                out.pieces.push(Piece { line, column, end, text, look });
            }
        }
    }
    out
}

/// The element: fills whatever space it is given.
pub struct Screen {
    pub terminal: Rc<Terminal>,
    /// Keys go to it.
    pub typing: bool,
    /// As tall as this many lines, rather than as the space it is given.
    pub rows: Option<u16>,
}

pub struct Ready {
    cell: Size<Pixels>,
    lines: Vec<(Point<Pixels>, ShapedLine)>,
    picture: Picture,
}

fn mono() -> Font {
    font(theme::MONO_FONT)
}

/// The size of a character. Lines touch, so that drawn boxes join up.
fn cell_size(window: &Window) -> (Pixels, Size<Pixels>) {
    let text = window.text_system();
    let font_size = theme::sz(FONT_SIZE).to_pixels(window.rem_size());
    let id = text.resolve_font(&mono());
    let width = text.advance(id, font_size, 'm').map_or(font_size * 0.6, |a| a.width);
    let height = text.ascent(id, font_size).abs() + text.descent(id, font_size).abs();
    (font_size, size(width.max(px(1.)), height.ceil().max(px(1.))))
}

/// The height that shows this many lines.
fn height_of(lines: u16, window: &Window) -> Pixels {
    cell_size(window).1.height * lines as f32 + px(PAD * 2.)
}

impl IntoElement for Screen {
    type Element = Self;

    fn into_element(self) -> Self {
        self
    }
}

impl Element for Screen {
    type RequestLayoutState = ();
    type PrepaintState = Ready;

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
        let mut style = Style::default();
        let height = self.rows.map(|rows| height_of(rows, window));
        style.size = size(relative(1.).into(), height.map_or(relative(1.).into(), |h| h.into()));
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        _: &mut App,
    ) -> Ready {
        let (font_size, cell) = cell_size(window);
        self.terminal.fit(bounds, cell);
        let picture = picture(&self.terminal.term.lock(), self.typing && self.terminal.running());
        let lines = picture
            .pieces
            .iter()
            .map(|piece| {
                let Look { color, flags } = piece.look;
                let run = TextRun {
                    len: piece.text.len(),
                    font: Font {
                        weight: if flags.contains(Flags::BOLD) { FontWeight::BOLD } else { FontWeight::NORMAL },
                        style: if flags.contains(Flags::ITALIC) { FontStyle::Italic } else { FontStyle::Normal },
                        ..mono()
                    },
                    color: color.into(),
                    background_color: None,
                    underline: flags.intersects(Flags::ALL_UNDERLINES).then(|| UnderlineStyle {
                        thickness: px(1.),
                        color: Some(color.into()),
                        wavy: flags.contains(Flags::UNDERCURL),
                    }),
                    strikethrough: flags
                        .contains(Flags::STRIKEOUT)
                        .then(|| StrikethroughStyle { thickness: px(1.), color: Some(color.into()) }),
                };
                let text = SharedString::from(piece.text.clone());
                let at = corner(bounds, cell, piece.line, piece.column);
                (at, window.text_system().shape_line(text, font_size, &[run], None))
            })
            .collect();
        Ready { cell, lines, picture }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        ready: &mut Ready,
        window: &mut Window,
        cx: &mut App,
    ) {
        let cell = ready.cell;
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for wash in &ready.picture.washes {
                let at = corner(bounds, cell, wash.line, wash.columns.start);
                let width = cell.width * wash.columns.len() as f32;
                window.paint_quad(fill(Bounds::new(at, size(width, cell.height)), wash.color));
            }
            for (at, line) in &ready.lines {
                let _ = line.paint(*at, cell.height, window, cx);
            }
            if let Some((spot, shape, wide)) = ready.picture.cursor.filter(|_| self.terminal.running()) {
                let at = corner(bounds, cell, spot.line, spot.column.0);
                let width = cell.width * if wide { 2. } else { 1. };
                let whole = Bounds::new(at, size(width, cell.height));
                match shape {
                    _ if !self.typing => {
                        window.paint_quad(outline(whole, theme::muted(), gpui::BorderStyle::Solid))
                    }
                    CursorShape::Beam => {
                        window.paint_quad(fill(Bounds::new(at, size(px(2.), cell.height)), theme::fg()))
                    }
                    CursorShape::Underline => {
                        let at = at + point(px(0.), cell.height - px(2.));
                        window.paint_quad(fill(Bounds::new(at, size(width, px(2.))), theme::fg()))
                    }
                    _ => {} // a block is part of the text
                }
            }
        });
    }
}

fn corner(bounds: Bounds<Pixels>, cell: Size<Pixels>, line: usize, column: usize) -> Point<Pixels> {
    bounds.origin + point(px(PAD) + cell.width * column as f32, px(PAD) + cell.height * line as f32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{event::VoidListener, vte::ansi::Processor};

    fn screen(output: &str) -> Term<VoidListener> {
        let mut term = Term::new(Config::default(), &Grid { columns: 20, lines: 4 }, VoidListener);
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(&mut term, output.as_bytes());
        term
    }

    #[test]
    fn output_becomes_text_in_its_colours() {
        let term = screen("hi \x1b[1;31mred\x1b[0m ─漢x\r\n\x1b[7minv\x1b[0m \x1b[38;2;1;2;3mz\x1b[48;5;21m  \x1b[0m");
        let p = picture(&term, true);
        let pieces: Vec<_> = p.pieces.iter().map(|p| (p.line, p.column, p.text.as_str())).collect();
        assert_eq!(pieces, [
            (0, 0, "hi"), (0, 3, "red"), (0, 7, "─"), (0, 8, "漢"), (0, 10, "x"), // after a wide one
            (1, 0, "inv"), (1, 4, "z"),
        ]);
        assert_eq!(p.pieces[1].look, Look { color: rgb(BASE[1]), flags: Flags::BOLD });
        assert_eq!(p.pieces[5].look.color, theme::bg_dark(), "inverse");
        assert_eq!(p.pieces[6].look.color, rgb(0x010203));
        let washes: Vec<_> = p.washes.iter().map(|w| (w.line, w.columns.clone(), w.color)).collect();
        assert_eq!(washes, [(1, 0..3, theme::fg()), (1, 5..7, rgb(0x0000FF)), (1, 7..8, theme::fg())]);
        assert!(picture(&screen("\x1b[?25l"), true).cursor.is_none(), "hidden cursor");
    }

    #[test]
    fn keys_are_sent_as_programs_expect() {
        let sent = |key: &str, mode| encode(&Keystroke::parse(key).unwrap(), mode).map(|b| String::from_utf8(b).unwrap());
        let none = TermMode::NONE;
        for (key, expected) in [
            ("ctrl-c", "\x03"), ("ctrl-[", "\x1b"), ("escape", "\x1b"), ("enter", "\r"), ("shift-tab", "\x1b[Z"),
            ("up", "\x1b[A"), ("ctrl-right", "\x1b[1;5C"), ("alt-left", "\x1bb"), ("alt-b", "\x1bb"),
            ("delete", "\x1b[3~"), ("f1", "\x1bOP"), ("f5", "\x1b[15~"), ("backspace", "\x7f"), ("ctrl-space", "\0"),
        ] {
            assert_eq!(sent(key, none).as_deref(), Some(expected), "{key}");
        }
        assert_eq!(sent("up", TermMode::APP_CURSOR).as_deref(), Some("\x1bOA"));
        assert_eq!(sent("cmd-c", none), None);
        let typed = Keystroke { key: "e".into(), key_char: Some("é".into()), ..Default::default() };
        assert_eq!(encode(&typed, none).unwrap(), "é".as_bytes());
    }
}
