//! Runs one extension in its own sandboxed Luau VM.
//!
//! An extension cannot reach the system: it queues `Effect`s, and the app
//! decides what to do with them. Effects are only accepted from handlers,
//! never while loading or drawing.

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

use mlua::{Function, Lua, LuaSerdeExt, Table, Value, VmState};

use crate::db::{self, Db};
use crate::layout::Layout;
use crate::{
    node::{self, Item, Node},
    paths, terminal,
};

const BUDGET: Duration = Duration::from_millis(250);
const MEMORY: usize = 64 * 1024 * 1024;

/// Plenty for text output, and stops a runaway command filling memory.
const MAX_LINES: usize = 20_000;

/// A command an extension asked for.
pub struct Run {
    pub argv: Vec<String>,
    pub callback: Option<Function>,
    /// Starting another run with the same key cancels this one.
    pub latest: Option<String>,
    pub max_lines: usize,
    /// Who asked; the callback acts for them too.
    pub origin: Origin,
    /// It is for a terminal, rather than for its output.
    pub job: Option<Job>,
}

/// What to do with a terminal that needs the person's approval, as running
/// its program would.
pub enum Job {
    Start { id: String, cwd: Option<String> },
    Send { id: String, text: String },
}

/// And what does not.
pub enum TerminalDo {
    Stop(String),
    Select(String),
    Focus(String),
}

/// On whose behalf extension code runs, which limits what it may do.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Origin {
    /// A key or click.
    User,
    /// A timer, event, query or preview: nobody asked for anything.
    Background,
    /// Claude called it as a tool; replies go to this call.
    Tool(u64),
}

impl Origin {
    fn permits(self, effect: &Effect) -> Result<(), &'static str> {
        use Effect::*;
        match self {
            Origin::User => Ok(()),
            Origin::Background | Origin::Tool(_) if matches!(effect, Terminal(_) | self::Effect::Run(self::Run { job: Some(_), .. })) => {
                Err("terminals can only be started, typed into or stopped by a key or click")
            }
            Origin::Background if matches!(effect, Run(_) | Cancel(_) | Notify(_) | Remove) => Ok(()),
            Origin::Background => Err("background code may only use genie.run, genie.cancel, \
                genie.notify and genie.remove; anything else needs a key or click"),
            Origin::Tool(_)
                if matches!(effect, Run(_) | Cancel(_) | Notify(_) | Reply(..) | OpenExtension(_)) =>
            {
                Ok(())
            }
            Origin::Tool(_) => Err("a tool call may only use genie.run, genie.cancel, \
                genie.notify, genie.reply and genie.open_extension"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// Above the input: the one place with room for several rows.
    Top,
    Bar,
    Footer,
    /// Its own small window, which stays when genie hides.
    Float,
    /// Text in the macOS menu bar.
    MenuBar,
}

impl Place {
    /// On screen even when genie is not, so it keeps refreshing.
    pub fn outlives_panel(self) -> bool {
        matches!(self, Place::Float | Place::MenuBar)
    }
}

/// Feeds items into search and to Claude.
#[derive(Debug)]
pub struct Source {
    pub filtered: bool,
    on_query: Option<Function>,
    items: Function,
}

/// Something to do with an item of one of these kinds (`*` for any).
#[derive(Debug)]
pub struct Action {
    pub name: String,
    pub title: String,
    pub kinds: Vec<String>,
    /// Runs it on the selected item, when that is of one of these kinds.
    pub key: Option<String>,
    pub tool: Option<String>,
    run: Function,
}

/// A shortcut that works only while this extension's view is in front.
#[derive(Debug)]
pub struct Key {
    pub key: String,
    pub title: String,
    when: Option<Function>,
    run: Function,
}

impl Key {
    pub fn conditional(&self) -> bool {
        self.when.is_some()
    }
}

#[derive(Debug)]
pub struct Command {
    pub name: String,
    pub title: String,
    pub key: Option<String>,
    /// What it does, in words for Claude. Without this Claude cannot call it.
    pub tool: Option<String>,
    run: Function,
}

#[derive(Debug)]
pub struct Preview {
    pub kinds: Vec<String>,
    load: Option<Function>,
    view: Function,
}

/// Runs on a timer even while genie is hidden.
#[derive(Debug)]
pub struct Watch {
    pub every: Duration,
    run: Function,
}

pub fn covers(kinds: &[String], kind: &str) -> bool {
    !kind.is_empty() && kinds.iter().any(|k| k == kind || k == "*")
}

pub const EVENTS: &[&str] = &["shown", "hidden", "app_changed", "claude_done", "terminal_ended"];
const MIN_WATCH: f64 = 15.;

/// A small view that stays on screen in every mode.
#[derive(Debug)]
pub struct Widget {
    pub place: Place,
    pub every: Option<Duration>,
    /// For `top`: how tall it may get before it scrolls.
    pub height: f32,
    view: Function,
    refresh: Option<Function>,
}

const MIN_EVERY: f64 = 1.;
pub const TOP_HEIGHT: f32 = 150.;

pub enum Effect {
    Run(Run),
    Cancel(String),
    Terminal(TerminalDo),
    OpenExtension(String),
    SetMode { ai: bool },
    /// Ask every source about this text; `genie.results()` then has them.
    Query(String),
    Act { item: Box<Item>, action: Option<String> },
    Notify(String),
    Reply(u64, String),
    /// Delete this extension's own file.
    Remove,
    Open(String),
    Copy(String),
    Ask(String),
    SetInput(String),
    Close,
    Hide,
    /// Forget the conversation and begin another, as cmd-n does.
    NewChat,
}

#[derive(Debug, PartialEq)]
pub enum Submit {
    Handled,
    Prompt(String),
}

thread_local! {
    /// Name and title of every loaded extension, for `genie.extensions()`.
    static INSTALLED: RefCell<Vec<(String, String)>> = const { RefCell::new(vec![]) };
    /// What the sources found, for `genie.results()`.
    static RESULTS: RefCell<Vec<Item>> = const { RefCell::new(vec![]) };
    /// The app in use behind genie: name and bundle id.
    static FRONTMOST: RefCell<(String, String)> = const { RefCell::new((String::new(), String::new())) };
}

pub fn set_results(items: Vec<Item>) {
    RESULTS.set(items);
}

pub fn set_frontmost(app: (String, String)) {
    FRONTMOST.set(app);
}

pub fn set_installed(extensions: Vec<(String, String)>) {
    INSTALLED.set(extensions);
}

struct Shared {
    name: String,
    deadline: Cell<Instant>,
    in_handler: Cell<bool>,
    origin: Cell<Origin>,
    /// Whose behalf the latest handler ran on.
    last: Cell<Origin>,
    /// Only text modes may read what other extensions' sources found.
    is_mode: Cell<bool>,
    /// `require` works only while loading, so that `source` is complete.
    loading: Cell<bool>,
    /// The text of every module loaded, in order.
    modules: RefCell<String>,
    effects: RefCell<Vec<Effect>>,
    /// Open if the extension has a `schema`.
    db: RefCell<Option<Db>>,
}

impl Shared {
    fn with_db<R>(&self, f: impl FnOnce(&Db) -> mlua::Result<R>) -> mlua::Result<R> {
        if self.loading.get() {
            return Err(mlua::Error::runtime("genie.db works in functions, not while the file is loading"));
        }
        let db = self.db.borrow();
        let db = db.as_ref().ok_or_else(|| {
            mlua::Error::runtime("genie.db needs `schema`, a list of SQL steps, in the extension's table")
        })?;
        db.give(self.deadline.get().saturating_duration_since(Instant::now()));
        f(db)
    }

    fn push(&self, effect: Effect) -> mlua::Result<()> {
        if !self.in_handler.get() {
            return Err(mlua::Error::runtime(
                "genie.* actions only work inside handlers, not while loading or in view()",
            ));
        }
        self.origin.get().permits(&effect).map_err(mlua::Error::runtime)?;
        self.effects.borrow_mut().push(effect);
        Ok(())
    }
}

pub struct Extension {
    pub title: String,
    /// The file and every module it loads: what an approval covers.
    pub source: String,
    pub uses_modules: bool,
    /// A text mode: offered by the toggle beside the input.
    pub is_mode: bool,
    /// Shrink the window to the input when the view is blank.
    pub collapse: bool,
    /// Let what it draws move, rather than jump.
    pub animate: bool,
    /// False for an extension that is only a widget.
    pub has_view: bool,
    /// Shown inside the conversation rather than opened.
    pub inline: bool,
    pub widget: Option<Widget>,
    pub finds: Option<Source>,
    pub actions: Vec<Action>,
    pub commands: Vec<Command>,
    pub keys: Vec<Key>,
    pub preview: Option<Preview>,
    pub watch: Option<Watch>,
    events: HashMap<String, Function>,
    /// State keys kept when genie quits.
    persist: Vec<String>,
    lua: Lua,
    def: Table,
    state: Table,
    shared: Rc<Shared>,
}

fn app_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = [
        "/Applications",
        "/Applications/Utilities",
        "/System/Applications",
        "/System/Applications/Utilities",
    ]
    .iter()
    .map(PathBuf::from)
    .collect();
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join("Applications"));
    }
    dirs
}

pub fn installed_apps() -> Vec<(String, String)> {
    let mut apps: Vec<_> = app_dirs()
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "app"))
        .filter_map(|p| {
            Some((p.file_stem()?.to_str()?.to_string(), p.to_str()?.to_string()))
        })
        .collect();
    apps.sort_by_key(|(name, _)| name.to_lowercase());
    apps
}

/// Web pages and installed apps only: anything else could run a stray file.
pub fn may_open(target: &str) -> bool {
    target.starts_with("https://")
        || target.starts_with("http://")
        || (target.ends_with(".app")
            && Path::new(target).parent().is_some_and(|p| app_dirs().iter().any(|d| d == p)))
}

fn terminal_api(lua: &Lua, shared: &Rc<Shared>) -> mlua::Result<Table> {
    let api = lua.create_table()?;
    let run = |argv, job, origin| {
        Effect::Run(Run { argv, callback: None, latest: None, max_lines: 0, origin, job: Some(job) })
    };
    let s = shared.clone();
    api.set(
        "start",
        lua.create_function(move |_, (id, argv, options): (String, Option<Vec<String>>, Option<Table>)| {
            let argv = argv.unwrap_or_else(terminal::shell);
            if argv.first().is_none_or(|p| p.is_empty()) {
                return Err(mlua::Error::runtime("genie.terminal.start needs an id and { program, args... }"));
            }
            let cwd = options.map(|o| o.get::<Option<String>>("cwd")).transpose()?.flatten();
            if cwd.as_ref().is_some_and(|c| !c.starts_with('/')) {
                return Err(mlua::Error::runtime("genie.terminal.start: `cwd` must be a full path; see genie.home"));
            }
            s.push(run(argv, Job::Start { id, cwd }, s.origin.get()))
        })?,
    )?;
    let s = shared.clone();
    api.set(
        "send",
        lua.create_function(move |_, (id, text): (String, String)| {
            // The program it would be typed into is what needs approval.
            let argv = terminal::get(&s.name, &id).map(|t| t.argv.clone());
            let argv = argv.ok_or_else(|| mlua::Error::runtime(format!("there is no terminal `{id}`; start it first")))?;
            s.push(run(argv, Job::Send { id, text }, s.origin.get()))
        })?,
    )?;
    let simple: [(&str, fn(String) -> TerminalDo); 3] =
        [("stop", TerminalDo::Stop), ("select", TerminalDo::Select), ("focus", TerminalDo::Focus)];
    for (name, make) in simple {
        let s = shared.clone();
        api.set(name, lua.create_function(move |_, id: String| s.push(Effect::Terminal(make(id))))?)?;
    }
    let s = shared.clone();
    api.set(
        "list",
        lua.create_function(move |lua, ()| {
            let out = lua.create_table()?;
            let current = terminal::current(&s.name);
            for terminal in terminal::all(&s.name) {
                let row = lua.create_table()?;
                row.set("id", terminal.id.as_str())?;
                row.set("title", terminal.title())?;
                row.set("running", terminal.running())?;
                if let terminal::Status::Ended(code) = terminal.status() {
                    row.set("code", code)?;
                }
                row.set("current", current.as_ref() == Some(&terminal.id))?;
                out.push(row)?;
            }
            Ok(out)
        })?,
    )?;
    let s = shared.clone();
    api.set(
        "read",
        lua.create_function(move |_, (id, lines): (String, Option<usize>)| {
            Ok(terminal::get(&s.name, &id).map(|t| t.text(lines.map(|l| l.clamp(1, 2_000)))))
        })?,
    )?;
    Ok(api)
}

fn install_api(lua: &Lua, shared: &Rc<Shared>) -> mlua::Result<()> {
    let api = lua.create_table()?;
    let s = shared.clone();
    api.set(
        "run",
        lua.create_function(move |_, (argv, callback, options): (Vec<String>, Option<Function>, Option<Table>)| {
            if argv.first().is_none_or(|p| p.is_empty()) {
                return Err(mlua::Error::runtime("genie.run needs { program, args... }"));
            }
            let (latest, max_lines) = match options {
                Some(o) => (o.get("latest")?, o.get::<Option<usize>>("max_lines")?),
                None => (None, None),
            };
            let max_lines = max_lines.unwrap_or(MAX_LINES).min(MAX_LINES);
            let origin = s.origin.get();
            s.push(Effect::Run(Run { argv, callback, latest, max_lines, origin, job: None }))
        })?,
    )?;
    let s = shared.clone();
    api.set(
        "open",
        lua.create_function(move |_, target: String| {
            if !may_open(&target) {
                return Err(mlua::Error::runtime(
                    "genie.open takes an http(s) URL or a path from genie.apps()",
                ));
            }
            s.push(Effect::Open(target))
        })?,
    )?;
    let text_actions: [(&str, fn(String) -> Effect); 7] = [
        ("copy", Effect::Copy),
        ("ask", Effect::Ask),
        ("set_input", Effect::SetInput),
        ("cancel", Effect::Cancel),
        ("query", Effect::Query),
        ("notify", Effect::Notify),
        ("open_extension", Effect::OpenExtension),
    ];
    for (name, make) in text_actions {
        let s = shared.clone();
        api.set(name, lua.create_function(move |_, text: String| s.push(make(text)))?)?;
    }
    let storage = lua.create_table()?;
    let s = shared.clone();
    storage.set(
        "query",
        lua.create_function(move |lua, (sql, args): (String, mlua::MultiValue)| {
            s.with_db(|db| db.query(lua, &sql, &args))
        })?,
    )?;
    let s = shared.clone();
    storage.set(
        "exec",
        lua.create_function(move |_, (sql, args): (String, mlua::MultiValue)| {
            if !s.in_handler.get() {
                return Err(mlua::Error::runtime(
                    "genie.db.exec only works inside handlers; view() and items() may only use genie.db.query",
                ));
            }
            s.with_db(|db| db.exec(&sql, &args).map_err(mlua::Error::runtime))
        })?,
    )?;
    api.set("db", storage)?;
    api.set("terminal", terminal_api(lua, shared)?)?;
    let s = shared.clone();
    api.set("close", lua.create_function(move |_, ()| s.push(Effect::Close))?)?;
    let s = shared.clone();
    api.set("hide", lua.create_function(move |_, ()| s.push(Effect::Hide))?)?;
    let s = shared.clone();
    api.set("new_chat", lua.create_function(move |_, ()| s.push(Effect::NewChat))?)?;
    let s = shared.clone();
    api.set("remove", lua.create_function(move |_, ()| s.push(Effect::Remove))?)?;
    let s = shared.clone();
    api.set(
        "reply",
        lua.create_function(move |_, text: String| match s.origin.get() {
            Origin::Tool(call) => s.push(Effect::Reply(call, text)),
            _ => Ok(()), // the same command, run by a person
        })?,
    )?;
    let s = shared.clone();
    api.set(
        "act",
        lua.create_function(move |_, (item, action): (Table, Option<String>)| {
            let item = Item::parse(&item, "genie.act").map_err(mlua::Error::runtime)?;
            s.push(Effect::Act { item: Box::new(item), action })
        })?,
    )?;
    let s = shared.clone();
    api.set(
        "results",
        lua.create_function(move |lua, ()| {
            if !s.is_mode.get() {
                return Err(mlua::Error::runtime("genie.results is only for text modes"));
            }
            let out = lua.create_table()?;
            RESULTS.with_borrow(|items| items.iter().try_for_each(|i| out.push(i.to_lua(lua)?)))?;
            Ok(out)
        })?,
    )?;
    api.set(
        "frontmost",
        lua.create_function(|lua, ()| {
            let (name, bundle) = FRONTMOST.with_borrow(Clone::clone);
            let app = lua.create_table()?;
            app.set("app", name)?;
            app.set("bundle", bundle)?;
            Ok(app)
        })?,
    )?;
    let s = shared.clone();
    api.set(
        "set_mode",
        lua.create_function(move |_, mode: String| match mode.as_str() {
            "ai" => s.push(Effect::SetMode { ai: true }),
            "text" => s.push(Effect::SetMode { ai: false }),
            _ => Err(mlua::Error::runtime("genie.set_mode takes \"ai\" or \"text\"")),
        })?,
    )?;
    api.set("home", std::env::var("HOME").unwrap_or_default())?;
    api.set(
        "extensions",
        lua.create_function(|lua, ()| {
            let out = lua.create_table()?;
            for (name, title) in INSTALLED.with_borrow(Clone::clone) {
                let extension = lua.create_table()?;
                extension.set("name", name)?;
                extension.set("title", title)?;
                out.push(extension)?;
            }
            Ok(out)
        })?,
    )?;
    api.set(
        "apps",
        lua.create_function(|lua, ()| {
            let out = lua.create_table()?;
            for (name, path) in installed_apps() {
                let app = lua.create_table()?;
                app.set("name", name)?;
                app.set("path", path)?;
                out.push(app)?;
            }
            Ok(out)
        })?,
    )?;
    api.set(
        "json",
        lua.create_function(|lua, text: String| {
            let value: serde_json::Value =
                serde_json::from_str(&text).map_err(mlua::Error::external)?;
            // null becomes nil, so `if x.field then` works as expected.
            lua.to_value_with(
                &value,
                mlua::serde::SerializeOptions::new()
                    .serialize_none_to_null(false)
                    .serialize_unit_to_null(false),
            )
        })?,
    )?;
    lua.globals().set("genie", api)
}

/// `require "name"` loads `lib/name.lua` from the extensions directory, in this
/// same sandbox. Its text joins the extension's own for approvals.
fn install_require(lua: &Lua, shared: &Rc<Shared>) -> mlua::Result<()> {
    let s = shared.clone();
    let cache = lua.create_table()?;
    let require = lua.create_function(move |lua, name: String| {
        let error = |text: String| Err(mlua::Error::runtime(text));
        if !s.loading.get() {
            return error("require only works at the top of a file, not inside functions".into());
        }
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) {
            return error(format!("require: `{name}` is not a module name"));
        }
        let cached: Value = cache.get(name.as_str())?;
        match cached {
            Value::Nil => {}
            Value::Boolean(false) => return error(format!("require: `{name}` loads itself")),
            value => return Ok(value),
        }
        let path = paths::extensions().join("lib").join(format!("{name}.lua"));
        let text = std::fs::read_to_string(&path)
            .map_err(|e| mlua::Error::runtime(format!("require: lib/{name}.lua: {e}")))?;
        s.modules.borrow_mut().push_str(&format!("\n--[[ lib/{name}.lua ]]\n{text}"));
        cache.set(name.as_str(), false)?;
        let value: Value = lua.load(&text).set_name(format!("=lib/{name}.lua")).eval()?;
        let value = if value.is_nil() { Value::Boolean(true) } else { value };
        cache.set(name.as_str(), &value)?;
        Ok(value)
    })?;
    lua.globals().set("require", require)
}

fn part<T>(
    def: &Table,
    key: &str,
    f: impl FnOnce(&Table) -> mlua::Result<T>,
) -> Result<Option<T>, String> {
    let table = def.get::<Option<Table>>(key).map_err(|_| format!("`{key}` must be a table"))?;
    table.map(|t| f(&t).map_err(|e| format!("{key}: {e}"))).transpose()
}

fn parts<T>(
    def: &Table,
    key: &str,
    f: impl Fn(&Table) -> mlua::Result<T>,
) -> Result<Vec<T>, String> {
    let list = def.get::<Option<Table>>(key).map_err(|_| format!("`{key}` must be a list"))?;
    let Some(list) = list else { return Ok(vec![]) };
    list.sequence_values::<Table>()
        .enumerate()
        .map(|(i, t)| t.and_then(|t| f(&t)).map_err(|e| format!("{key}[{}]: {e}", i + 1)))
        .collect()
}

fn parse_widget(t: &Table) -> Result<Widget, String> {
    let bad = |key: &str, e: mlua::Error| format!("widget.{key}: {e}");
    let place = match t.get::<Option<String>>("place").map_err(|e| bad("place", e))?.as_deref() {
        None | Some("bar") => Place::Bar,
        Some("top") => Place::Top,
        Some("footer") => Place::Footer,
        Some("float") => Place::Float,
        Some("menubar") => Place::MenuBar,
        Some(other) => return Err(format!("widget.place is \"top\", \"bar\", \"footer\", \"float\" or \"menubar\", not `{other}`")),
    };
    let every = t.get::<Option<f64>>("every").map_err(|e| bad("every", e))?;
    let refresh = t.get::<Option<Function>>("refresh").map_err(|e| bad("refresh", e))?;
    if every.is_some() && refresh.is_none() {
        return Err("widget.every needs widget.refresh".into());
    }
    let height = t.get::<Option<f32>>("height").map_err(|e| bad("height", e))?;
    if height.is_some() && place != Place::Top {
        return Err("widget.height is only for place = \"top\"".into());
    }
    let height = height.unwrap_or(TOP_HEIGHT);
    if !(60. ..=400.).contains(&height) {
        return Err("widget.height must be from 60 to 400".into());
    }
    Ok(Widget {
        place,
        height,
        // Written so that NaN falls to the minimum too.
        every: every.map(|s| Duration::from_secs_f64(s.max(MIN_EVERY).min(86_400.))),
        view: t.get("view").map_err(|_| "a widget needs a `view` function")?,
        refresh,
    })
}

impl Extension {
    /// Load and draw once, so an extension that loads is known to render.
    /// `carried` is the previous version's state, laid over the new defaults.
    pub fn load(
        name: &str,
        source: &str,
        carried: Option<serde_json::Value>,
    ) -> Result<Self, String> {
        Self::load_with(name, source, carried, &db::Place::Memory)
    }

    /// As `load`, but with the extension's real database. Changes to that are
    /// kept only if loading succeeds.
    pub fn load_with(
        name: &str,
        source: &str,
        carried: Option<serde_json::Value>,
        storage: &db::Place,
    ) -> Result<Self, String> {
        let shared = Rc::new(Shared {
            name: name.to_string(),
            deadline: Cell::new(Instant::now() + BUDGET),
            in_handler: Cell::new(false),
            origin: Cell::new(Origin::User),
            last: Cell::new(Origin::User),
            is_mode: Cell::new(false),
            loading: Cell::new(true),
            modules: RefCell::default(),
            effects: RefCell::default(),
            db: RefCell::default(),
        });
        let build = || -> mlua::Result<(Lua, Table, Table)> {
            let lua = Lua::new();
            lua.set_memory_limit(MEMORY)?;
            install_api(&lua, &shared)?;
            lua.load(include_str!("prelude.luau")).set_name("=prelude").exec()?;
            install_require(&lua, &shared)?;
            lua.sandbox(true)?;
            let s = shared.clone();
            lua.set_interrupt(move |_| {
                if Instant::now() > s.deadline.get() {
                    return Err(mlua::Error::runtime("took too long; handlers must be quick"));
                }
                Ok(VmState::Continue)
            });
            let def: Table = lua.load(source).set_name(format!("={name}.lua")).eval()?;
            let state = def.get::<Option<Table>>("state")?.map_or_else(|| lua.create_table(), Ok)?;
            if let Some(serde_json::Value::Object(old)) = carried {
                for (key, value) in old {
                    state.set(key, lua.to_value(&value)?)?;
                }
            }
            Ok((lua, def, state))
        };
        let (lua, def, state) = build().map_err(|e| e.to_string())?;
        let title = def
            .get::<Option<String>>("title")
            .map_err(|e| e.to_string())?
            .unwrap_or_else(|| name.to_string());
        let flag = |key: &str, default: bool| match def.get::<Value>(key) {
            Ok(Value::Nil) => Ok(default),
            Ok(Value::Boolean(b)) => Ok(b),
            _ => Err(format!("`{key}` must be true or false")),
        };
        let (is_mode, collapse) = (flag("mode", false)?, flag("collapse", true)?);
        let schema: Option<Vec<String>> =
            def.get("schema").map_err(|e| format!("schema must be a list of SQL steps: {e}"))?;
        if let Some(schema) = schema {
            *shared.db.borrow_mut() = Some(Db::open(storage, &schema)?);
        }
        shared.loading.set(false);
        shared.is_mode.set(is_mode);
        let uses_modules = !shared.modules.borrow().is_empty();
        let source = format!("{source}{}", shared.modules.borrow());
        let widget = match def.get::<Value>("widget") {
            Ok(Value::Nil) => None,
            Ok(Value::Table(t)) => Some(parse_widget(&t)?),
            _ => return Err("`widget` must be a table".into()),
        };
        let has_view = def.contains_key("view").map_err(|e| e.to_string())?;
        let events: HashMap<String, Function> =
            def.get::<Option<_>>("on").map_err(|e| format!("on: {e}"))?.unwrap_or_default();
        if let Some(unknown) = events.keys().find(|k| !EVENTS.contains(&k.as_str())) {
            return Err(format!("on.{unknown}: unknown event; use {}", EVENTS.join(", ")));
        }
        let ext = Extension {
            title,
            source,
            uses_modules,
            is_mode,
            collapse,
            animate: flag("animate", true)?,
            has_view,
            inline: flag("inline", false)?,
            widget,
            finds: part(&def, "source", |t| {
                Ok(Source {
                    filtered: t.get::<Option<bool>>("filtered")?.unwrap_or(false),
                    on_query: t.get("on_query")?,
                    items: t.get("items")?,
                })
            })?,
            actions: parts(&def, "actions", |t| {
                Ok(Action {
                    name: t.get("name")?,
                    title: t.get("title")?,
                    kinds: t.get("kinds")?,
                    key: t.get("key")?,
                    tool: t.get("tool")?,
                    run: t.get("run")?,
                })
            })?,
            commands: parts(&def, "commands", |t| {
                Ok(Command {
                    name: t.get("name")?,
                    title: t.get("title")?,
                    key: t.get("key")?,
                    tool: t.get("tool")?,
                    run: t.get("run")?,
                })
            })?,
            keys: parts(&def, "keys", |t| {
                Ok(Key {
                    key: t.get("key")?,
                    title: t.get("title")?,
                    when: t.get("when")?,
                    run: t.get("run")?,
                })
            })?,
            preview: part(&def, "preview", |t| {
                Ok(Preview { kinds: t.get("kinds")?, load: t.get("load")?, view: t.get("view")? })
            })?,
            watch: part(&def, "watch", |t| {
                let every = t.get::<f64>("every")?.max(MIN_WATCH).min(86_400.);
                Ok(Watch { every: Duration::from_secs_f64(every), run: t.get("run")? })
            })?,
            events,
            persist: def
                .get::<Option<_>>("persist")
                .map_err(|e| format!("persist must be a list of state keys: {e}"))?
                .unwrap_or_default(),
            lua,
            def,
            state,
            shared,
        };
        if !has_view && !ext.keys.is_empty() {
            return Err("`keys` work while a `view` is in front, and there is none; \
                give a command a `key` instead".into());
        }
        for key in ["on_change", "on_submit", "on_arrow", "context"] {
            ext.input::<Function>(key)?;
        }
        for key in ["placeholder", "submit_label", "label", "icon", "color"] {
            ext.input::<String>(key)?;
        }
        ext.def.get::<Option<Function>>("on_open").map_err(|e| format!("on_open: {e}"))?;
        if is_mode && !ext.takes_text() {
            return Err("a mode needs input.on_change or input.on_submit".into());
        }
        // Without a widget either, this reports the missing view.
        let useful = ext.widget.is_some()
            || ext.finds.is_some()
            || ext.preview.is_some()
            || ext.watch.is_some()
            || !(ext.actions.is_empty() && ext.commands.is_empty() && ext.events.is_empty());
        if has_view || is_mode || !useful {
            ext.view()?;
        }
        ext.widget_view()?;
        ext.found("")?;
        if let Some(db) = ext.shared.db.borrow().as_ref() {
            db.finish(true)?;
        }
        Ok(ext)
    }

    fn enter<R>(&self, handler: bool, f: impl FnOnce() -> mlua::Result<R>) -> Result<R, String> {
        self.shared.deadline.set(Instant::now() + BUDGET);
        self.shared.in_handler.set(handler);
        if handler {
            self.shared.last.set(self.shared.origin.get());
        }
        let mut result = f().map_err(|e| e.to_string());
        self.shared.in_handler.set(false);
        // A handler's writes are kept together or not at all.
        if handler && let Some(db) = self.shared.db.borrow().as_ref() {
            let finished = db.finish(result.is_ok());
            if let (true, Err(error)) = (result.is_ok(), finished) {
                result = Err(error);
            }
        }
        result
    }

    /// A field of the extension's optional `input` table.
    fn input<T: mlua::FromLua>(&self, key: &str) -> Result<Option<T>, String> {
        let input: Option<Table> =
            self.def.get("input").map_err(|e| format!("`input` must be a table: {e}"))?;
        match input {
            Some(t) => t.get(key).map_err(|e| format!("input.{key}: {e}")),
            None => Ok(None),
        }
    }

    pub fn view(&self) -> Result<Node, String> {
        Ok(self.arranged_view()?.0)
    }

    /// The view, and how it would like the window arranged.
    pub fn arranged_view(&self) -> Result<(Node, Layout), String> {
        let view: Function =
            self.def.get("view").map_err(|_| "the extension needs a `view` function")?;
        let (node, layout): (Value, Value) = self.enter(false, || view.call(&self.state))?;
        let node = node::parse(node)?;
        let mut terminals = node.terminals();
        terminals.sort();
        if let Some(twice) = terminals.windows(2).find(|w| w[0] == w[1]) {
            return Err(format!("ui.terminal: `{}` is shown twice; it can only be one size", twice[0]));
        }
        Ok((node, Layout::parse(layout)?))
    }

    /// What last ran did so unasked, so it should not rearrange anything.
    pub fn ran_in_background(&self) -> bool {
        self.shared.last.get() == Origin::Background
    }

    pub fn widget_view(&self) -> Result<Option<Node>, String> {
        let Some(widget) = &self.widget else { return Ok(None) };
        let (node, layout): (Value, Value) = self.enter(false, || widget.view.call(&self.state))?;
        if !layout.is_nil() {
            return Err("widget: only the main `view` can return a layout; use `place` here".into());
        }
        let node = node::parse(node).map_err(|e| format!("widget: {e}"))?;
        if !node.terminals().is_empty() {
            return Err("widget: ui.terminal is only for the main `view`".into());
        }
        match widget.place {
            Place::Top => {}
            Place::Float if node.list().is_some() => {
                return Err("a float widget cannot contain ui.list; `top` can".into());
            }
            Place::Float => {}
            Place::Bar | Place::Footer | Place::MenuBar => node.fits_widget()?,
        }
        Ok(Some(node))
    }

    /// The timed refresh.
    pub fn refresh_widget(&self) -> Result<(), String> {
        match self.widget.as_ref().and_then(|w| w.refresh.as_ref()) {
            Some(f) => self.handle(Origin::Background, || f.call(&self.state)),
            None => Ok(()),
        }
    }

    fn handle<R>(&self, origin: Origin, f: impl FnOnce() -> mlua::Result<R>) -> Result<R, String> {
        self.shared.origin.set(origin);
        let result = self.enter(true, f);
        self.shared.origin.set(Origin::User);
        result
    }

    // ---- what it offers other extensions --------------------------------

    /// Tell its source what is being searched for.
    pub fn query(&self, text: &str) -> Result<(), String> {
        match self.finds.as_ref().and_then(|s| s.on_query.as_ref()) {
            Some(f) => self.handle(Origin::Background, || f.call((&self.state, text))),
            None => Ok(()),
        }
    }

    /// What its source has for this text right now.
    pub fn found(&self, text: &str) -> Result<Vec<Item>, String> {
        let Some(source) = &self.finds else { return Ok(vec![]) };
        let rows: Table = self.enter(false, || source.items.call((&self.state, text)))?;
        let mut items = Item::parse_all(rows, "source.items")?;
        items.truncate(500);
        for item in &mut items {
            item.filtered = source.filtered;
        }
        Ok(items)
    }

    pub fn run_action(&self, index: usize, item: &Item, origin: Origin) -> Result<(), String> {
        let action = self.actions.get(index).ok_or("no such action")?;
        self.finish_tool(origin, || action.run.call((&self.state, item.to_lua(&self.lua)?)))
    }

    pub fn run_command(&self, index: usize, arg: Option<&str>, origin: Origin) -> Result<(), String> {
        let command = self.commands.get(index).ok_or("no such command")?;
        self.finish_tool(origin, || command.run.call((&self.state, arg)))
    }

    /// Whether one of its view's shortcuts applies right now.
    pub fn key_applies(&self, index: usize, item: Option<&Item>) -> Result<bool, String> {
        let key = self.keys.get(index).ok_or("no such shortcut")?;
        let Some(when) = &key.when else { return Ok(true) };
        let item = || item.map(|i| i.to_lua(&self.lua)).transpose();
        self.enter(false, || when.call((&self.state, item()?)))
            .map_err(|e| format!("key `{}`: when: {e}", key.key))
    }

    pub fn run_key(&self, index: usize, item: Option<&Item>) -> Result<(), String> {
        let key = self.keys.get(index).ok_or("no such shortcut")?;
        let item = || item.map(|i| i.to_lua(&self.lua)).transpose();
        self.finish_tool(Origin::User, || key.run.call((&self.state, item()?)))
    }

    /// Text it returns is its reply: to Claude, or a notification for a person.
    fn finish_tool(
        &self,
        origin: Origin,
        f: impl FnOnce() -> mlua::Result<Value>,
    ) -> Result<(), String> {
        let value = self.handle(origin, f)?;
        if let Value::String(text) = value {
            let text = text.to_string_lossy();
            self.shared.effects.borrow_mut().push(match origin {
                Origin::Tool(call) => Effect::Reply(call, text),
                _ => Effect::Notify(text),
            });
        }
        Ok(())
    }

    pub fn load_preview(&self, item: &Item) -> Result<(), String> {
        match self.preview.as_ref().and_then(|p| p.load.as_ref()) {
            Some(f) => {
                self.handle(Origin::Background, || f.call((&self.state, item.to_lua(&self.lua)?)))
            }
            None => Ok(()),
        }
    }

    pub fn preview_view(&self, item: &Item) -> Result<Node, String> {
        let preview = self.preview.as_ref().ok_or("no preview")?;
        let node =
            node::parse(self.enter(false, || preview.view.call((&self.state, item.to_lua(&self.lua)?)))?)
                .map_err(|e| format!("preview: {e}"))?;
        if node.list().is_some() || !node.terminals().is_empty() {
            return Err("preview: ui.list and ui.terminal are not allowed here".into());
        }
        Ok(node)
    }

    pub fn handles(&self, event: &str) -> bool {
        self.events.contains_key(event)
    }

    pub fn event(&self, event: &str, detail: &serde_json::Value) -> Result<(), String> {
        match self.events.get(event) {
            Some(f) => self.handle(Origin::Background, || f.call((&self.state, self.lua.to_value(detail)?))),
            None => Ok(()),
        }
    }

    pub fn tick(&self) -> Result<(), String> {
        match &self.watch {
            Some(w) => self.handle(Origin::Background, || w.run.call(&self.state)),
            None => Ok(()),
        }
    }

    /// The part of its state to keep when genie quits.
    pub fn saved(&self) -> Option<serde_json::Value> {
        if self.persist.is_empty() {
            return None;
        }
        let serde_json::Value::Object(mut state) = self.state()? else { return None };
        state.retain(|key, _| self.persist.contains(key));
        Some(serde_json::Value::Object(state))
    }

    pub fn state(&self) -> Option<serde_json::Value> {
        self.lua.from_value(Value::Table(self.state.clone())).ok()
    }

    pub fn placeholder(&self) -> Option<String> {
        self.input("placeholder").ok().flatten()
    }

    /// Whether typing means anything to it. If not, text goes to Claude.
    pub fn takes_text(&self) -> bool {
        ["on_change", "on_submit"]
            .iter()
            .any(|key| matches!(self.input::<Function>(key), Ok(Some(_))))
    }

    /// Icon and label for the mode toggle.
    pub fn mode_label(&self) -> String {
        let get = |key| self.input::<String>(key).ok().flatten();
        let icon: String = get("icon").unwrap_or_else(|| "›".into()).chars().take(2).collect();
        let label = get("label").unwrap_or_else(|| self.title.clone());
        format!("{icon} {}", label.chars().take(16).collect::<String>())
    }

    /// The colour of its mode, one of `ui.text`'s.
    pub fn color(&self) -> String {
        let color = self.input::<String>("color").ok().flatten();
        // Violet is Claude's, so that the two cannot be confused.
        color
            .filter(|c| node::COLORS.contains(&c.as_str()) && c != "violet")
            .unwrap_or_else(|| "accent".into())
    }

    /// What `enter` does here, or None when it simply prompts Claude.
    pub fn submit_label(&self) -> Option<String> {
        self.input::<Function>("on_submit").ok().flatten()?;
        Some(self.input("submit_label").ok().flatten().unwrap_or_else(|| "Run".into()))
    }

    /// Extra text the extension wants Claude to see alongside a prompt.
    pub fn context(&self) -> Option<String> {
        let f = self.input::<Function>("context").ok().flatten()?;
        self.enter(false, || f.call(&self.state)).ok().flatten()
    }

    pub fn opened(&self) -> Result<(), String> {
        match self.def.get::<Option<Function>>("on_open").map_err(|e| e.to_string())? {
            Some(f) => self.enter(true, || f.call(&self.state)),
            None => Ok(()),
        }
    }

    pub fn changed(&self, text: &str) -> Result<(), String> {
        match self.input::<Function>("on_change")? {
            Some(f) => self.enter(true, || f.call((&self.state, text))),
            None => Ok(()),
        }
    }

    /// Left or right was pressed with nothing typed.
    pub fn turned(&self, by: isize) -> Result<(), String> {
        match self.input::<Function>("on_arrow")? {
            Some(f) => {
                let way = if by < 0 { "left" } else { "right" };
                self.enter(true, || f.call((&self.state, way)))
            }
            None => Ok(()),
        }
    }

    /// Anything short of an explicit `true` ends up as a prompt.
    pub fn submit(&self, text: &str, item: Option<&Item>) -> Result<Submit, String> {
        let Some(f) = self.input::<Function>("on_submit")? else {
            return Ok(Submit::Prompt(text.to_string()));
        };
        let value: Value = self.enter(true, || {
            let id = item.map(|i| i.id.as_str());
            f.call((&self.state, text, id, item.map(|i| i.to_lua(&self.lua)).transpose()?))
        })?;
        Ok(match value {
            Value::Boolean(true) => Submit::Handled,
            Value::String(s) => Submit::Prompt(s.to_string_lossy()),
            _ => Submit::Prompt(text.to_string()),
        })
    }

    pub fn call(&self, f: &Function, item: Option<&Item>) -> Result<(), String> {
        self.enter(true, || {
            let id = item.map(|i| i.id.as_str());
            f.call((&self.state, id, item.map(|i| i.to_lua(&self.lua)).transpose()?))
        })
    }

    pub fn command_done(
        &self,
        f: &Function,
        origin: Origin,
        ok: bool,
        stdout: &str,
        stderr: &str,
    ) -> Result<(), String> {
        self.handle(origin, || {
            let result = self.lua.create_table()?;
            result.set("ok", ok)?;
            result.set("stdout", stdout)?;
            result.set("stderr", stderr)?;
            f.call((&self.state, result))
        })
    }

    pub fn take_effects(&self) -> Vec<Effect> {
        self.shared.effects.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn load(src: &str) -> Result<Extension, String> {
        Extension::load("t", src, None)
    }

    fn err(src: &str) -> String {
        load(src).err().expect("should not load")
    }

    #[test]
    fn bundled_extensions_load() {
        let search = load(crate::paths::SEARCH).unwrap();
        assert!(search.is_mode && search.view().unwrap().is_blank(), "empty until you type");
    }

    #[test]
    fn search_calculates_ranks_and_falls_back() {
        let item = |kind: &str, id: &str, title: &str| Item {
            kind: kind.into(),
            id: id.into(),
            title: title.into(),
            ..Default::default()
        };
        set_results(vec![
            item("app", "preview", "Preview"),
            item("pr", "12", "Add widgets"),
            item("extension", "prs", "Pull Requests"),
            Item { filtered: true, ..item("file", "/x/y", "unrelated") },
        ]);
        let search = load(crate::paths::SEARCH).unwrap();
        let rows = |text: &str| {
            search.changed(text).unwrap();
            let view = search.view().unwrap();
            view.list().unwrap().0.iter().map(|i| i.id.clone()).collect::<Vec<_>>()
        };
        assert_eq!(rows("(2+3)*4")[0], "sum");
        assert!(!rows("2024-report").contains(&"sum".into()));
        assert_eq!(rows("pr"), ["preview", "prs", "/x/y", "ask", "web"], "prefix, then initials");
        assert_eq!(rows("widg")[0], "12", "any kind, from any source");
        let queries: Vec<_> = search
            .take_effects()
            .into_iter()
            .filter_map(|e| if let Effect::Query(q) = e { Some(q) } else { None })
            .collect();
        assert_eq!(queries.last().unwrap(), "widg");
        set_results(vec![]);

        // Its own file source: the newest query supersedes the last.
        search.query("notes").unwrap();
        let effects = search.take_effects();
        let [Effect::Run(run)] = &effects[..] else { panic!("one search") };
        assert_eq!(run.latest.as_deref(), Some("files"));
        let home = std::env::var("HOME").unwrap();
        let out = format!("{home}/a/my notes.md\n{home}/Library/notes\n{home}/b/notes.md\n");
        search.command_done(run.callback.as_ref().unwrap(), run.origin, true, &out, "").unwrap();
        let files: Vec<_> = search.found("notes").unwrap().into_iter().map(|i| i.title).collect();
        assert_eq!(files, ["notes.md", "my notes.md"]);
    }

    #[test]
    fn parts_are_parsed_and_mistakes_located() {
        let e = load(
            "return {
               source = { items = function() return { { id = 1, title = 'x', kind = 'pr' } } end },
               actions = { { name = 'a', title = 'A', kinds = { 'pr' }, run = function() end } },
               commands = { { name = 'c', title = 'C', tool = 'does c', run = function(_, x) return x end } },
               preview = { kinds = { 'pr' }, view = function(_, i) return ui.text(i.title) end },
               on = { shown = function(s, e) s.app = e.app end },
               watch = { every = 1, run = function() end },
               state = { keep = 1, drop = 2 }, persist = { 'keep' } }",
        )
        .unwrap();
        assert_eq!(e.found("").unwrap()[0].value, "1", "value defaults to id");
        assert_eq!(e.watch.as_ref().unwrap().every, Duration::from_secs(15));
        e.event("shown", &json!({ "app": "Notes" })).unwrap();
        assert_eq!(e.state().unwrap()["app"], "Notes");
        assert_eq!(e.saved().unwrap(), json!({ "keep": 1 }));
        assert_eq!(e.preview_view(&e.found("").unwrap()[0]).unwrap().plain_text(), "x");
        e.run_command(0, Some("hey"), Origin::Tool(7)).unwrap();
        assert!(matches!(&e.take_effects()[..], [Effect::Reply(7, t)] if t == "hey"));

        let bad = err("return { actions = { { name = 'a', title = 'A', kinds = { 'x' } } } }");
        assert!(bad.contains("actions[1]"), "{bad}");
        assert!(err("return { on = { exploded = function() end } }").contains("unknown event"));
    }

    #[test]
    fn origins_limit_what_code_may_do() {
        let run = |body: &str, origin| {
            let e = load(&format!(
                "return {{ commands = {{ {{ name = 'c', title = 'C', run = function() {body} end }} }} }}"
            ));
            e.unwrap().run_command(0, None, origin).is_ok()
        };
        for body in ["genie.ask 'x'", "genie.set_input 'x'", "genie.copy 'x'", "genie.open 'https://x.y'"] {
            assert!(run(body, Origin::User));
            assert!(!run(body, Origin::Background), "{body}");
            assert!(!run(body, Origin::Tool(1)), "{body}");
        }
        assert!(run("genie.notify 'x'", Origin::Background));
        assert!(!run("genie.remove()", Origin::Tool(1)), "Claude cannot delete through a tool");
        assert!(err("return { view = function() return ui.list { items = genie.results() } end }")
            .contains("text modes"));
    }

    #[test]
    fn modules_load_once_and_count_as_source() {
        let home = std::env::temp_dir().join(format!("genie-lib-{}", std::process::id()));
        paths::TEST_HOME.set(Some(home.clone()));
        let lib = paths::extensions().join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("util.lua"), "return { n = 5 }").unwrap();
        std::fs::write(lib.join("loop.lua"), "return require 'loop'").unwrap();
        let view = "view = function() return ui.text(u.n) end";
        let e = load(&format!("local u = require 'util' local v = require 'util' assert(u == v) return {{ {view} }}"));
        assert!(e.unwrap().source.contains("n = 5"), "editing a module must revoke approvals");
        assert!(err("require 'loop'").contains("loads itself"));
        assert!(err("require '../secrets'").contains("not a module name"));
        let late = "return { view = function() require 'util' return ui.text 'x' end }";
        assert!(err(late).contains("top of a file"));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn submit_prompts_unless_explicitly_handled() {
        let with = |body: &str| {
            load(&format!(
                "return {{ view = function() return ui.text 'x' end, input = {{ {body} }} }}"
            ))
            .unwrap()
            .submit("hi", Some(&Item { id: "row".into(), ..Default::default() }))
        };
        assert_eq!(with(""), Ok(Submit::Prompt("hi".into())));
        assert_eq!(with("on_submit = function() end"), Ok(Submit::Prompt("hi".into())));
        assert_eq!(with("on_submit = function() return true end"), Ok(Submit::Handled));
        assert_eq!(
            with("on_submit = function(_, t, sel) return t .. sel end"),
            Ok(Submit::Prompt("hirow".into()))
        );
        assert!(with("on_submit = function() error('no') end").is_err());
    }

    #[test]
    fn state_survives_a_reload_and_new_defaults_appear() {
        let a = load(
            "return { state = { n = 1 }, view = function(s) return ui.text(s.n) end,
              input = { on_change = function(s) s.n += 1 end } }",
        )
        .unwrap();
        a.changed("x").unwrap();
        let b = Extension::load(
            "t",
            "return { state = { n = 1, extra = 5 }, view = function(s) return ui.text(s.n) end }",
            a.state(),
        )
        .unwrap();
        assert_eq!(b.state().unwrap(), json!({"n": 2, "extra": 5}));
    }

    #[test]
    fn decodes_json_with_null_as_nil() {
        load("local v = genie.json('{\"a\":null,\"b\":[1,2]}')
              assert(v.a == nil and v.b[2] == 2)
              return { view = function() return ui.text 'x' end }")
        .unwrap();
    }

    #[test]
    fn sandbox_holds() {
        for global in ["io", "os.execute", "os.getenv", "package"] {
            let src = format!(
                "assert({global} == nil, 'leaked') return {{ view = function() return ui.text 'x' end }}"
            );
            load(&src).unwrap_or_else(|e| panic!("{global}: {e}"));
        }
        assert!(err("while true do end").contains("too long"));
        assert!(err("while true do pcall(function() while true do end end) end").contains("too long"));
        assert!(err("genie.run({'ls'}) return {}").contains("inside handlers"));
        assert!(
            err("return { view = function() genie.ask('x') return ui.text 'x' end }")
                .contains("inside handlers")
        );
        assert!(!may_open("/tmp/evil.app") && !may_open("file:///etc/passwd"));
        assert!(!may_open("/Applications/../tmp/evil.app"));
    }

    #[test]
    fn widgets_are_checked_and_cannot_act_in_the_background() {
        let widget = |body: &str| load(&format!("return {{ widget = {{ {body} }} }}"));
        let ok = widget("view = function() return ui.text 'x' end").unwrap();
        assert!(!ok.has_view && ok.widget.as_ref().unwrap().place == Place::Bar);
        let error = |body: &str| widget(body).err().expect("should not load");
        assert!(error("").contains("view"));
        assert!(error("view = function() return ui.list { items = {} } end").contains("ui.list"));
        assert!(error("place = 'left', view = function() end").contains("footer"));
        assert!(error("every = 9, view = function() end").contains("refresh"));

        let fast = "every = 0.01, refresh = function(s) genie.run({'x'}, function() genie.ask 'hi' end) end,
            view = function() return ui.text 'x' end";
        let fast = widget(fast).unwrap();
        assert_eq!(fast.widget.as_ref().unwrap().every, Some(Duration::from_secs(1)));
        fast.refresh_widget().unwrap();
        let effects = fast.take_effects();
        let [Effect::Run(run)] = &effects[..] else { panic!("one run") };
        assert_eq!(run.origin, Origin::Background);
        let done = fast.command_done(run.callback.as_ref().unwrap(), run.origin, true, "", "");
        assert!(done.unwrap_err().contains("may only use"));
        let direct = widget("refresh = function() genie.set_input 'x' end, view = function() return ui.text 'x' end");
        assert!(direct.unwrap().refresh_widget().is_err());
    }

    #[test]
    fn icons_are_paths_or_symbols() {
        use crate::node::Icon;
        let item = |icon: &str| {
            load(&format!(
                "return {{ view = function() return ui.list {{ items = {{
                   {{ id = 1, title = 'x', icon = {icon} }} }} }} end }}"
            ))
            .map(|e| e.view().unwrap().list().unwrap().0[0].icon.clone())
        };
        assert_eq!(item("'/a/b.app'"), Ok(Some(Icon::File("/a/b.app".into()))));
        assert_eq!(item("'👩‍💻'"), Ok(Some(Icon::Symbol("👩‍💻".into()))));
        assert_eq!(item("nil"), Ok(None));
        assert!(item("'calculator'").unwrap_err().contains("absolute path"));
        load("return { view = function() return ui.icon { '/Applications', size = 48 } end }").unwrap();
    }

    #[test]
    fn view_mistakes_name_the_problem() {
        let view = |v: &str| err(&format!("return {{ view = function() return {v} end }}"));
        assert!(view("{}").contains("plain table"));
        assert!(view("ui.text { 'x', color = 'pink' }").contains("unknown color"));
        assert!(view("ui.button 'x'").contains("on_click"));
        assert!(err("return {}").contains("view"));
    }
}
