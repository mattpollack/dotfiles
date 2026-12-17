//! The window: a prompt that is always there, and under it either the
//! conversation or the active extension. The prompt, the footer and the
//! approval bar are drawn here and are out of reach of extensions.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    process::Stdio,
    rc::Rc,
    time::{Duration, Instant, SystemTime},
};

use gpui::{
    Animation, AnimationExt, AnyElement, App, ClipboardItem, Context, Entity, Focusable, KeyBinding, Rgba, ScrollHandle,
    ScrollStrategy, SharedString, Task, UniformListScrollHandle, Window, actions, canvas,
    div, img, prelude::*, px, size, uniform_list,
};
use smol::io::AsyncReadExt;

use crate::{
    approvals::Approvals,
    claude::{self, Claude, Event},
    control,
    host::{self, Effect, Extension, Job, Place, Run, Submit, Origin},
    input::{InputEvent, TextInput},
    icons,
    layout::{Height, Layout},
    motion::{self, Slide},
    markdown::{self, Block, Drawn},
    node::{Click, Icon, Item, Node},
    panel, paths, system, terminal, theme,
};

#[path = "platform.rs"]
mod platform;
#[path = "draw.rs"]
mod draw;
#[path = "words.rs"]
mod words;
#[path = "shell.rs"]
mod shell;
#[path = "terminals.rs"]
mod terminals;
use shell::Shell;
use terminals::Terminals;
use words::Words;
pub use platform::key_problems;
use platform::{Does, Peek, Platform};

actions!(genie, [Quit, Stop, NewChat, Actions, HoldLayout, TypeInTerminal]);

pub const WIDTH: f32 = 760.;
/// The conversation's usual width, which is what search.lua asks for too, so
/// that going between them does not resize the window.
pub const CHAT_WIDTH: f32 = 1100.;
/// Window height with results showing. Without any it fits the input.
pub const HEIGHT: f32 = 480.;
/// What surrounds a drawing in the conversation, in width.
const CHAT_INSET: f32 = 80.;
/// How wide the window gets to fit a table, unasked.
const WIDEST_TABLE: f32 = 1200.;
/// The height of a row in a list.
const ROW: f32 = 34.;
const MAX_OUTPUT: usize = 4 * 1024 * 1024;

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-.", Stop, None),
        KeyBinding::new("cmd-n", NewChat, None),
        KeyBinding::new("cmd-k", Actions, None),
        KeyBinding::new("cmd-shift-l", HoldLayout, None),
        KeyBinding::new("cmd-t", TypeInTerminal, None),
    ]);
}

#[derive(Clone, Copy, PartialEq)]
enum Role {
    User,
    Claude,
    Activity,
    Error,
    /// A shell command the person ran, and then what it printed.
    Command,
    Output,
    /// An extension drawn in the conversation; the text is its name.
    View,
}

struct Message {
    role: Role,
    text: String,
    /// How many times in a row, for repeated activity.
    times: usize,
    /// Ties output to its command; 0 for everything else.
    id: u64,
    /// The text of a reply from Claude, parsed.
    blocks: Vec<Block>,
}

/// A command waiting for the user's decision.
struct Pending {
    extension: String,
    source: String,
    run: Run,
}

type Stamp = (SystemTime, u64);

/// What the app keeps for one extension's widget.
#[derive(Default)]
struct WidgetState {
    /// The last view that worked.
    view: Option<Rc<Node>>,
    fault: Option<String>,
    refreshed: Option<Instant>,
    /// For the list of one above the input.
    scroll: ScrollHandle,
}

/// The most rows drawn of a list that is not the main one.
const SHORT_LIST: usize = 12;

/// Where a tree of elements is being drawn, and for whom.
struct Scope<'a> {
    owner: &'a str,
    /// In a widget: one row, small type.
    compact: bool,
    /// In the conversation, which does the scrolling.
    inline: bool,
    /// Above the input: a list scrolls by itself, so what is around it stays.
    pinned: bool,
    /// What moves in here glides, and what is new fades in.
    moves: bool,
    /// Roughly how wide, for deciding which labels fit.
    width: f32,
    next_id: usize,
}

impl<'a> Scope<'a> {
    fn new(owner: &'a str) -> Self {
        Scope { owner, compact: false, inline: false, pinned: false, moves: false, width: WIDTH - 60., next_id: 0 }
    }
}

/// Whether a list can scroll by itself here: only rows and columns around it
/// pass on how much room there is.
fn can_pin(node: &Node) -> bool {
    match node {
        Node::List { .. } => true,
        Node::Stack { children, .. } => children.iter().any(can_pin),
        _ => false,
    }
}

fn hidden_widgets_file() -> std::path::PathBuf {
    paths::state().join("hidden-widgets.json")
}

/// Exists while the person wants layout requests ignored.
fn hold_layout_file() -> std::path::PathBuf {
    paths::state().join("hold-layout")
}

/// A view that another was opened over, as it was left.
struct Behind {
    name: String,
    ai: bool,
    text: String,
    selected: usize,
}

/// What the window's frame is worked out from.
type Arranged = (Layout, f32, f32);

pub struct Genie {
    /// Views under the open one, most recent last. Escape goes back to them.
    behind: Vec<Behind>,
    /// What the view in front asked for.
    view_layout: Layout,
    /// What the conversation's latest drawing asked for.
    chat_layout: Layout,
    hold_layout: bool,
    /// How the window was last arranged.
    placed: Rc<RefCell<Option<Slide<Arranged>>>>,
    input: Entity<TextInput>,
    /// Mirror of the input's text, for deciding what to draw.
    text: String,
    claude: Claude,
    messages: Vec<Message>,
    /// Runs of steps the person opened, by the index of their first message.
    unfolded: BTreeSet<usize>,
    busy: bool,
    /// Show the latest exchange under the open extension.
    reply: bool,
    chat_scroll: ScrollHandle,
    list_scroll: UniformListScrollHandle,

    extensions: BTreeMap<String, Extension>,
    broken: BTreeMap<String, String>,
    stamps: BTreeMap<String, Stamp>,
    modules: Vec<(String, Stamp)>,
    /// The home text mode shown when no extension is open.
    home: String,
    /// The extension opened on top of home.
    active: Option<String>,
    /// Whether typing goes to Claude rather than to the extension in front.
    ai: bool,
    /// `ai` as it was at home, restored when leaving an extension.
    home_ai: bool,
    /// The front extension's last good view.
    view: Option<Rc<Node>>,
    /// Why the active extension's latest handler or view failed.
    fault: Option<String>,
    selected: usize,
    /// The row the arrow keys are on in a list above the input: whose, and its id.
    picked: Option<(String, String)>,

    widgets: BTreeMap<String, WidgetState>,
    /// Widgets the user turned off, by extension name.
    hidden_widgets: BTreeSet<String>,
    widget_menu: bool,
    platform: Platform,
    shell: Shell,
    terminals: Terminals,
    /// Whether the panel is on screen.
    visible: bool,
    /// Nothing has been sent to Claude since launch.
    first_prompt: bool,
    /// Claude has had its one chance to correct a drawing this turn.
    redrawn: bool,
    /// Files changed while Claude was not working, so not by Claude.
    changed_outside: BTreeSet<String>,
    /// No animation: macOS is set to reduce motion.
    still: bool,

    approvals: Approvals,
    pending: VecDeque<Pending>,
    /// Commands with a `latest` key, so that a newer one can cancel them.
    running: HashMap<(String, String), Task<()>>,
    notice: Option<String>,
    was_active: bool,
}

impl Genie {
    pub fn new(notice: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(TextInput::new);
        cx.subscribe_in(&input, window, |this, _, event, window, cx| match event {
            InputEvent::Changed(text) => this.changed(text.clone(), cx),
            InputEvent::Submit(text) => this.submit(text.clone(), window, cx),
            InputEvent::ForceSubmit(text) => this.ask(text.clone(), cx),
            InputEvent::Nav(by) => this.navigate(*by, cx),
            InputEvent::Turn(by) => this.turn(*by, cx),
            InputEvent::ToggleMode => this.toggle_mode(cx),
            InputEvent::Cancel => this.back(cx),
        })
        .detach();
        window.focus(&input.focus_handle(cx));

        // Like any launcher, get out of the way when focus moves elsewhere.
        cx.observe_window_activation(window, |this, window, cx| {
            let active = window.is_window_active();
            if this.was_active && !active && std::env::var_os("GENIE_PIN").is_none() {
                panel::hide_if_unfocused(cx);
            }
            this.was_active = active;
            this.input.update(cx, |input, cx| input.set_active(active, cx));
            window.focus(&this.input.focus_handle(cx));
        })
        .detach();

        let (claude, events, run) = Claude::new();
        cx.background_executor().spawn(run).detach();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this.update(cx, |this, cx| this.claude_event(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(300)).await;
                let tick = this.update(cx, |this, cx| {
                    this.scan(cx);
                    this.tick(panel::is_visible(), Instant::now(), cx);
                });
                if tick.is_err() {
                    break;
                }
            }
        })
        .detach();

        let mut this = Genie {
            input,
            text: String::new(),
            claude,
            messages: vec![],
            unfolded: BTreeSet::new(),
            behind: vec![],
            view_layout: Layout::default(),
            chat_layout: Layout::default(),
            hold_layout: hold_layout_file().exists(),
            placed: Default::default(),
            busy: false,
            reply: false,
            chat_scroll: ScrollHandle::new(),
            list_scroll: UniformListScrollHandle::new(),
            extensions: BTreeMap::new(),
            broken: BTreeMap::new(),
            stamps: BTreeMap::new(),
            modules: modules_stamp(),
            home: "search".into(),
            active: None,
            ai: false,
            home_ai: false,
            view: None,
            fault: None,
            selected: 0,
            picked: None,
            widgets: BTreeMap::new(),
            hidden_widgets: std::fs::read(hidden_widgets_file())
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default(),
            widget_menu: false,
            platform: Platform::default(),
            shell: Shell::default(),
            terminals: Terminals::new(cx),
            visible: true,
            first_prompt: true,
            redrawn: false,
            changed_outside: BTreeSet::new(),
            // Tests that are about movement turn it on.
            still: cfg!(test) || system::reduce_motion(),
            approvals: Approvals::load(),
            pending: VecDeque::new(),
            running: HashMap::new(),
            notice,
            was_active: false,
        };
        match control::serve() {
            Ok(requests) => Self::listen(requests, cx),
            Err(error) => this.notice = Some(this.notice.take().map_or(error.clone(), |n| n + "\n" + &error)),
        }
        this.scan(cx);
        this.show_front(true, cx);
        this
    }

    // ---- extensions -----------------------------------------------------

    /// Load what changed on disk. A version that fails to load never
    /// replaces one that works.
    fn scan(&mut self, cx: &mut Context<Self>) {
        let mut found = BTreeMap::new();
        let modules = modules_stamp();
        if modules != self.modules {
            self.modules = modules;
            // Anything that uses a module is out of date.
            for (name, stamp) in &mut self.stamps {
                if self.broken.contains_key(name)
                    || self.extensions.get(name).is_some_and(|e| e.uses_modules)
                {
                    *stamp = (SystemTime::UNIX_EPOCH, u64::MAX); // matches no file
                }
            }
        }
        for entry in std::fs::read_dir(paths::extensions()).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "lua") {
                continue;
            }
            let (Some(name), Ok(meta)) = (path.file_stem().and_then(|s| s.to_str()), entry.metadata())
            else {
                continue;
            };
            let stamp = (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len());
            found.insert(name.to_string(), (stamp, path));
        }
        let gone: Vec<_> = self.stamps.keys().filter(|n| !found.contains_key(*n)).cloned().collect();
        for name in &gone {
            self.stamps.remove(name);
            self.broken.remove(name);
            self.extensions.remove(name);
            self.widgets.remove(name);
            terminal::stop_all(name);
            self.reset(name);
            if self.active.as_ref() == Some(name) {
                self.deactivate(cx);
            } else if self.home == *name {
                self.show_front(true, cx);
            }
        }
        let mut changed = !gone.is_empty();
        for (name, (stamp, path)) in found {
            if self.stamps.get(&name) == Some(&stamp) {
                continue;
            }
            self.stamps.insert(name.clone(), stamp);
            changed = true;
            if !self.busy && !self.first_prompt {
                self.changed_outside.insert(format!("{name}.lua"));
            }
            let carried = match self.extensions.get(&name) {
                Some(old) => old.state(),
                None => platform::load_saved(&name),
            };
            let loaded = std::fs::read_to_string(&path)
                .map_err(|e| e.to_string())
                .and_then(|source| Extension::load_with(&name, &source, carried, &platform::database(&name)));
            match loaded {
                Ok(extension) => {
                    self.broken.remove(&name);
                    // Commands from the old version must not run for the new.
                    self.pending.retain(|p| p.extension != name);
                    self.running.retain(|(owner, _), _| *owner != name);
                    let opens = extension.has_view && !extension.is_mode;
                    let inline = extension.inline;
                    let has_view = extension.has_view;
                    self.extensions.insert(name.clone(), extension);
                    self.widgets.remove(&name);
                    self.reset(&name);
                    self.draw_widget(&name);
                    if self.active.as_ref() == Some(&name) && !has_view {
                        self.deactivate(cx);
                    } else if self.front().as_ref() == Some(&name) {
                        self.show_front(false, cx);
                    } else if self.messages.iter().any(|m| m.role == Role::View && m.text == name)
                        || (self.busy && opens && inline)
                    {
                        let _ = self.show_inline(&name);
                    } else if self.busy && opens {
                        // Claude just built it: show it, but leave the
                        // conversation and any half-typed text alone.
                        self.open(&name, true, cx);
                    }
                }
                Err(error) => {
                    self.broken.insert(name, error);
                }
            }
            cx.notify();
        }
        if changed {
            self.extensions_changed();
            host::set_installed(
                self.extensions
                    .iter()
                    .filter(|(_, e)| e.has_view)
                    .map(|(n, e)| (n.clone(), e.title.clone()))
                    .collect(),
            );
        }
    }

    fn activate(&mut self, name: &str, cx: &mut Context<Self>) {
        self.open(name, false, cx);
    }

    fn open(&mut self, name: &str, keep_typing: bool, cx: &mut Context<Self>) {
        let Some(extension) = self.extensions.get(name) else { return };
        if !extension.has_view {
            return; // only a widget: there is nothing to open
        }
        let takes_text = extension.takes_text();
        if self.active.is_none() {
            self.home_ai = self.ai;
        }
        if extension.is_mode {
            self.active = None;
            self.behind.clear();
            self.home = name.to_string();
        } else if let Some(left) = self.active.replace(name.to_string())
            && left != name
        {
            self.behind.push(Behind {
                name: left,
                ai: self.ai,
                text: if keep_typing { String::new() } else { self.text.clone() },
                selected: self.selected,
            });
            // Opening something already underneath goes back to it, so
            // two views opening each other do not pile up.
            if let Some(at) = self.behind.iter().position(|b| b.name == name) {
                self.behind.truncate(at);
            }
        }
        if !keep_typing {
            self.ai = !takes_text;
            self.set_text("", cx);
            self.reply = false;
        }
        self.show_front(true, cx);
    }

    fn deactivate(&mut self, cx: &mut Context<Self>) {
        while let Some(behind) = self.behind.pop() {
            if self.extensions.get(&behind.name).is_some_and(|e| e.has_view) {
                self.active = Some(behind.name);
                self.ai = behind.ai;
                self.reply = false;
                self.set_text(&behind.text, cx);
                self.show_front(false, cx);
                self.selected = behind.selected;
                return self.refresh(cx);
            }
        }
        if self.active.take().is_some() {
            self.ai = self.home_ai;
        }
        self.set_text("", cx);
        self.show_front(true, cx);
    }

    // ---- modes ----------------------------------------------------------

    /// The extension on screen: an open one, else home's text mode.
    fn front(&self) -> Option<String> {
        let name = match &self.active {
            Some(name) => name,
            None if self.ai => return None,
            None => &self.home,
        };
        self.extensions.contains_key(name).then(|| name.clone())
    }

    fn current(&self) -> Option<&Extension> {
        self.extensions.get(&self.front()?)
    }

    /// Typing goes to Claude when asked to, and whenever nothing else wants it.
    fn typing_to_claude(&self) -> bool {
        self.ai || self.current().is_none_or(|e| !e.takes_text())
    }

    /// The front extension changed: redraw it and give it the current text.
    fn show_front(&mut self, opened: bool, cx: &mut Context<Self>) {
        self.view = None;
        self.fault = None;
        self.sync_placeholder(cx);
        if opened {
            self.with_active(cx, |e| e.opened());
        }
        if self.typing_to_claude() {
            self.refresh(cx);
        } else {
            self.send_text(cx);
        }
        cx.notify();
    }

    fn send_text(&mut self, cx: &mut Context<Self>) {
        // Nor do extensions see a shell command being typed.
        let private = self.palette().is_some() || self.typed_command().is_some();
        if !self.typing_to_claude() && !private {
            let text = self.text.clone();
            self.with_active(cx, |e| e.changed(&text));
        }
    }

    /// With an extension open: its own text handling, or Claude. At home:
    /// each text mode in turn, then Claude. The text typed so far is kept.
    fn toggle_mode(&mut self, cx: &mut Context<Self>) {
        self.selected = 0;
        if self.active.is_some() {
            self.ai = !self.typing_to_claude();
            self.show_front(false, cx);
            return;
        }
        let modes: Vec<_> =
            self.extensions.iter().filter(|(_, e)| e.is_mode).map(|(n, _)| n.clone()).collect();
        if self.typing_to_claude() {
            let first = modes.iter().find(|n| *n == "search").or(modes.first());
            if let Some(first) = first {
                self.home = first.clone();
                self.ai = false;
            }
        } else {
            // Search comes first in the cycle, then the rest by name.
            let rest: Vec<_> = modes.iter().filter(|n| *n != "search").collect();
            let next = match rest.iter().position(|n| **n == self.home) {
                Some(at) => rest.get(at + 1),
                None => rest.first(),
            };
            match next {
                Some(name) => self.home = name.to_string(),
                None => self.ai = true,
            }
        }
        self.show_front(true, cx);
    }

    /// Run something in the active extension, then apply its effects and
    /// redraw it. None means there is none, or that it failed.
    fn with_active<R>(
        &mut self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&Extension) -> Result<R, String>,
    ) -> Option<R> {
        let name = self.front()?;
        self.with(&name, cx, f)
    }

    fn with<R>(
        &mut self,
        name: &str,
        cx: &mut Context<Self>,
        f: impl FnOnce(&Extension) -> Result<R, String>,
    ) -> Option<R> {
        let extension = self.extensions.get(name)?;
        let result = f(extension);
        let effects = extension.take_effects();
        let in_front = self.front().as_deref() == Some(name);
        let value = match result {
            Ok(value) => {
                if in_front {
                    self.fault = None;
                }
                Some(value)
            }
            Err(error) => {
                match self.widgets.get_mut(name) {
                    Some(widget) if !in_front => widget.fault = Some(error),
                    _ => self.fault = Some(format!("{name}.lua: {error}")),
                }
                None
            }
        };
        if value.is_some() {
            for effect in effects {
                self.apply(name, effect, cx);
            }
            self.after(name);
            self.refresh(cx);
            self.draw_widget(name);
        }
        cx.notify();
        value
    }

    // ---- widgets --------------------------------------------------------

    /// Redraw an extension's widget from its state, if it has one.
    fn draw_widget(&mut self, name: &str) {
        let Some(extension) = self.extensions.get(name) else { return };
        if extension.widget.is_none() {
            return;
        }
        let result = extension.widget_view();
        let widget = self.widgets.entry(name.to_string()).or_default();
        match result {
            Ok(view) => {
                widget.view = view.map(Rc::new);
                widget.fault = None;
            }
            Err(error) => widget.fault = Some(error),
        }
    }

    /// Run the refreshes that are due. Without `every`, that is just once.
    fn refresh_widgets(&mut self, now: Instant, cx: &mut Context<Self>) {
        let due: Vec<String> = self
            .widgets
            .iter()
            .filter(|(name, state)| {
                let every = self.extensions.get(*name).and_then(|e| e.widget.as_ref()?.every);
                let due = match (state.refreshed, every) {
                    (None, _) => true,
                    (Some(at), Some(every)) => now.duration_since(at) >= every,
                    (Some(_), None) => false,
                };
                due && (self.visible || self.outlives_panel(name))
                    && !self.platform.declined.contains(*name)
                    && !self.hidden_widgets.contains(*name)
                    && !self.pending.iter().any(|p| p.extension == **name)
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in due {
            let every = self.extensions.get(&name).and_then(|e| e.widget.as_ref()?.every);
            if let Some(widget) = self.widgets.get_mut(&name) {
                // Count from when it was due, so a clock does not skip
                // seconds, unless it is far behind from being hidden.
                widget.refreshed = match (widget.refreshed, every) {
                    (Some(at), Some(every)) if now < at + every * 2 => Some(at + every),
                    _ => Some(now),
                };
            }
            self.with(&name, cx, |e| e.refresh_widget());
        }
    }

    fn outlives_panel(&self, name: &str) -> bool {
        let widget = self.extensions.get(name).and_then(|e| e.widget.as_ref());
        widget.is_some_and(|w| w.place.outlives_panel())
    }

    fn toggle_widget(&mut self, name: &str, cx: &mut Context<Self>) {
        if !self.hidden_widgets.remove(name) {
            self.hidden_widgets.insert(name.to_string());
        }
        let saved = serde_json::to_vec(&self.hidden_widgets)
            .map_err(std::io::Error::other)
            .and_then(|json| std::fs::write(hidden_widgets_file(), json));
        if let Err(error) = saved {
            self.notice = Some(format!("Could not save which widgets are hidden: {error}"));
        }
        cx.notify();
    }

    /// How much taller the window gets to make room for widgets above the input.
    fn top_room(&self) -> f32 {
        self.widgets
            .iter()
            .filter(|(name, state)| {
                !self.hidden_widgets.contains(*name)
                    && (state.fault.is_some() || state.view.as_ref().is_some_and(|v| !v.is_blank()))
            })
            .filter_map(|(name, _)| self.extensions.get(name)?.widget.as_ref())
            .filter(|w| w.place == Place::Top)
            .map(|w| w.height)
            .fold(0., f32::max)
    }

    fn draw_widgets(&self, place: Place, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut drawn = vec![];
        for (i, (name, state)) in self.widgets.iter().enumerate() {
            let Some(extension) = self.extensions.get(name) else { continue };
            if extension.widget.as_ref().is_none_or(|w| w.place != place)
                || self.hidden_widgets.contains(name)
            {
                continue;
            }
            let content = match (&state.fault, &state.view) {
                (Some(_), _) => div()
                    .text_color(theme::red())
                    .whitespace_nowrap()
                    .child(format!("⚠ {}", extension.title))
                    .into_any_element(),
                (None, Some(view)) if !view.is_blank() => {
                    let top = place == Place::Top;
                    let mut scope = Scope { compact: !top, inline: top, pinned: top && can_pin(view), ..Scope::new(name) };
                    self.draw_tree(view, &mut scope, cx)
                }
                _ => continue,
            };
            let (height, width) = match place {
                Place::Bar => (26., 260.),
                Place::Footer => (18., 160.),
                Place::Top => {
                    let height = extension.widget.as_ref().map_or(0., |w| w.height);
                    let listing = state.view.as_ref().is_some_and(|v| can_pin(v));
                    drawn.push(
                        div()
                            .id(("widget", i))
                            .flex_none()
                            .max_h(theme::sz(height))
                            .map(|d| match listing {
                                true => d.flex().flex_col().overflow_hidden(),
                                false => d.overflow_y_scroll(),
                            })
                            .px_4()
                            .py_2()
                            .border_b_1()
                            .border_color(theme::border())
                            .text_size(theme::sz(13.))
                            .child(content)
                            .into_any_element(),
                    );
                    continue;
                }
                Place::Float | Place::MenuBar => continue,
            };
            // The id keeps the buttons of different widgets apart.
            drawn.push(
                div()
                    .id(("widget", i))
                    .flex_none()
                    .h(theme::sz(height))
                    .max_w(theme::sz(width))
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .child(content)
                    .into_any_element(),
            );
        }
        drawn
    }

    /// Turn widgets on and off. Drawn here, so no widget can interfere.
    fn draw_widget_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.widget_menu || self.widgets.is_empty() {
            return None;
        }
        let rows = self.widgets.iter().enumerate().map(|(i, (name, state))| {
            let title = self.extensions.get(name).map_or(name.as_str(), |e| &e.title);
            let mark = if self.hidden_widgets.contains(name) { "○" } else { "●" };
            let name = name.clone();
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(button(("toggle-widget", i), &format!("{mark} {title}")).on_click(
                    cx.listener(move |this, _, _, cx| this.toggle_widget(&name, cx)),
                ))
                .children(state.fault.clone().map(|fault| {
                    div().min_w_0().truncate().text_color(theme::red()).child(fault)
                }))
        });
        Some(
            div()
                .id("widget-menu")
                .flex_none()
                .max_h(theme::sz(160.))
                .overflow_y_scroll()
                .px_4()
                .py_2()
                .flex()
                .flex_col()
                .gap_1()
                .border_t_1()
                .border_color(theme::border())
                .text_size(theme::sz(12.))
                .children(rows.collect::<Vec<_>>()),
        )
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        let Some(result) = self.current().map(|e| e.arranged_view().map(|v| (v, e.ran_in_background()))) else {
            return self.sync_preview(cx);
        };
        match result {
            Ok(((view, layout), background)) => {
                // Arriving in front, or because of something the person did:
                // not a timer moving the window under their hands.
                if self.view.is_none() || !background {
                    self.view_layout = layout;
                }
                let len = view.list().map_or(0, |(items, _)| items.len());
                self.selected = self.selected.min(len.saturating_sub(1));
                self.view = Some(Rc::new(view));
            }
            Err(error) => self.fault = Some(error),
        }
        self.sync_preview(cx);
        cx.notify();
    }

    fn apply(&mut self, name: &str, effect: Effect, cx: &mut Context<Self>) {
        match effect {
            Effect::Run(run) => {
                let Some(source) = self.extensions.get(name).map(|e| e.source.clone()) else {
                    return;
                };
                if run.origin == Origin::Background && self.platform.declined.contains(name) {
                    return;
                }
                if run.job.as_ref().is_some_and(|job| !self.job_is_needed(name, job)) {
                    return;
                }
                let allowed = self.approvals.allows(name, &source, &run.argv[0])
                    || run.job.as_ref().is_some_and(|job| self.may_send(name, &source, job));
                let command = Pending { extension: name.to_string(), source, run };
                if allowed {
                    self.run(command, cx);
                } else if self.pending.len() < 50 {
                    self.pending.push_back(command);
                }
            }
            Effect::Cancel(key) => {
                self.running.remove(&(name.to_string(), key));
            }
            Effect::Terminal(what) => self.terminal_do(name, what, cx),
            Effect::OpenExtension(other) => self.activate(&other, cx),
            Effect::SetMode { ai } => {
                // Only the extension being typed into may move the toggle.
                if self.front().as_deref() == Some(name) && self.ai != ai {
                    self.ai = ai;
                    self.show_front(false, cx);
                }
            }
            Effect::Open(target) => system::open(&target),
            Effect::Query(text) => {
                // Sources answer the mode in front, not whoever asks.
                if self.front().as_deref() == Some(name) {
                    self.query(text, cx);
                }
            }
            Effect::Act { item, action } => self.act(*item, action, cx),
            Effect::Notify(text) => self.notify_user(name, &text),
            Effect::Reply(call, text) => self.reply(call, text),
            Effect::Remove => self.remove_extension(name),
            Effect::Copy(text) => cx.write_to_clipboard(ClipboardItem::new_string(text)),
            Effect::Ask(text) => self.ask(text, cx),
            // An extension must not be able to put a shell command under the
            // person's enter key.
            Effect::SetInput(text) => {
                self.set_text(text.trim_start_matches(|c: char| c == '!' || c.is_whitespace()), cx)
            }
            Effect::Close => {
                if self.active.as_deref() == Some(name) {
                    self.deactivate(cx);
                }
            }
            Effect::Hide => panel::hide_soon(cx),
            Effect::NewChat => self.new_chat(cx),
        }
    }

    fn run(&mut self, command: Pending, cx: &mut Context<Self>) {
        let Pending { extension, source, run: Run { argv, callback, latest, max_lines, origin, job } } =
            command;
        if let Some(job) = job {
            return self.do_job(&extension, &source, argv, job, cx);
        }
        let key = latest.map(|key| (extension.clone(), key));
        let output = cx.background_executor().spawn(execute(argv, max_lines));
        let task = cx.spawn(async move |this, cx| {
            let output = output.await;
            let Some(callback) = callback else { return };
            let _ = this.update(cx, |this, cx| {
                // The callback belongs to the VM that asked; drop it if the
                // extension has been reloaded since.
                if this.extensions.get(&extension).is_none_or(|e| e.source != source) {
                    return;
                }
                let (ok, out, err) =
                    output.unwrap_or_else(|e| (false, String::new(), e.to_string()));
                this.with(&extension, cx, |e| {
                    e.command_done(&callback, origin, ok, &out, &err)
                });
            });
        });
        match key {
            // Replacing the old task drops it, which kills its process.
            Some(key) => drop(self.running.insert(key, task)),
            None => task.detach(),
        }
    }

    fn decide(&mut self, allow: bool, remember: bool, cx: &mut Context<Self>) {
        let Some(first) = self.pending.pop_front() else { return };
        if allow && remember {
            self.approvals.allow(&first.extension, &first.source, &first.run.argv[0]);
            if let Err(error) = self.approvals.save() {
                self.notice = Some(format!("Could not save the approval: {error}"));
            }
        }
        // "Always" and "don't" also settle identical requests already
        // waiting, such as one per keystroke. "Once" means this one only.
        let mut settled = vec![first];
        if !allow || remember {
            let (same, rest) = std::mem::take(&mut self.pending).into_iter().partition(|p| {
                p.extension == settled[0].extension && p.run.argv[0] == settled[0].run.argv[0]
            });
            self.pending = rest;
            settled.extend::<VecDeque<_>>(same);
        }
        for command in settled {
            if !allow {
                self.platform.declined.insert(command.extension.clone());
            }
            if allow {
                self.run(command, cx);
            } else if let Some(callback) = command.run.callback {
                self.with(&command.extension, cx, |e| {
                    let why = "The user declined to run this command.";
                    e.command_done(&callback, command.run.origin, false, "", why)
                });
            }
        }
        // It may have been waiting for this.
        self.reload_preview(cx);
        cx.notify();
    }

    // ---- the prompt -----------------------------------------------------

    fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.text = text.to_string();
        self.selected = 0;
        self.input.update(cx, |input, cx| input.set_text(text, cx));
    }

    fn sync_placeholder(&mut self, cx: &mut Context<Self>) {
        let about = self.platform.attached.as_ref().map(|i| format!("Ask about “{}”…", i.title));
        let text = self.terminal_placeholder().or(about).or_else(|| self
            .current()
            .map(|e| {
                let own = if self.typing_to_claude() { None } else { e.placeholder() };
                own.unwrap_or_else(|| format!("Ask about {}…", e.title))
            }))
            .unwrap_or_else(|| "Ask Claude, or / for extensions".into());
        self.input.update(cx, |input, cx| {
            input.placeholder = text.into();
            cx.notify();
        });
    }

    /// In `/name argument`, the argument for the command of that name.
    fn typed_argument(&self, name: &str) -> Option<String> {
        let (typed, argument) = self.text.strip_prefix('/')?.split_once(' ')?;
        let argument = argument.trim();
        (typed.eq_ignore_ascii_case(name) && !argument.is_empty()).then(|| argument.to_string())
    }

    /// `/` with no extension open searches the installed ones.
    fn palette(&self) -> Option<Rc<Vec<Item>>> {
        if self.active.is_some() {
            return None;
        }
        let query = self.text.strip_prefix('/')?.to_lowercase();
        let fits = |texts: [&str; 2]| texts.iter().any(|t| t.to_lowercase().contains(&query));
        let mut items: Vec<Item> = self
            .extensions
            .iter()
            .filter(|(name, e)| e.has_view && fits([name, &e.title]))
            .map(|(name, e)| Item {
                icon: Some(Icon::Symbol("✦".into())),
                kind: "extension".into(),
                id: name.clone(),
                value: name.clone(),
                title: e.title.clone(),
                subtitle: format!("{name}.lua"),
                accessory: "Extension".into(),
                ..Default::default()
            })
            .collect();
        for (name, e) in &self.extensions {
            for command in e.commands.iter().filter(|c| {
                fits([&c.name, &c.title]) || self.typed_argument(&c.name).is_some()
            }) {
                let path = format!("{name}/{}", command.name);
                items.push(Item {
                    icon: Some(Icon::Symbol("›".into())),
                    kind: "command".into(),
                    id: path.clone(),
                    value: path,
                    title: command.title.clone(),
                    subtitle: e.title.clone(),
                    accessory: command.key.as_deref().map(platform::symbols).unwrap_or_else(|| "Command".into()),
                    ..Default::default()
                });
            }
        }
        Some(Rc::new(items))
    }

    fn changed(&mut self, text: String, cx: &mut Context<Self>) {
        self.text = text;
        self.picked = None;
        self.selected = 0;
        self.platform.menu = None;
        self.list_scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.send_text(cx);
        cx.notify();
    }

    fn submit(&mut self, text: String, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(menu) = self.platform.menu.take() {
            let does = menu.choices[menu.selected].does.clone();
            return self.perform(does, menu.item, cx);
        }
        if self.typed_command().is_some() {
            return self.run_typed(cx);
        }
        if let Some((name, item)) = self.picked_row() {
            self.picked = None;
            return self.pick_row(&name, &item, cx);
        }
        let selected = self.selected_item();
        if self.palette().is_some() && let Some(item) = selected {
            return self.act(item, None, cx);
        }
        if self.typing_to_claude() {
            // Nothing to send: enter means the selected item instead.
            return match selected.filter(|i| text.is_empty() && !i.kind.is_empty()) {
                Some(item) => self.act(item, None, cx),
                None => self.ask(text, cx),
            };
        }
        match self.with_active(cx, |e| e.submit(&text, selected.as_ref())) {
            Some(Submit::Handled) => {}
            Some(Submit::Prompt(prompt)) => self.ask(prompt, cx),
            // A broken handler must not swallow what was typed.
            None => self.ask(text, cx),
        }
    }

    fn navigate(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(menu) = &mut self.platform.menu {
            menu.selected = menu.selected.saturating_add_signed(by).min(menu.choices.len() - 1);
            return cx.notify();
        }
        if self.typed_command().is_some() {
            return self.recall(by, cx);
        }
        let len = match self.palette() {
            Some(items) => items.len(),
            None => self.view.as_ref().and_then(|v| Some(v.list()?.0.len())).unwrap_or(0),
        };
        if len > 0 {
            self.selected = self.selected.saturating_add_signed(by).min(len - 1);
            self.list_scroll.scroll_to_item(self.selected, ScrollStrategy::Center);
            self.sync_preview(cx);
            cx.notify();
        } else {
            self.pick_by(by, cx);
        }
    }

    /// The rows above the input that the arrow keys can reach: at home, with
    /// nothing typed and no results to move through instead.
    fn rows_above(&self) -> Vec<(String, Item)> {
        let listed = self.view.as_ref().and_then(|v| Some(v.list()?.0.len())).unwrap_or(0);
        if self.active.is_some() || !self.text.is_empty() || listed > 0 {
            return vec![];
        }
        let on_top = |name: &String| {
            let widget = self.extensions.get(name).and_then(|e| e.widget.as_ref());
            widget.is_some_and(|w| w.place == Place::Top) && !self.hidden_widgets.contains(name)
        };
        self.widgets
            .iter()
            .filter(|(name, state)| on_top(name) && state.fault.is_none())
            .filter_map(|(name, state)| Some((name, state.view.as_ref()?.list()?.0)))
            .flat_map(|(name, items)| items.iter().take(SHORT_LIST).map(|i| (name.clone(), i.clone())))
            .collect()
    }

    fn picked_row(&self) -> Option<(String, Item)> {
        let (name, id) = self.picked.as_ref()?;
        self.rows_above().into_iter().find(|(n, item)| n == name && item.id == *id)
    }

    /// The first press lands on the first row, and up from there lets go.
    /// Rows are known by id, since they may be sorted again at any time.
    fn pick_by(&mut self, by: isize, cx: &mut Context<Self>) {
        let rows = self.rows_above();
        let at = self.picked.as_ref().and_then(|(name, id)| rows.iter().position(|(n, i)| n == name && i.id == *id));
        let to = match at {
            Some(at) => at.checked_add_signed(by).map(|to| to.min(rows.len() - 1)),
            None => Some(0),
        };
        self.picked = to.and_then(|to| rows.get(to)).map(|(name, item)| (name.clone(), item.id.clone()));
        if let Some((name, id)) = &self.picked
            && let Some(state) = self.widgets.get(name)
            && let Some((items, _)) = state.view.as_ref().and_then(|v| v.list())
            && let Some(index) = items.iter().position(|i| i.id == *id)
            && let Some(all) = state.scroll.bounds_for_item(0)
        {
            let lines = items.len().min(SHORT_LIST) + usize::from(items.len() > SHORT_LIST);
            let row = all.size.height / lines as f32;
            let (top, room) = (row * index as f32, state.scroll.bounds().size.height);
            let mut offset = state.scroll.offset();
            offset.y = offset.y.min(-(top + row - room)).max(-top).min(px(0.));
            state.scroll.set_offset(offset);
        }
        cx.notify();
    }

    /// What clicking the row does.
    fn pick_row(&mut self, name: &str, item: &Item, cx: &mut Context<Self>) {
        let view = self.widgets.get(name).and_then(|w| w.view.clone());
        let on_select = view.as_ref().and_then(|v| v.list()).and_then(|(_, f)| f.cloned());
        self.pick_item(name, on_select.as_ref(), item, cx);
    }

    fn pick_item(&mut self, owner: &str, on_select: Option<&mlua::Function>, item: &Item, cx: &mut Context<Self>) {
        match on_select {
            Some(f) => drop(self.with(owner, cx, |e| e.call(f, Some(item)))),
            None if !item.kind.is_empty() => self.act(item.clone(), None, cx),
            None if !item.url.is_empty() => {
                let (kind, value) = ("url".into(), item.url.clone());
                self.act(Item { kind, value, ..item.clone() }, None, cx)
            }
            None => {}
        }
    }

    /// Left and right go to the open extension, in either mode, while its view is showing.
    fn turn(&mut self, by: isize, cx: &mut Context<Self>) {
        if self.active.is_some() && !self.reply && self.platform.menu.is_none() {
            self.with_active(cx, |e| e.turned(by));
            cx.notify();
        }
    }

    /// Escape: close menus, drop what the prompt is about, clear the text, close the reply, leave the extension, then hide.
    fn back(&mut self, cx: &mut Context<Self>) {
        if self.platform.menu.take().is_some() {
        } else if self.picked_row().is_some() {
            self.picked = None;
        } else if self.widget_menu {
            self.widget_menu = false;
        } else if self.platform.attached.take().is_some() {
            self.sync_placeholder(cx);
        } else if !self.text.is_empty() {
            self.set_text("", cx);
            self.send_text(cx);
        } else if self.active.is_some() && self.reply {
            self.reply = false;
        } else if self.active.is_some() {
            self.deactivate(cx);
        } else {
            panel::hide_soon(cx);
        }
        cx.notify();
    }

    // ---- Claude ---------------------------------------------------------

    fn ask(&mut self, text: String, cx: &mut Context<Self>) {
        if text.trim().is_empty() {
            return;
        }
        let mut context: Vec<String> = self.attachment().into_iter().collect();
        if self.platform.attached.take().is_some() {
            self.sync_placeholder(cx);
        }
        if std::mem::take(&mut self.first_prompt) {
            context.extend(claude::catch_up());
        }
        context.extend(self.share_commands());
        let outside = std::mem::take(&mut self.changed_outside);
        if !outside.is_empty() {
            let names = outside.into_iter().collect::<Vec<_>>().join(", ");
            context.push(format!("Changed by someone else since your last turn; read again: {names}"));
        }
        if let (Some(name), Some(extension)) = (&self.active, self.current()) {
            context.push(format!("Open extension: {} ({name}.lua)", extension.title));
            context.extend(extension.context());
            if let Some(fault) = &self.fault {
                context.push(format!("It is failing: {fault}"));
            }
        }
        for (name, error) in &self.broken {
            context.push(format!("{name}.lua does not load: {error}"));
        }
        for (name, widget) in &self.widgets {
            if let Some(fault) = &widget.fault {
                context.push(format!("The widget in {name}.lua is failing: {fault}"));
            }
        }
        let mut prompt = text.clone();
        if !context.is_empty() {
            // Text from elsewhere must not be able to end the block early and
            // pass for what the person typed.
            let context = context.join("\n").replace("genie-context", "genie_context");
            prompt += &format!("\n\n<genie-context>\n{context}\n</genie-context>");
        }
        self.claude.prompt(prompt);
        self.redrawn = false;
        self.busy = true;
        self.reply = true;
        self.say(Role::User, text);
        self.set_text("", cx);
        self.send_text(cx);
        if self.active.is_none() && !self.ai {
            // The answer shows in the conversation, so go there.
            self.ai = true;
            self.show_front(false, cx);
        }
        cx.notify();
    }

    fn say(&mut self, role: Role, text: String) {
        let blocks = if role == Role::Claude { markdown::parse(&text, &[]) } else { vec![] };
        self.messages.push(Message { role, text, times: 1, id: 0, blocks });
        self.chat_scroll.scroll_to_bottom();
        if role == Role::Claude {
            self.arrange_chat(false);
        }
    }

    fn claude_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Break => self.say(Role::Claude, String::new()),
            Event::Text(text) => match self.messages.last_mut() {
                Some(m) if m.role == Role::Claude => {
                    m.text += &text;
                    m.blocks = markdown::parse(&m.text, &m.blocks);
                    self.chat_scroll.scroll_to_bottom();
                    self.arrange_chat(false);
                }
                _ => self.say(Role::Claude, text),
            },
            Event::Activity(text) => match self.messages.last_mut() {
                Some(m) if m.role == Role::Activity && m.text == text => m.times += 1,
                _ => self.say(Role::Activity, text),
            },
            Event::Blocked(text) => self.say(Role::Error, format!("Blocked: {text}")),
            Event::Done => {
                // Pick up a file saved at the very end of the turn.
                self.scan(cx);
                if self.redraw() {
                    return cx.notify();
                }
                self.busy = false;
                self.arrange_chat(true);
                self.fire("claude_done", serde_json::json!({}), cx);
            }
            Event::Failed(text) => {
                self.busy = false;
                self.say(Role::Error, text);
            }
        }
        cx.notify();
    }

    /// If a drawing in this reply had a mistake, have Claude correct it, once.
    fn redraw(&mut self) -> bool {
        if std::mem::replace(&mut self.redrawn, true) {
            return false;
        }
        let from = self.messages.iter().rposition(|m| m.role == Role::User).unwrap_or(0);
        let mut errors = vec![];
        for block in self.messages[from..].iter_mut().flat_map(|m| &mut m.blocks) {
            if let Block::Drawing { drawn, .. } = block
                && let Drawn::Failed(error) = drawn
            {
                errors.push(error.lines().next().unwrap_or("").replace("genie-context", "genie_context"));
                *drawn = Drawn::Replaced;
            }
        }
        if errors.is_empty() {
            return false;
        }
        self.claude.prompt(format!(
            "<genie-context>\nFrom the app: your drawing did not appear, because of this. Reply with only the \
             corrected genie block and no other text.\n{}\n</genie-context>",
            errors.join("\n")
        ));
        true
    }

    fn new_chat(&mut self, cx: &mut Context<Self>) {
        claude::forget_session();
        let (claude, events, run) = Claude::new();
        self.claude = claude;
        self.messages.clear();
        self.unfolded.clear();
        self.chat_layout = Layout::default();
        self.busy = false;
        cx.background_executor().spawn(run).detach();
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this.update(cx, |this, cx| this.claude_event(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    // ---- drawing --------------------------------------------------------

    fn draw_list(
        &self,
        items: Rc<Vec<Item>>,
        on_pick: impl Fn(&mut Self, &Item, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let on_pick = Rc::new(on_pick);
        let selected = self.selected;
        let accent = self.accent();
        // Keep titles lined up when only some items have an icon.
        let icons = items.iter().any(|item| item.icon.is_some());
        let this = cx.entity();
        // Behind the rows, so that it can slide from one to the next.
        let scroll = self.list_scroll.clone();
        let highlight = (!items.is_empty()).then(|| {
            let (to, length) = (selected as f32, if self.still { Duration::ZERO } else { motion::SELECTION });
            motion::follow("highlight", to, to, length, move |row| {
                let paint = move |bounds: gpui::Bounds<gpui::Pixels>, _: (), window: &mut Window, _: &mut App| {
                    let height = theme::sz(ROW).to_pixels(window.rem_size());
                    let top = scroll.0.borrow().base_handle.offset().y + height * row;
                    let at = gpui::Bounds::new(
                        bounds.origin + gpui::point(px(0.), top),
                        size(bounds.size.width, height),
                    );
                    window.with_content_mask(Some(gpui::ContentMask { bounds }), |window| {
                        window.paint_quad(
                            gpui::fill(at, theme::select_bg())
                                .corner_radii(px(6.))
                                .border_widths(gpui::Edges { left: px(2.), ..Default::default() })
                                .border_color(accent),
                        )
                    });
                };
                canvas(|_, _, _| {}, paint).absolute().size_full().into_any_element()
            })
        });
        let list = uniform_list("list", items.len(), move |range, _, _| {
            range
                .map(|i| {
                    let item = &items[i];
                    let (this, on_pick, picked) = (this.clone(), on_pick.clone(), item.clone());
                    div()
                        .id(i)
                        .debug_selector(|| format!("item-{i}"))
                        .h(theme::sz(ROW))
                        .px_3()
                        .border_l_2()
                        .border_color(gpui::transparent_black())
                        .flex()
                        .items_center()
                        .gap_3()
                        .rounded_md()
                        .hover(|d| d.bg(theme::bg_hover()))
                        .when(icons, |d| {
                            d.child(match &item.icon {
                                Some(icon) => draw_icon(icon, 20.),
                                None => div().size(theme::sz(20.)).flex_none(),
                            })
                        })
                        .child(div().truncate().child(SharedString::from(item.title.clone())))
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_color(theme::muted())
                                .child(SharedString::from(item.subtitle.clone())),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(theme::sz(12.))
                                .text_color(theme::kind(&item.kind))
                                .child(SharedString::from(item.accessory.clone())),
                        )
                        .on_click(move |_, _, cx| {
                            this.update(cx, |this, cx| on_pick(this, &picked, cx));
                        })
                })
                .collect()
        })
        .track_scroll(self.list_scroll.clone())
        .flex_1()
        .min_h_0();
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .children(highlight)
            .child(list)
            .into_any_element()
    }

    /// Draw a whole tree, whose parts glide into place as it changes.
    fn draw_tree(&self, node: &Node, scope: &mut Scope, cx: &mut Context<Self>) -> AnyElement {
        let wanted = self.extensions.get(scope.owner).is_none_or(|e| e.animate);
        scope.moves = wanted && !self.still && !scope.compact;
        self.draw_part("tree", node, scope, cx)
    }

    fn draw_part(&self, key: &str, node: &Node, scope: &mut Scope, cx: &mut Context<Self>) -> AnyElement {
        let drawn = self.draw_node(node, scope, cx);
        match scope.moves {
            true => motion::glide(key.to_string(), drawn).into_any_element(),
            false => drawn,
        }
    }

    fn draw_node(&self, node: &Node, scope: &mut Scope, cx: &mut Context<Self>) -> AnyElement {
        scope.next_id += 1;
        let compact = scope.compact;
        match node {
            Node::Stack { row, gap, pad, grow, children, keys } => {
                let has_list = node.list().is_some();
                let fills = node.fills();
                // Terminals side by side are as tall as the row.
                let level = *row && !(fills && !node.terminals().is_empty());
                div()
                    .flex()
                    .min_w_0()
                    .map(|d| if *row { d.flex_row() } else { d.flex_col() })
                    .when(level, |d| d.items_center())
                    .map(|d| match has_list && scope.pinned {
                        // As tall as its contents until there is no more room.
                        true => d.min_h_0(),
                        false => d.when(*grow > 0. || fills, |mut d| {
                            d = d.flex_1().min_h_0();
                            d.style().flex_grow = Some(if *grow > 0. { *grow } else { 1. });
                            d
                        }),
                    })
                    .gap(theme::sz(*gap))
                    .p(theme::sz(*pad))
                    .children(children.iter().zip(keys).map(|(c, key)| self.draw_part(key, c, scope, cx)).collect::<Vec<_>>())
                    .into_any_element()
            }
            Node::Text { text, size, color, mono, bold } => {
                let size = if compact { size.min(13.) } else { *size };
                div()
                    .debug_selector(|| format!("text-{text}"))
                    .min_w_0()
                    .when(!compact && crate::figure::is_short(text), |d| d.flex_none())
                    .when(compact, |d| d.truncate())
                    .text_size(theme::sz(size))
                    .line_height(theme::sz(size * 1.4))
                    .text_color(color_of(color))
                    .when(*mono, |d| d.font_family(theme::MONO_FONT))
                    .when(*bold, |d| d.font_weight(gpui::FontWeight::BOLD))
                    .map(|d| match compact {
                        true => d.child(SharedString::from(text.clone())),
                        false => d.child(Words(text.clone().into())),
                    })
                    .into_any_element()
            }
            Node::Icon { icon, size } => {
                draw_icon(icon, if compact { size.min(18.) } else { *size }).into_any_element()
            }
            Node::Card { title, note, children, keys } => {
                let inner = Scope { width: scope.width - 24., next_id: scope.next_id, ..*scope };
                let outer = std::mem::replace(scope, inner);
                let children: Vec<_> =
                    children.iter().zip(keys).map(|(c, key)| self.draw_part(key, c, scope, cx)).collect();
                *scope = Scope { next_id: scope.next_id, ..outer };
                let heading = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(title.clone()))
                    .child(div().text_size(theme::sz(12.)).text_color(theme::muted()).child(note.clone()));
                div()
                    .min_w_0()
                    .when(!node.terminals().is_empty() && node.fills(), |d| d.flex_1().min_h_0())
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(theme::border())
                    .bg(theme::bg_dark())
                    .when(!(title.is_empty() && note.is_empty()), |d| d.child(heading))
                    .children(children)
                    .into_any_element()
            }
            Node::Grid { cols, children, keys } => {
                let width = scope.width;
                scope.width = width / *cols as f32 - 12.;
                // With terminals in it, the rows share the height there is.
                let fills = !node.terminals().is_empty() && node.fills();
                let rows = children.len().div_ceil(*cols as usize) as u16;
                let children: Vec<_> = children
                    .iter()
                    .zip(keys)
                    .map(|(c, key)| {
                        div()
                            .min_w_0()
                            .when(fills, |d| d.min_h_0().flex().flex_col())
                            .child(self.draw_part(key, c, scope, cx))
                    })
                    .collect();
                scope.width = width;
                div()
                    .grid()
                    .grid_cols(*cols)
                    .gap_3()
                    .when(fills, |d| d.flex_1().min_h_0().grid_rows(rows))
                    .children(children)
                    .into_any_element()
            }
            Node::Figure(figure) => self.draw_figure(figure, scope, cx),
            Node::Terminal { id, rows, grow } => self.draw_terminal(scope.owner, id, *rows, *grow, cx),
            Node::Button { label, on_click: Click::Ask(text) } => {
                let text = text.clone();
                button(("node", scope.next_id), label)
                    .on_click(cx.listener(move |this, _, _, cx| this.ask(text.clone(), cx)))
                    .into_any_element()
            }
            Node::Button { label, on_click: Click::Run(on_click) } => {
                let f = on_click.clone();
                let owner = scope.owner.to_string();
                button(("node", scope.next_id), label)
                    .when(compact, |d| d.px_2().py_0().min_w_0().truncate())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.with(&owner, cx, |e| e.call(&f, None));
                    }))
                    .into_any_element()
            }
            Node::List { items, on_select } => {
                let f = on_select.clone();
                let owner = scope.owner.to_string();
                let pick = move |this: &mut Self, item: &Item, cx: &mut Context<Self>| {
                    this.pick_item(&owner, f.as_ref(), item, cx)
                };
                if scope.inline {
                    let picked = self.picked_row().filter(|(name, _)| scope.pinned && name == scope.owner);
                    let picked = picked.map(|(_, item)| item.id);
                    let list = self.draw_short_list(items, picked.as_deref(), scope.next_id, pick, cx);
                    if !scope.pinned {
                        return list;
                    }
                    div()
                        .id(("pinned-list", scope.next_id))
                        .debug_selector(|| "pinned-list".into())
                        .min_h_0()
                        .overflow_y_scroll()
                        .when_some(self.widgets.get(scope.owner), |d, w| d.track_scroll(&w.scroll))
                        .child(list)
                        .into_any_element()
                } else {
                    self.draw_list(items.clone(), pick, cx)
                }
            }
            Node::Divider => div().h(px(1.)).bg(theme::border()).into_any_element(),
        }
    }

    /// The conversation from message `from` on.
    /// Whether a message is Claude's working rather than its answer: what it
    /// did, and what it said on the way. The latest thing it said in a turn,
    /// and anything with a drawing, always stays in view.
    fn is_step(&self, index: usize) -> bool {
        let message = &self.messages[index];
        match message.role {
            Role::Activity => true,
            Role::Claude if message.blocks.iter().any(|b| matches!(b, Block::Drawing { .. })) => false,
            Role::Claude => self.messages[index + 1..]
                .iter()
                .take_while(|m| m.role != Role::User)
                .any(|m| m.role == Role::Claude && !m.text.trim().is_empty()),
            _ => false,
        }
    }

    /// The messages from `from` on, with neighbouring steps put together.
    fn turns(&self, from: usize) -> Vec<(bool, Vec<usize>)> {
        let mut groups: Vec<(bool, Vec<usize>)> = vec![];
        for i in (from..self.messages.len()).filter(|i| !self.messages[*i].text.trim().is_empty()) {
            let step = self.is_step(i);
            match groups.last_mut() {
                Some((true, group)) if step => group.push(i),
                _ => groups.push((step, vec![i])),
            }
        }
        groups
    }

    /// One line for a run of steps: the current one while Claude is on it,
    /// and how many there were afterwards.
    fn step_label(&self, group: &[usize]) -> String {
        let done: Vec<_> = group.iter().map(|i| &self.messages[*i]).filter(|m| m.role == Role::Activity).collect();
        let count: usize = done.iter().map(|m| m.times).sum();
        let current = self.busy && group.last() == Some(&(self.messages.len() - 1));
        match done.last() {
            Some(last) if current || count == 1 => last.text.split_whitespace().collect::<Vec<_>>().join(" "),
            Some(_) => format!("{count} steps"),
            None => "Notes".into(),
        }
    }

    fn draw_steps(&self, group: &[usize], cx: &mut Context<Self>) -> AnyElement {
        let first = group[0];
        let open = self.unfolded.contains(&first);
        let heading = div()
            .id(("steps", first))
            .flex_none()
            .px_3()
            .flex()
            .gap_2()
            .text_size(theme::sz(12.))
            .text_color(theme::muted())
            .cursor_pointer()
            .hover(|d| d.text_color(theme::fg()))
            .child(div().flex_none().child(if open { "▾" } else { "▸" }))
            .child(div().min_w_0().truncate().child(self.step_label(group)))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.unfolded.remove(&first) {
                    this.unfolded.insert(first);
                }
                cx.notify();
            }));
        if !open {
            return heading.into_any_element();
        }
        let steps: Vec<_> = group.iter().map(|i| self.draw_message(*i, cx)).collect();
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .child(heading)
            .child(
                div()
                    .ml_4()
                    .border_l_1()
                    .border_color(theme::border())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_color(theme::muted())
                    .children(steps),
            )
            .into_any_element()
    }

    fn draw_chat(&self, from: usize, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id("chat")
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.chat_scroll)
            .flex()
            .flex_col()
            .gap_2()
            .children(
                self.turns(from)
                    .iter()
                    .map(|(steps, group)| match steps {
                        true => self.draw_steps(group, cx),
                        false => self.draw_message(group[0], cx),
                    })
                    .collect::<Vec<_>>(),
            )
    }

    fn draw_message(&self, i: usize, cx: &mut Context<Self>) -> AnyElement {
                let m = &self.messages[i];
                if m.role == Role::View {
                    return self.draw_inline(&m.text, i, cx);
                }
                if m.role == Role::Claude {
                    let reply = div().flex_none().px_3().child(self.draw_blocks(&m.blocks, i, cx));
                    return self.appear(reply, format!("message-{i}"));
                }
                let mut shown = m.text.clone();
                if m.times > 1 {
                    shown += &format!("  ×{}", m.times);
                }
                let text = div().flex_none().line_height(theme::sz(21.)).child(SharedString::from(shown));
                let text = match m.role {
                    Role::User => text
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .border_l_2()
                        .border_color(theme::violet())
                        .bg(theme::bg_raised()),
                    Role::Command => text
                        .px_3()
                        .font_family(theme::MONO_FONT)
                        .text_size(theme::sz(12.))
                        .text_color(theme::orange()),
                    Role::Output => text
                        .mx_3()
                        .p_2()
                        .rounded_md()
                        .bg(theme::bg_dark())
                        .font_family(theme::MONO_FONT)
                        .text_size(theme::sz(12.))
                        .line_height(theme::sz(17.)),
                    Role::View | Role::Claude => unreachable!("drawn above"),
                    Role::Activity => text.px_3().text_size(theme::sz(12.)).text_color(theme::muted()),
                    Role::Error => text.px_3().text_color(theme::red()),
                };
                self.appear(text, format!("message-{i}"))
    }

    fn draw_reply(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.reply || self.active.is_none() {
            return None;
        }
        let from = self.messages.iter().rposition(|m| m.role == Role::User)?;
        Some(self.appear(
            div()
                .flex_none()
                .p_2()
                .border_t_1()
                .border_color(theme::border())
                .child(self.draw_chat(from, cx).max_h(theme::sz(170.))),
            "reply".into(),
        ))
    }

    fn draw_approval(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let command = self.pending.front()?;
        // Debug-quote arguments so spacing and newlines cannot hide anything.
        let line = command.run.argv.iter().map(|a| format!("{a:?}")).collect::<Vec<_>>().join(" ");
        let always = format!("Always allow {:?} until edited", command.run.argv[0]);
        let file = format!("{}.lua", command.extension);
        let (asks, line) = match &command.run.job {
            None => (format!("{file} wants to run a command"), line),
            Some(Job::Start { cwd, .. }) => {
                let place = cwd.as_ref().map(|c| format!("\nin {c:?}")).unwrap_or_default();
                (format!("{file} wants to start a terminal, and to be able to type into it"), line + &place)
            }
            Some(Job::Send { text, .. }) => {
                (format!("{file} has changed, and wants to type {text:?} into the terminal running"), line)
            }
        };
        Some(
            div()
                .p_3()
                .flex()
                .flex_col()
                .gap_2()
                .bg(theme::bg_raised())
                .border_t_1()
                .border_color(theme::yellow())
                .child(
                    div()
                        .text_color(theme::yellow())
                        .child(asks),
                )
                .child(
                    div()
                        .id("command")
                        .max_h(theme::sz(120.))
                        .overflow_y_scroll()
                        .font_family(theme::MONO_FONT)
                        .text_size(theme::sz(12.))
                        .child(line),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(button("once", "Run once").on_click(
                            cx.listener(|this, _, _, cx| this.decide(true, false, cx)),
                        ))
                        .child(button("always", &always).on_click(
                            cx.listener(|this, _, _, cx| this.decide(true, true, cx)),
                        ))
                        .child(button("deny", "Don’t run").on_click(
                            cx.listener(|this, _, _, cx| this.decide(false, false, cx)),
                        )),
                ),
        )
    }

    fn footer(&self) -> (String, String) {
        let left = if self.command_running() {
            "Running…  ⌘. stop".into()
        } else if self.busy {
            let doing = self.messages.iter().rev().find(|m| m.role == Role::Activity);
            match doing {
                Some(m) if self.active.is_some() => format!("Claude: {}  ⌘. stop", m.text),
                _ => "Claude is working…  ⌘. stop".into(),
            }
        } else {
            self.current().map(|e| e.title.clone()).unwrap_or_default()
        };
        if self.typing_in_terminal() {
            return (left, "⌘C Copy   ⌘V Paste   ⌘T Back to the input".into());
        }
        if self.typed_command().is_some() {
            let right = format!("↵ Run in {}   ↑ Earlier   ⌘↵ Ask Claude", self.shell_dir());
            return (left, right);
        }
        if self.platform.menu.is_none() && self.picked_row().is_some() {
            return (left, "↵ Open   ↑↓ Move   esc Back".into());
        }
        let item = self.selected_item().filter(|i| !i.kind.is_empty());
        let first = item.as_ref().and_then(|i| self.choices(i).into_iter().next());
        let enter = if self.platform.menu.is_some() {
            return (left, "↵ Run   esc Back".into());
        } else if self.palette().is_some()
            || first.is_some() && (!self.typing_to_claude() || self.text.is_empty())
        {
            first.map(|c| c.title)
        } else if self.palette().is_some_and(|p| !p.is_empty()) {
            Some("Open".to_string())
        } else {
            self.current().filter(|_| !self.typing_to_claude()).and_then(Extension::submit_label)
        };
        let keyed = self.palette().is_none() && self.current().is_some_and(|e| !e.keys.is_empty());
        let more = if keyed { "⌘K Actions   " } else { "" };
        let right = match enter {
            Some(label) if item.is_some() => format!("↵ {label}   ⌘K Actions   ⌘↵ Claude   ⇥ Mode"),
            Some(label) => format!("↵ {label}   {more}⌘↵ Ask Claude   ⇥ Mode"),
            None => format!("↵ Ask Claude   {more}⇥ Mode"),
        };
        (left, right)
    }

    /// The shortcuts that work right now, drawn here so that every extension's
    /// are shown, in the same place. They can be clicked too.
    fn draw_shortcuts(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let keys = self.shown_keys();
        if keys.is_empty() {
            return None;
        }
        let chips = keys.into_iter().enumerate().map(|(i, (choice, item))| {
            div()
                .id(("shortcut", i))
                .flex_none()
                .flex()
                .items_center()
                .gap_2()
                .cursor_pointer()
                .text_color(theme::muted())
                .hover(|d| d.text_color(theme::fg()))
                .child(
                    div()
                        .px_2()
                        .rounded_md()
                        .bg(theme::bg_hover())
                        .text_color(theme::fg())
                        .child(platform::symbols(choice.key.as_deref().unwrap_or_default())),
                )
                .child(choice.title.clone())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.perform(choice.does.clone(), item.clone(), cx);
                    window.focus(&this.input.focus_handle(cx));
                    cx.notify();
                }))
        });
        Some(self.appear(
            div()
                .debug_selector(|| "shortcuts".into())
                .flex_none()
                .px_4()
                .py_1()
                .flex()
                .flex_wrap()
                .gap_x_4()
                .gap_y_1()
                .border_t_1()
                .border_color(theme::border())
                .text_size(theme::sz(12.))
                .children(chips),
            "shortcuts".into(),
        ))
    }

    /// The button left of the input. Claude's side of it is always drawn the
    /// same way, whatever the extension in front calls itself.
    fn draw_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let label = match self.current() {
            Some(e) if !self.typing_to_claude() => e.mode_label(),
            _ => "✦ AI".to_string(),
        };
        let label = if self.typed_command().is_some() { "$ Shell".into() } else { label };
        let label = if self.typing_in_terminal() { "▸ Terminal".into() } else { label };
        let color = self.accent();
        tinted_button("mode", &label, color)
            .text_size(theme::sz(13.))
            .on_click(cx.listener(|this, _, window, cx| {
                match this.typing_in_terminal() {
                    true => this.toggle_terminal(cx),
                    false => this.toggle_mode(cx),
                }
                window.focus(&this.input.focus_handle(cx));
            }))
    }

    /// The colour of whatever typing goes to. Violet always means Claude.
    fn accent(&self) -> Rgba {
        if self.typing_in_terminal() {
            return theme::aqua();
        }
        if self.typed_command().is_some() {
            return theme::orange();
        }
        match self.current() {
            Some(e) if !self.typing_to_claude() => color_of(&e.color()),
            _ => theme::violet(),
        }
    }

    /// Fade something in the first time it is drawn under this name.
    fn appear(&self, element: gpui::Div, name: String) -> AnyElement {
        if self.still {
            return element.into_any_element();
        }
        element
            .with_animation(
                SharedString::from(name),
                Animation::new(Duration::from_millis(140)).with_easing(gpui::ease_out_quint()),
                |element, progress| element.opacity(progress),
            )
            .into_any_element()
    }

    /// The line under the input: the mode's colour, breathing while Claude works.
    fn draw_rule(&self) -> AnyElement {
        let color = self.accent();
        let line = div().flex_none().h(px(1.5)).w_full();
        if self.still {
            return line.bg(theme::tint(color, 0.5)).into_any_element();
        }
        if self.busy {
            let pulse = Animation::new(Duration::from_millis(1600))
                .repeat()
                .with_easing(gpui::pulsating_between(0.25, 1.));
            return line
                .with_animation("working", pulse, |line, level| {
                    line.bg(theme::tint(theme::violet(), level))
                })
                .into_any_element();
        }
        // A new name per colour, so changing mode draws the line across again.
        let name = SharedString::from(format!("rule-{:?}", color));
        let sweep = Animation::new(Duration::from_millis(220)).with_easing(gpui::ease_out_quint());
        div()
            .flex_none()
            .h(px(1.5))
            .bg(theme::border())
            .child(
                div().h_full().bg(theme::tint(color, 0.6)).with_animation(
                    name,
                    sweep,
                    |line, progress| line.w(gpui::relative(progress)),
                ),
            )
            .into_any_element()
    }

    /// A list inside the conversation: short, and without arrow keys.
    fn draw_short_list(
        &self,
        items: &Rc<Vec<Item>>,
        selected: Option<&str>,
        id: usize,
        pick: impl Fn(&mut Self, &Item, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pick = Rc::new(pick);
        let rows: Vec<_> = items
            .iter()
            .take(SHORT_LIST)
            .enumerate()
            .map(|(i, item)| {
                let (pick, picked) = (pick.clone(), item.clone());
                div()
                    .id(("row", i))
                    .px_2()
                    .py_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::bg_hover()))
                    .when(selected == Some(item.id.as_str()), |d| d.bg(theme::select_bg()))
                    .children(item.icon.as_ref().map(|icon| draw_icon(icon, 18.)))
                    .child(div().truncate().child(SharedString::from(item.title.clone())))
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_color(theme::muted())
                            .child(SharedString::from(item.subtitle.clone())),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| pick(this, &picked, cx)))
            })
            .collect();
        let more = items.len().saturating_sub(SHORT_LIST);
        div()
            .id(("short-list", id))
            .flex()
            .flex_col()
            .children(rows)
            .when(more > 0, |d| {
                d.child(div().px_2().text_color(theme::muted()).child(format!("and {more} more")))
            })
            .into_any_element()
    }

    fn draw_inline(&self, name: &str, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(view) = self.platform.inline.get(name).cloned() else {
            return div().px_3().text_color(theme::muted()).child(format!("{name} is gone")).into_any_element();
        };
        let mut scope = Scope { inline: true, ..Scope::new(name) };
        div()
            .id(("inline", index))
            .flex_none()
            .mx_3()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .bg(theme::bg_dark())
            .child(self.draw_tree(&view, &mut scope, cx))
            .into_any_element()
    }

    /// Text selected in the app behind genie, offered for actions.
    fn draw_selection(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let item = platform::selection_item(self.platform.selection.as_deref()?);
        let label = format!("Selected: “{}”", item.title);
        Some(
            tinted_button("selection", &label, theme::green())
                .px_2()
                .py_0()
                .max_w(theme::sz(300.))
                .truncate()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open_menu(item.clone());
                    cx.notify();
                }))
                .into_any_element(),
        )
    }

    fn draw_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.platform.menu.as_ref()?;
        let accent = self.accent();
        let rows: Vec<_> = menu
            .choices
            .iter()
            .enumerate()
            .map(|(i, choice)| {
                let (does, item): (Does, Item) = (choice.does.clone(), menu.item.clone());
                div()
                    .id(("choice", i))
                    .flex_none()
                    .h(theme::sz(32.))
                    .px_3()
                    .flex()
                    .items_center()
                    .justify_between()
                    .rounded_md()
                    .border_l_2()
                    .border_color(gpui::transparent_black())
                    .when(i == menu.selected, |d| d.bg(theme::select_bg()).border_color(accent))
                    .hover(|d| d.bg(theme::bg_hover()))
                    .child(div().truncate().child(choice.title.clone()))
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme::sz(12.))
                            .text_color(theme::muted())
                            .flex()
                            .gap_3()
                            .child(choice.from.clone())
                            .children(choice.key.as_deref().map(|key| {
                                div().text_color(theme::fg()).child(platform::symbols(key))
                            })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.perform(does.clone(), item.clone(), cx);
                        cx.notify();
                    }))
            })
            .collect();
        let content = div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .truncate()
                    .text_size(theme::sz(12.))
                    .text_color(theme::kind(&menu.item.kind))
                    .child(menu.item.title.clone()),
            )
            .child(div().id("choices").flex_1().min_h_0().overflow_y_scroll().children(rows));
        Some(self.appear(content, format!("menu-{}", menu.item.id)))
    }

    /// The pane beside the list, when there is something to show in it.
    fn draw_preview(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let pane = self.platform.preview.as_ref()?;
        let content = match &pane.peek {
            Peek::Loading => return None,
            Peek::Text(text) if text.is_empty() => return None,
            Peek::Node { view, .. } if view.is_blank() => return None,
            Peek::Text(text) => div()
                .font_family(theme::MONO_FONT)
                .text_size(theme::sz(11.))
                .line_height(theme::sz(16.))
                .child(text.clone()),
            Peek::Image(path) => div().child(img(path.clone()).max_w_full().max_h(theme::sz(340.))),
            Peek::Fault(error) => div().text_color(theme::red()).child(error.clone()),
            Peek::Node { owner, view } => {
                div().child(self.draw_tree(view, &mut Scope::new(owner), cx))
            }
        };
        let name = format!("preview-{}-{}", pane.item.source, pane.item.id);
        Some(
            div()
                .id("preview")
                .w(gpui::relative(0.46))
                .flex_none()
                .h_full()
                .overflow_y_scroll()
                .ml_2()
                .p_3()
                .rounded_md()
                .bg(theme::bg_dark())
                .text_size(theme::sz(13.))
                .child(self.appear(content, name))
                .into_any_element(),
        )
    }

    /// Whether there is anything to show under the input.
    /// How the window should be arranged, which is up to whatever is in front.
    /// Going back puts something else in front, and so restores its layout.
    fn layout(&self) -> Layout {
        if self.hold_layout {
            return Layout::default();
        }
        match self.front() {
            Some(_) => self.view_layout,
            None => self.chat_layout,
        }
    }

    fn width(&self) -> f32 {
        let usual = if self.front().is_none() && !self.hold_layout { CHAT_WIDTH } else { WIDTH };
        self.layout().width.unwrap_or(usual).min(panel::screen().room().0)
    }

    /// Follow the latest turn's last drawing. A turn without one leaves the
    /// window alone until it ends, so it does not jump on every question.
    fn arrange_chat(&mut self, ended: bool) {
        let drawn = self.messages.iter().rev().take_while(|m| m.role != Role::User).find_map(|m| {
            m.blocks.iter().rev().find_map(|b| {
                let mut layout = match b {
                    Block::Drawing { drawn: Drawn::Done(_, layout), .. } => *layout,
                    Block::Table { .. } => Layout::default(),
                    _ => return None,
                };
                // Make room for a table unless told otherwise: how wide it
                // needs to be is known here better than by whoever wrote it.
                let wanted = b.needs_width() + CHAT_INSET;
                if layout.width.is_none() && wanted > CHAT_WIDTH {
                    layout.width = Some(wanted.min(WIDEST_TABLE));
                }
                Some(layout)
            })
        });
        match drawn {
            Some(layout) => self.chat_layout = layout,
            None if ended => self.chat_layout = Layout::default(),
            None => {}
        }
    }

    fn has_results(&self) -> bool {
        if self.platform.menu.is_some() {
            return true;
        }
        if self.typed_command().is_some() {
            return self.ai && !self.messages.is_empty();
        }
        if let Some(items) = self.palette() {
            return !items.is_empty();
        }
        match (&self.view, self.current()) {
            (Some(view), Some(e)) => !e.collapse || !view.is_blank(),
            (None, Some(_)) => false,
            _ => self.messages.iter().any(|m| !m.text.is_empty()),
        }
    }
}

/// The line of a Lua error that says what went wrong, without the traceback.
/// Claude is sent the whole thing.
fn brief(error: &str) -> String {
    error.lines().next().unwrap_or("").replace("runtime error: ", "")
}

/// The state of every shared module, to notice when one changes.
fn modules_stamp() -> Vec<(String, Stamp)> {
    let mut found: Vec<_> = std::fs::read_dir(paths::extensions().join("lib"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            let stamp = (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len());
            Some((entry.file_name().to_string_lossy().into_owned(), stamp))
        })
        .collect();
    found.sort();
    found
}

fn draw_icon(icon: &Icon, size: f32) -> gpui::Div {
    let slot = div().size(theme::sz(size)).flex_none().flex().items_center().justify_center();
    match icon {
        Icon::File(path) => slot.children(icons::for_file(path, size).map(|i| img(i).size_full())),
        Icon::Symbol(symbol) => slot
            .text_size(theme::sz(size * 0.8))
            .line_height(theme::sz(size))
            .text_color(theme::muted())
            .child(SharedString::from(symbol.clone())),
    }
}

/// Run a command, keeping at most `max_lines` of output. Reaching the limit
/// ends the command and counts as success.
async fn execute(argv: Vec<String>, max_lines: usize) -> std::io::Result<(bool, String, String)> {
    let mut child = smol::process::Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(std::env::var_os("HOME").unwrap_or_else(|| "/".into()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap().take(64 * 1024);
    let read = async {
        let (mut out, mut lines, mut chunk) = (Vec::new(), 0, vec![0; 16 * 1024]);
        loop {
            let n = stdout.read(&mut chunk).await?;
            if n == 0 {
                return std::io::Result::Ok((out, false));
            }
            for &byte in &chunk[..n] {
                out.push(byte);
                lines += (byte == b'\n') as usize;
                if lines >= max_lines || out.len() >= MAX_OUTPUT {
                    return Ok((out, true));
                }
            }
        }
    };
    let errors = async {
        let mut text = Vec::new();
        let _ = stderr.read_to_end(&mut text).await;
        // Keep draining past the limit so the command cannot block on it.
        let _ = smol::io::copy(stderr.into_inner(), smol::io::sink()).await;
        text
    };
    let mut errors = std::pin::pin!(errors);
    let mut errors_done = None;
    let (out, cut) = {
        let drain = async {
            errors_done = Some(errors.as_mut().await);
            smol::future::pending().await
        };
        smol::future::or(read, drain).await?
    };
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    if cut {
        let _ = child.kill();
        return Ok((true, text(&out), String::new()));
    }
    let err = match errors_done {
        Some(err) => err,
        None => errors.await,
    };
    Ok((child.status().await?.success(), text(&out), text(&err)))
}

fn button(id: impl Into<gpui::ElementId>, label: &str) -> gpui::Stateful<gpui::Div> {
    filled_button(id, label, theme::bg_hover(), theme::select_border())
}

fn tinted_button(
    id: impl Into<gpui::ElementId>,
    label: &str,
    color: Rgba,
) -> gpui::Stateful<gpui::Div> {
    filled_button(id, label, theme::tint(color, 0.14), theme::tint(color, 0.26)).text_color(color)
}

fn filled_button(
    id: impl Into<gpui::ElementId>,
    label: &str,
    fill: Rgba,
    hover: Rgba,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_none()
        .px_3()
        .py_1()
        .rounded_md()
        .bg(fill)
        .hover(move |d| d.bg(hover))
        .cursor_pointer()
        .child(SharedString::from(label.to_string()))
}

fn color_of(name: &str) -> Rgba {
    match name {
        "muted" => theme::muted(),
        "accent" => theme::accent(),
        "green" => theme::green(),
        "yellow" => theme::yellow(),
        "orange" => theme::orange(),
        "red" => theme::red(),
        "violet" => theme::violet(),
        "aqua" => theme::aqua(),
        _ => theme::fg(),
    }
}

impl Render for Genie {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_terminal_focus(window, cx);
        let expanded = self.has_results();
        let layout = self.layout();
        let screen = panel::screen();
        let width = self.width();
        // A list has no height of its own, and the menu and palette are lists.
        let listing = self.platform.menu.is_some()
            || self.palette().is_some()
            || self.front().is_some() && self.view.as_ref().is_some_and(|v| v.fills());
        let fit = layout.height == Height::Fit && !listing;
        let (body, body_name) = if let Some(menu) = self.draw_menu(cx) {
            (menu, "menu".to_string())
        } else if let Some(items) = self.palette() {
            (self.draw_list(items, |this, item, cx| this.act(item.clone(), None, cx), cx), "palette".into())
        } else if let Some(view) = self.view.clone() {
            let owner = self.front().unwrap_or_default();
            let drawn = self.draw_tree(&view, &mut Scope { width: width - 60., ..Scope::new(&owner) }, cx);
            // Lists and terminals scroll themselves.
            let drawn = match view.fills() {
                true => drawn,
                false => div()
                    .id("view")
                    .w_full()
                    .map(|d| if fit { d.min_h_0() } else { d.h_full() })
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .child(drawn)
                    .into_any_element(),
            };
            (drawn, format!("view-{owner}"))
        } else {
            (self.draw_chat(0, cx).when(!fit, |d| d.flex_1()).into_any_element(), "chat".into())
        };
        let preview = if self.platform.menu.is_some() { None } else { self.draw_preview(cx) };
        // While Claude works, a file is often half edited. Say so quietly; if
        // it is still broken afterwards, that is a problem.
        let mut unsettled = None;
        let mut problems: Vec<String> = vec![];
        if self.busy && !self.broken.is_empty() {
            let names: Vec<_> = self.broken.keys().map(|n| format!("{n}.lua")).collect();
            unsettled = Some(format!("Claude is editing {}; using the last version that worked", names.join(", ")));
        } else {
            problems.extend(self.broken.iter().map(|(name, e)| format!("{name}.lua: {}", brief(e))));
        }
        problems.extend(self.fault.as_deref().map(brief));
        problems.extend(self.notice.clone());
        problems.extend(self.platform.key_problems.iter().cloned());
        let (left, right) = self.footer();
        let top = self.draw_widgets(Place::Top, cx);
        let usual = if let Height::Points(height) = layout.height { height } else { HEIGHT };
        let full = (usual + self.top_room()).min(screen.room().1);
        let fixed = expanded && !fit;
        let placed = self.placed.clone();
        // On the way to a new size, lay things out for where it is going, so
        // that text does not wrap differently at every step. The height may
        // follow along, except that terminals are told of every size.
        // That goes for the first frame too, before it has begun to move.
        let off = |a: f32, b: f32| (a - b).abs() > 0.5;
        let sliding = placed.borrow().as_ref().is_some_and(Slide::moving)
            || panel::frame().is_some_and(|f| off(f.width, width) || fixed && off(f.height, full));
        let terminals = self.view.as_ref().is_some_and(|v| !v.terminals().is_empty());
        let still = self.still;
        let mut bar: Vec<_> = self.draw_selection(cx).into_iter().collect();
        bar.extend(self.draw_widgets(Place::Bar, cx));
        let footer_widgets = self.draw_widgets(Place::Footer, cx);

        // The prompt, with the line between it and the results. Always drawn,
        // and the same whichever side it is on.
        let input = div()
                    .debug_selector(|| "prompt".into())
                    .flex_none()
                    .px_4()
                    .py_3()
                    .flex()
                    .items_start()
                    .gap_3()
                    .text_size(theme::sz(17.))
                    .child(self.draw_toggle(cx))
                    .child(div().flex_1().min_w_0().flex().pt(theme::sz(3.)).child(self.input.clone()));
        let rule = self.draw_rule();
        let widgets = (!bar.is_empty()).then(|| {
            div()
                        .id("widgets")
                        .flex_none()
                        .overflow_x_scroll()
                        .px_4()
                        .py_1()
                        .flex()
                        .items_center()
                        .gap_4()
                        .border_b_1()
                        .border_color(theme::border())
                        .text_size(theme::sz(12.))
                        .children(bar)
        });
        let mut prompt = Some(if layout.input_below {
            div().flex_none().flex().flex_col().children(widgets).child(rule).child(input)
        } else {
            div().flex_none().flex().flex_col().child(input).child(rule).children(widgets)
        });

        let content = div()
            .relative()
            .map(|d| if sliding { d.w(px(width)) } else { d.w_full() })
            .when(fixed, |d| if sliding && terminals { d.h(px(full)) } else { d.h_full() })
            .flex_none()
            .flex()
            .flex_col()
            // Fit the window to its contents: full height with results,
            // otherwise however tall the input and footer turn out to be.
            .child(
                canvas(
                    move |bounds, window, cx| {
                        let height = if fixed { full } else { f32::from(bounds.size.height.ceil()) };
                        let height = height.min(screen.room().1);
                        let now = window.viewport_size();
                        let off = |now: gpui::Pixels, wanted: f32| (f32::from(now) - wanted).abs() > 0.5;
                        let mut slide = placed.borrow_mut();
                        let reason = (layout, width, height);
                        let changed = slide.as_ref().is_none_or(|s| s.reason != reason);
                        if changed || slide.as_ref().is_some_and(|s| !s.landed) || off(now.height, height) || off(now.width, width) {
                            let to = || layout.frame(&screen, (width, height), full);
                            if changed {
                                // From wherever it is, even halfway somewhere else.
                                let from = panel::frame().filter(|_| !still);
                                *slide = Some(Slide::new(reason, from.unwrap_or_else(to), to(), !layout.input_below));
                            }
                            let slide = slide.as_mut().unwrap();
                            let (frame, done) = slide.step();
                            slide.landed = done;
                            if !done {
                                window.request_animation_frame();
                            }
                            window.defer(cx, move |window, cx| panel::place(frame, window, cx));
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .children(top)
            .when(!layout.input_below, |d| d.children(prompt.take()))
            .when(expanded, |d| {
                let list = div().flex_1().min_w_0().when(!fit, |d| d.h_full()).flex().flex_col().child(body);
                let row = div()
                    .map(|d| match fit {
                        // Room is kept for the prompt and footer.
                        true => d.max_h(px((screen.room().1 - 180.).max(100.))),
                        false => d.flex_1(),
                    })
                    .min_h_0()
                    .p_2()
                    .flex()
                    .overflow_hidden()
                    .child(list)
                    .children(preview);
                d.child(self.appear(row, body_name))
            })
            .children(self.draw_reply(cx))
            .children(self.draw_shortcuts(cx))
            .children(unsettled.map(|text| {
                div()
                    .flex_none()
                    .px_4()
                    .py_1()
                    .text_size(theme::sz(12.))
                    .text_color(theme::muted())
                    .child(text)
            }))
            .when(!problems.is_empty(), |d| {
                d.child(
                    div()
                        .id("problems")
                        .flex_none()
                        .max_h(theme::sz(110.))
                        .overflow_y_scroll()
                        .px_4()
                        .py_2()
                        .bg(theme::del_bg())
                        .text_size(theme::sz(12.))
                        .child(problems.join("\n")),
                )
            })
            .children(prompt)
            .children(self.draw_widget_menu(cx))
            .children(self.draw_approval(cx))
            .child(
                div()
                    .debug_selector(|| "footer".into())
                    .flex_none()
                    .px_4()
                    .py_2()
                    .flex()
                    .justify_between()
                    .gap_4()
                    .bg(theme::bg_dark())
                    .text_size(theme::sz(12.))
                    .text_color(theme::muted())
                    .items_center()
                    .child(div().flex_1().min_w_0().truncate().child(left))
                    .child(
                        div()
                            .id("footer-widgets")
                            .min_w_0()
                            .max_w(theme::sz(340.))
                            .overflow_x_scroll()
                            .flex()
                            .items_center()
                            .gap_3()
                            .children(footer_widgets),
                    )
                    .child(div().flex_none().child(right))
                    .when(!self.widgets.is_empty(), |d| {
                        d.child(
                            div()
                                .id("widget-menu-button")
                                .flex_none()
                                .cursor_pointer()
                                .hover(|d| d.text_color(theme::fg()))
                                .child("⋯")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.widget_menu = !this.widget_menu;
                                    cx.notify();
                                })),
                        )
                    }),
            );

        div()
            .size_full()
            .flex()
            .flex_col()
            .when(sliding && layout.input_below, |d| d.justify_end())
            .overflow_hidden()
            .bg(theme::bg())
            .text_color(theme::fg())
            .font_family(theme::UI_FONT)
            .text_size(theme::sz(14.))
            .on_action(cx.listener(|this, _: &Stop, _, _| {
                if !this.stop_command() {
                    this.redrawn = true; // stopped means stopped
                    this.claude.interrupt()
                }
            }))
            .on_action(cx.listener(|this, _: &NewChat, _, cx| this.new_chat(cx)))
            .on_action(cx.listener(|this, _: &Actions, _, cx| this.toggle_menu(cx)))
            .on_action(cx.listener(|this, _: &TypeInTerminal, _, cx| this.toggle_terminal(cx)))
            .on_action(cx.listener(|this, _: &HoldLayout, _, cx| {
                this.hold_layout = !this.hold_layout;
                let _ = match this.hold_layout {
                    true => std::fs::write(hold_layout_file(), ""),
                    false => std::fs::remove_file(hold_layout_file()),
                };
                cx.notify();
            }))
            .key_context(self.arrows_context().as_str())
            .on_key_down(cx.listener(|this, event, _, cx| this.key_down(event, cx)))
            .child(content)
    }
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;
