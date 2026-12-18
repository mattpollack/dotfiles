//! The UI tree an extension returns, validated into plain Rust data. Lua never
//! touches gpui; this enum is the entire surface it can draw with.

use std::rc::Rc;

use mlua::{Function, Table, Value};

use crate::figure::{self, Figure};

const MAX_DEPTH: usize = 32;
const MAX_NODES: usize = 2_000;
const MAX_ITEMS: usize = 20_000;
pub const COLORS: &[&str] =
    &["fg", "muted", "accent", "green", "yellow", "orange", "red", "violet", "aqua"];

#[derive(Debug, Clone, PartialEq)]
pub enum Icon {
    /// Whatever macOS shows for the file at this path.
    File(String),
    /// A symbol or emoji.
    Symbol(String),
}

impl Icon {
    fn parse(text: String, what: &str) -> Result<Self, String> {
        if text.starts_with('/') {
            Ok(Icon::File(text))
        } else if !text.is_empty() && text.chars().count() <= 8 {
            Ok(Icon::Symbol(text)) // one emoji can be several characters
        } else {
            Err(format!("{what} must be an absolute path or a single symbol, got `{text}`"))
        }
    }
}

/// Something a person can pick. `kind` says what it is, which decides the
/// actions and preview it gets, whoever made it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Item {
    pub kind: String,
    /// What actions work with: a path, a URL, an id. Defaults to `id`.
    pub value: String,
    /// A web page for this item, whatever its kind.
    pub url: String,
    /// The action enter runs, instead of the first that fits.
    pub action: String,
    /// The extension whose source produced it.
    pub source: String,
    /// The source already matched it to the query; keep it and its order.
    pub filtered: bool,
    pub icon: Option<Icon>,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    /// Right-aligned, for the kind of thing this is.
    pub accessory: String,
}

#[derive(Debug)]
pub enum Click {
    Run(Function),
    /// Send this to Claude.
    Ask(String),
}

/// `keys` says which child is which from one drawing to the next, so that those
/// that move can be seen to.
#[derive(Debug)]
pub enum Node {
    /// `grow` is its share of the room left over; 0 for only what it needs.
    Stack { row: bool, gap: f32, pad: f32, grow: f32, children: Vec<Node>, keys: Vec<String> },
    Text { text: String, size: f32, color: String, mono: bool, bold: bool },
    Icon { icon: Icon, size: f32 },
    Button { label: String, on_click: Click },
    Card { title: String, note: String, children: Vec<Node>, keys: Vec<String> },
    Grid { cols: u16, children: Vec<Node>, keys: Vec<String> },
    Figure(Figure),
    List { items: Rc<Vec<Item>>, on_select: Option<Function> },
    /// One of the extension's terminals: `rows` high, or sharing the room.
    Terminal { id: String, rows: Option<u16>, grow: f32 },
    Divider,
}

impl Node {
    fn children(&self) -> &[Node] {
        match self {
            Node::Stack { children, .. } | Node::Card { children, .. } | Node::Grid { children, .. } => children,
            _ => &[],
        }
    }

    /// What to know it by when it has no `key`: what it is called, if that is
    /// unlikely to change, or else only what sort of thing it is.
    fn name(&self) -> String {
        match self {
            Node::Card { title, .. } => format!("card {title}"),
            Node::Button { label, .. } => format!("button {label}"),
            Node::Terminal { id, .. } => format!("terminal {id}"),
            Node::Stack { row: true, .. } => "row".into(),
            Node::Stack { .. } => "column".into(),
            Node::Text { .. } => "text".into(),
            Node::Icon { .. } => "icon".into(),
            Node::Grid { .. } => "grid".into(),
            Node::Figure(_) => "figure".into(),
            Node::List { .. } => "list".into(),
            Node::Divider => "divider".into(),
        }
    }

    /// The width its tables would like, or 0 if it has none.
    pub fn needs_width(&self) -> f32 {
        let each = self.children().iter().map(Node::needs_width);
        match self {
            Node::Figure(figure) => figure.needs_width(),
            Node::Stack { row: true, .. } => each.sum(),
            Node::Grid { cols, .. } => each.fold(0., f32::max) * *cols as f32,
            Node::Card { .. } => Some(each.fold(0., f32::max)).filter(|w| *w > 0.).map_or(0., |w| w + 26.),
            _ => each.fold(0., f32::max),
        }
    }

    /// Whether anything in it calls back into Lua.
    pub fn has_code(&self) -> bool {
        match self {
            Node::Button { on_click: Click::Run(_), .. } | Node::List { on_select: Some(_), .. } => true,
            _ => self.children().iter().any(Node::has_code),
        }
    }

    /// Nothing would be drawn, so the results area can collapse.
    pub fn is_blank(&self) -> bool {
        match self {
            Node::Stack { children, .. } | Node::Card { children, .. } | Node::Grid { children, .. } => {
                children.iter().all(Node::is_blank)
            }
            Node::Figure(figure) => figure.is_blank(),
            Node::List { items, .. } => items.is_empty(),
            Node::Text { text, .. } => text.is_empty(),
            Node::Divider => true,
            Node::Button { .. } | Node::Icon { .. } | Node::Terminal { .. } => false,
        }
    }

    /// All its text on one line, for the menu bar.
    pub fn plain_text(&self) -> String {
        match self {
            Node::Stack { children, .. } | Node::Card { children, .. } | Node::Grid { children, .. } => {
                let parts: Vec<_> = children.iter().map(Node::plain_text).collect();
                parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ")
            }
            Node::Text { text, .. } => text.split_whitespace().collect::<Vec<_>>().join(" "),
            Node::Icon { icon: Icon::Symbol(symbol), .. } => symbol.clone(),
            Node::Figure(figure) => figure.plain_text(),
            _ => String::new(),
        }
    }

    /// Widgets get one short row, and the arrow keys are not theirs.
    pub fn fits_widget(&self) -> Result<(), String> {
        fn count(node: &Node) -> usize {
            1 + node.children().iter().map(count).sum::<usize>()
        }
        fn tall(node: &Node) -> bool {
            match node {
                Node::Figure(figure) => !figure.fits_widget(),
                Node::Card { .. } | Node::Grid { .. } => true,
                _ => node.children().iter().any(tall),
            }
        }
        if tall(self) {
            return Err("this widget is one short row; of the larger elements it can hold only ui.badge and ui.progress. Use place = \"top\" or \"float\"".into());
        }
        if self.list().is_some() {
            return Err("a widget cannot contain ui.list; open the extension instead".into());
        }
        if count(self) > 40 {
            return Err("a widget is one short row; this has over 40 elements".into());
        }
        Ok(())
    }

    pub fn terminals(&self) -> Vec<&str> {
        match self {
            Node::Terminal { id, .. } => vec![id],
            _ => self.children().iter().flat_map(Node::terminals).collect(),
        }
    }

    /// Takes whatever room there is, and scrolls by itself within it.
    pub fn fills(&self) -> bool {
        match self {
            Node::List { .. } | Node::Terminal { rows: None, .. } => true,
            _ => self.children().iter().any(Node::fills),
        }
    }

    /// The first list in the tree: the one the arrow keys drive.
    pub fn list(&self) -> Option<(&Rc<Vec<Item>>, Option<&Function>)> {
        match self {
            Node::List { items, on_select } => Some((items, on_select.as_ref())),
            _ => self.children().iter().find_map(Node::list),
        }
    }
}

pub fn get<T: mlua::FromLua>(t: &Table, key: &str, kind: &str) -> Result<Option<T>, String> {
    t.get::<Option<T>>(key).map_err(|e| format!("ui.{kind}: bad `{key}`: {e}"))
}

/// Strings, numbers and booleans all read naturally as text.
pub fn text_of(v: Value, what: &str) -> Result<String, String> {
    match v {
        Value::String(s) => Ok(s.to_string_lossy()),
        Value::Integer(n) => Ok(n.to_string()),
        Value::Number(n) => Ok(n.to_string()),
        Value::Boolean(b) => Ok(b.to_string()),
        other => Err(format!("{what} must be text, got {}", other.type_name())),
    }
}

impl Item {
    pub fn parse(row: &Table, what: &str) -> Result<Self, String> {
        let optional = |key: &str| match row.get(key).map_err(|e| e.to_string())? {
            Value::Nil => Ok(String::new()),
            v => text_of(v, &format!("{what}: item `{key}`")),
        };
        let required = |key: &str| {
            let value = row.get(key).map_err(|e| e.to_string())?;
            text_of(value, &format!("{what}: item `{key}`"))
        };
        let id = required("id")?;
        let icon = optional("icon")?;
        let value = optional("value")?;
        Ok(Item {
            icon: match icon.is_empty() {
                true => None,
                false => Some(Icon::parse(icon, &format!("{what}: item `icon`"))?),
            },
            title: required("title")?,
            subtitle: optional("subtitle")?,
            accessory: optional("accessory")?,
            kind: optional("kind")?,
            url: optional("url")?,
            action: optional("action")?,
            source: optional("source")?,
            filtered: row.get::<Option<bool>>("filtered").ok().flatten().unwrap_or(false),
            value: if value.is_empty() { id.clone() } else { value },
            id,
        })
    }

    pub fn parse_all(rows: Table, what: &str) -> Result<Vec<Self>, String> {
        if rows.raw_len() > MAX_ITEMS {
            return Err(format!("{what}: more than {MAX_ITEMS} items"));
        }
        rows.sequence_values::<Table>()
            .map(|row| {
                let row = row.map_err(|e| format!("{what}: each item must be a table: {e}"))?;
                Item::parse(&row, what)
            })
            .collect()
    }

    pub fn to_lua(&self, lua: &mlua::Lua) -> mlua::Result<Table> {
        let t = lua.create_table()?;
        for (key, text) in [
            ("id", &self.id),
            ("title", &self.title),
            ("subtitle", &self.subtitle),
            ("accessory", &self.accessory),
            ("kind", &self.kind),
            ("value", &self.value),
            ("url", &self.url),
            ("action", &self.action),
            ("source", &self.source),
        ] {
            if !text.is_empty() {
                t.set(key, text.as_str())?;
            }
        }
        match &self.icon {
            Some(Icon::File(icon) | Icon::Symbol(icon)) => t.set("icon", icon.as_str())?,
            None => {}
        }
        if self.filtered {
            t.set("filtered", true)?;
        }
        Ok(t)
    }
}

/// `grow`: true, or a number to take more than others do.
fn share(t: &Table, kind: &str) -> Result<Option<f32>, String> {
    match t.get("grow").map_err(|e| e.to_string())? {
        Value::Nil => Ok(None),
        Value::Boolean(grow) => Ok(Some(grow as u8 as f32)),
        Value::Integer(n) => Ok(Some((n as f32).clamp(0., 100.))),
        Value::Number(n) if n.is_finite() => Ok(Some((n as f32).clamp(0., 100.))),
        _ => Err(format!("ui.{kind}: `grow` is true or a number")),
    }
}

pub fn parse(value: Value) -> Result<Node, String> {
    parse_at(value, 0, &mut 0)
}

fn parse_at(value: Value, depth: usize, count: &mut usize) -> Result<Node, String> {
    *count += 1;
    if depth > MAX_DEPTH || *count > MAX_NODES {
        return Err("the view is too large; use ui.list for long content".into());
    }
    let Value::Table(t) = value else {
        return Err(format!("expected a ui.* element, got {}", value.type_name()));
    };
    let kind: String = get(&t, "type", "?")?.ok_or("expected a ui.* element, got a plain table")?;
    let k = kind.as_str();
    let mut children = Vec::new();
    let mut names = Vec::new();
    if matches!(k, "column" | "row" | "card" | "grid") {
        for i in 1..=t.raw_len() {
            let child: Value = t.get(i).map_err(|e| e.to_string())?;
            // `cond and ui.x{}` leaves false behind; treat it as absent.
            if !matches!(child, Value::Nil | Value::Boolean(false)) {
                let given = match child.as_table().map(|c| c.get::<Value>("key")) {
                    Some(Ok(Value::Nil)) | None => None,
                    Some(Ok(key)) => Some(text_of(key, "`key`")?),
                    Some(Err(e)) => return Err(e.to_string()),
                };
                let node = parse_at(child, depth + 1, count)?;
                names.push(given.map_or_else(|| node.name(), |key| format!("key {key}")));
                children.push(node);
            }
        }
    }
    let keys = crate::motion::distinct(names);
    match k {
        "card" => Ok(Node::Card {
            title: get(&t, "title", k)?.unwrap_or_default(),
            note: get(&t, "note", k)?.unwrap_or_default(),
            children,
            keys,
        }),
        "grid" => Ok(Node::Grid { cols: get::<u16>(&t, "cols", k)?.unwrap_or(2).clamp(1, 6), children, keys }),
        "column" | "row" => {
            Ok(Node::Stack {
                row: k == "row",
                gap: get(&t, "gap", k)?.unwrap_or(8.),
                pad: get(&t, "pad", k)?.unwrap_or(0.),
                grow: share(&t, k)?.unwrap_or(0.),
                children,
                keys,
            })
        }
        "text" => {
            let color: String = get(&t, "color", k)?.unwrap_or_else(|| "fg".into());
            if !COLORS.contains(&color.as_str()) {
                return Err(format!("ui.text: unknown color `{color}`; use {}", COLORS.join(", ")));
            }
            Ok(Node::Text {
                text: text_of(t.get(1).map_err(|e| e.to_string())?, "ui.text: first value")?,
                size: get::<f32>(&t, "size", k)?.unwrap_or(14.).clamp(8., 96.),
                color,
                mono: get(&t, "mono", k)?.unwrap_or(false),
                bold: get(&t, "bold", k)?.unwrap_or(false),
            })
        }
        "icon" => Ok(Node::Icon {
            icon: Icon::parse(
                text_of(t.get(1).map_err(|e| e.to_string())?, "ui.icon: first value")?,
                "ui.icon: first value",
            )?,
            size: get::<f32>(&t, "size", k)?.unwrap_or(20.).clamp(8., 128.),
        }),
        "button" => Ok(Node::Button {
            label: text_of(t.get(1).map_err(|e| e.to_string())?, "ui.button: first value")?,
            on_click: match (get(&t, "on_click", k)?, get(&t, "ask", k)?) {
                (Some(f), None) => Click::Run(f),
                (None, Some(text)) => Click::Ask(text),
                _ => return Err("ui.button needs either `on_click` or `ask`".into()),
            },
        }),
        "list" => {
            let rows: Table = get(&t, "items", k)?.ok_or("ui.list needs `items`")?;
            let items = Item::parse_all(rows, "ui.list")?;
            Ok(Node::List { items: Rc::new(items), on_select: get(&t, "on_select", k)? })
        }
        "terminal" => {
            let id: Value = t.get(1).map_err(|e| e.to_string())?;
            Ok(Node::Terminal {
                id: text_of(id, "ui.terminal: first value")?,
                rows: get::<u16>(&t, "rows", k)?.map(|r| r.clamp(1, 200)),
                grow: share(&t, k)?.filter(|g| *g > 0.).unwrap_or(1.),
            })
        }
        "divider" => Ok(Node::Divider),
        other => match figure::parse(other, &t)? {
            Some(figure) => Ok(Node::Figure(figure)),
            None => Err(format!("unknown element `{other}`")),
        },
    }
}
