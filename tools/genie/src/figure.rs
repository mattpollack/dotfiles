//! Elements that show information: charts, tables, figures. Plain data, checked
//! here so that drawing never meets a shape it cannot handle.

use mlua::{Table, Value};

use crate::node::{COLORS, get, text_of};

const MAX_SERIES: usize = 6;
const MAX_ROWS: usize = 1_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChartKind {
    /// Horizontal, for comparing named things.
    Bar,
    /// Vertical, for amounts over time or in a set order.
    Column,
    Line,
    Area,
    /// Parts of one whole.
    Share,
}

#[derive(Debug, Clone)]
pub struct Series {
    pub name: String,
    /// Set only when the colour means something, such as failed.
    pub color: Option<String>,
    /// One per label; `None` where there is no data.
    pub values: Vec<Option<f64>>,
}

#[derive(Debug, Clone)]
pub struct Chart {
    pub kind: ChartKind,
    pub title: String,
    pub unit: String,
    pub labels: Vec<String>,
    pub series: Vec<Series>,
    pub stacked: bool,
    pub target: Option<(f64, String)>,
    pub height: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub cells: Vec<String>,
    /// Clicking the row opens this.
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct Event {
    pub time: String,
    pub title: String,
    pub text: String,
    pub color: String,
}

#[derive(Debug, Clone)]
pub enum Figure {
    Stat { label: String, value: String, delta: String, good: Option<bool>, trend: Vec<f64> },
    Facts(Vec<(String, String)>),
    Badge { text: String, color: String },
    Progress { label: String, value: f32, color: String },
    Chart(Chart),
    /// The flags say which columns hold numbers, and so align right.
    Table { columns: Vec<(String, bool)>, rows: Vec<Row> },
    Timeline(Vec<Event>),
    Markdown(String),
}

impl Figure {
    pub fn is_blank(&self) -> bool {
        match self {
            Figure::Facts(rows) => rows.is_empty(),
            Figure::Table { rows, .. } => rows.is_empty(),
            Figure::Timeline(events) => events.is_empty(),
            Figure::Markdown(text) | Figure::Badge { text, .. } => text.trim().is_empty(),
            _ => false,
        }
    }

    pub fn fits_widget(&self) -> bool {
        matches!(self, Figure::Badge { .. } | Figure::Progress { .. })
    }

    pub fn plain_text(&self) -> String {
        match self {
            Figure::Stat { value, delta, .. } => format!("{value} {delta}").trim().into(),
            Figure::Badge { text, .. } => text.clone(),
            Figure::Progress { value, .. } => format!("{:.0}%", value * 100.),
            _ => String::new(),
        }
    }
}

fn color(t: &Table, what: &str) -> Result<Option<String>, String> {
    let color: Option<String> = get(t, "color", what)?;
    match color {
        Some(c) if !COLORS.contains(&c.as_str()) => {
            Err(format!("ui.{what}: unknown color `{c}`; use {}", COLORS.join(", ")))
        }
        color => Ok(color),
    }
}

/// Optional text, where a number will do.
fn text(t: &Table, key: &str, what: &str) -> Result<String, String> {
    match t.get(key).map_err(|e| e.to_string())? {
        Value::Nil => Ok(String::new()),
        v => text_of(v, &format!("ui.{what}: `{key}`")),
    }
}

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Integer(n) => Some(*n as f64),
        Value::Number(n) => Some(*n),
        _ => None,
    }
    .filter(|n| n.is_finite())
}

fn each<T>(t: &Table, what: &str, f: impl Fn(Value) -> Result<T, String>) -> Result<Vec<T>, String> {
    if t.raw_len() > MAX_ROWS {
        return Err(format!("{what}: more than {MAX_ROWS} entries"));
    }
    (1..=t.raw_len()).map(|i| f(t.get(i).map_err(|e| e.to_string())?)).collect()
}

fn values(t: &Table) -> Result<Vec<Option<f64>>, String> {
    each(t, "ui.chart: values", |v| match v {
        Value::Boolean(false) => Ok(None),
        v => number(&v).map(Some).ok_or_else(|| {
            format!("ui.chart: values must be finite numbers, or false for no data; got {}", v.type_name())
        }),
    })
}

/// `None` if the element is not one of these.
pub fn parse(kind: &str, t: &Table) -> Result<Option<Figure>, String> {
    let first = || t.get::<Value>(1).map_err(|e| e.to_string());
    let rows = |key: &str| -> Result<Table, String> {
        get(t, key, kind)?.ok_or_else(|| format!("ui.{kind} needs `{key}`"))
    };
    Ok(Some(match kind {
        "stat" => Figure::Stat {
            label: text(t, "label", kind)?,
            value: text_of(t.get("value").map_err(|e| e.to_string())?, "ui.stat: `value`")?,
            delta: text(t, "delta", kind)?,
            good: get(t, "good", kind)?,
            trend: match get::<Table>(t, "trend", kind)? {
                Some(trend) => values(&trend)?.into_iter().flatten().collect(),
                None => vec![],
            },
        },
        "facts" => Figure::Facts(each(&rows("rows")?, "ui.facts", |row| {
            let Value::Table(row) = row else {
                return Err("ui.facts: each row is { \"name\", value }".into());
            };
            let cell = |i: usize| text_of(row.get(i).map_err(|e| e.to_string())?, "ui.facts: a row's entry");
            Ok((cell(1)?, cell(2)?))
        })?),
        "badge" => Figure::Badge {
            text: text_of(first()?, "ui.badge: first value")?,
            color: color(t, kind)?.unwrap_or_else(|| "muted".into()),
        },
        "progress" => Figure::Progress {
            label: text(t, "label", kind)?,
            value: number(&t.get("value").map_err(|e| e.to_string())?)
                .ok_or("ui.progress needs `value`, from 0 to 1")?
                .clamp(0., 1.) as f32,
            color: color(t, kind)?.unwrap_or_else(|| "accent".into()),
        },
        "markdown" => Figure::Markdown(text_of(first()?, "ui.markdown: first value")?),
        "timeline" => Figure::Timeline(each(&rows("items")?, "ui.timeline", |event| {
            let Value::Table(event) = event else {
                return Err("ui.timeline: each item is { time, title, text, color }".into());
            };
            Ok(Event {
                time: text(&event, "time", kind)?,
                title: text(&event, "title", kind)?,
                text: text(&event, "text", kind)?,
                color: color(&event, kind)?.unwrap_or_else(|| "accent".into()),
            })
        })?),
        "table" => table(&rows("columns")?, &rows("rows")?)?,
        "chart" => Figure::Chart(chart(t)?),
        _ => return Ok(None),
    }))
}

fn table(columns: &Table, rows: &Table) -> Result<Figure, String> {
    let names = each(columns, "ui.table: columns", |v| text_of(v, "ui.table: a column"))?;
    if names.is_empty() || names.len() > 12 {
        return Err("ui.table needs 1 to 12 columns".into());
    }
    let mut numeric = vec![true; names.len()];
    let mut parsed = vec![];
    for row in each(rows, "ui.table: rows", Ok)? {
        let Value::Table(row) = row else {
            return Err("ui.table: each row is a list of cells, in column order".into());
        };
        let mut cells = vec![];
        for (i, numeric) in numeric.iter_mut().enumerate() {
            let cell: Value = row.get(i + 1).map_err(|e| e.to_string())?;
            let missing = matches!(cell, Value::Nil | Value::Boolean(false));
            *numeric &= missing || number(&cell).is_some();
            cells.push(if missing { "–".into() } else { text_of(cell, "ui.table: a cell")? });
        }
        parsed.push(Row { cells, url: text(&row, "url", "table")? });
    }
    Ok(Figure::Table { columns: names.into_iter().zip(numeric).collect(), rows: parsed })
}

fn chart(t: &Table) -> Result<Chart, String> {
    let what = "chart";
    let kind = match get::<String>(t, "kind", what)?.as_deref() {
        Some("bar") => ChartKind::Bar,
        Some("column") => ChartKind::Column,
        Some("line") => ChartKind::Line,
        Some("area") => ChartKind::Area,
        Some("share") => ChartKind::Share,
        _ => return Err("ui.chart: `kind` is bar, column, line, area or share".into()),
    };
    let labels: Table = get(t, "labels", what)?.ok_or("ui.chart needs `labels`")?;
    let labels = each(&labels, "ui.chart: labels", |v| text_of(v, "ui.chart: a label"))?;
    let series = match (get::<Table>(t, "values", what)?, get::<Table>(t, "series", what)?) {
        (Some(v), None) => vec![Series { name: String::new(), color: color(t, what)?, values: values(&v)? }],
        (None, Some(s)) => each(&s, "ui.chart: series", |s| {
            let Value::Table(s) = s else {
                return Err("ui.chart: each series is { name = ..., values = { ... } }".into());
            };
            let v: Table = get(&s, "values", what)?.ok_or("ui.chart: a series needs `values`")?;
            Ok(Series { name: text(&s, "name", what)?, color: color(&s, what)?, values: values(&v)? })
        })?,
        _ => return Err("ui.chart needs either `values` or `series`".into()),
    };
    let stacked = get(t, "stacked", what)?.unwrap_or(false);
    let most = match kind {
        ChartKind::Share => MAX_SERIES,
        ChartKind::Bar => 40,
        ChartKind::Column => 60,
        ChartKind::Line | ChartKind::Area => 200,
    };
    if labels.is_empty() || labels.len() > most {
        return Err(format!("ui.chart: this kind takes 1 to {most} labels; group the rest as Other or use fewer points"));
    }
    if series.is_empty() || series.len() > MAX_SERIES {
        return Err(format!("ui.chart: 1 to {MAX_SERIES} series; group the rest as Other"));
    }
    if series.len() > 1 && series.iter().any(|s| s.name.is_empty()) {
        return Err("ui.chart: with several series, each needs a `name`".into());
    }
    if let Some(s) = series.iter().find(|s| s.values.len() != labels.len()) {
        return Err(format!(
            "ui.chart: {} labels but {} values{}; use false where there is no data",
            labels.len(),
            s.values.len(),
            if s.name.is_empty() { String::new() } else { format!(" in `{}`", s.name) },
        ));
    }
    let all = || series.iter().flat_map(|s| &s.values).flatten();
    if all().next().is_none() {
        return Err("ui.chart: there are no values to draw".into());
    }
    if all().any(|v| *v < 0.) && (stacked || matches!(kind, ChartKind::Bar | ChartKind::Share)) {
        return Err("ui.chart: negative values need an unstacked column, line or area".into());
    }
    if kind == ChartKind::Share && (series.len() > 1 || all().sum::<f64>() <= 0.) {
        return Err("ui.chart: share takes one set of values that add up to something".into());
    }
    let target = match t.get::<Value>("target").map_err(|e| e.to_string())? {
        Value::Nil => None,
        _ if matches!(kind, ChartKind::Bar | ChartKind::Share) => {
            return Err("ui.chart: `target` works on column, line and area".into());
        }
        Value::Table(t) => {
            let value = number(&t.get("value").map_err(|e| e.to_string())?);
            Some((value.ok_or("ui.chart: target needs a `value`")?, text(&t, "label", what)?))
        }
        v => Some((number(&v).ok_or("ui.chart: `target` must be a number")?, String::new())),
    };
    Ok(Chart {
        kind,
        title: text(t, "title", what)?,
        unit: text(t, "unit", what)?,
        labels,
        series,
        stacked,
        target,
        height: get::<f32>(t, "height", what)?.unwrap_or(160.).clamp(60., 320.),
    })
}

/// Rows of a table drawn before "and more".
pub const TABLE_ROWS: usize = 60;
/// A column up to this wide is a number, a date or a word, and never wraps.
const SHORT: f32 = 150.;
/// A column of prose asks for no more than this, and wraps beyond it.
const LONG: f32 = 560.;

/// About how wide text is at 12 points, erring on the wide side.
fn text_width(text: &str) -> f32 {
    let longest = text.lines().map(|line| line.chars().map(|c| match c {
        'i' | 'j' | 'l' | 't' | 'f' | 'r' | 'I' | '.' | ',' | ':' | ';' | '\'' | '|' | '!' | ' ' | '(' | ')' => 4.2,
        'm' | 'w' | 'M' | 'W' | '@' | '%' => 11.,
        'A'..='Z' | '0'..='9' | '#' | '$' | '+' | '&' => 8.2,
        c if c.is_ascii() => 7.,
        _ => 12.,
    }).sum::<f32>());
    longest.fold(0., f32::max)
}

/// Too short to wrap: the long things beside it should give way instead.
pub fn is_short(text: &str) -> bool {
    text_width(text) <= SHORT
}

/// The width each column would like, with its padding.
pub fn column_needs<'a>(columns: usize, rows: impl Iterator<Item = Vec<&'a str>>) -> Vec<f32> {
    let mut needs = vec![32f32; columns];
    for row in rows {
        for (need, cell) in needs.iter_mut().zip(row) {
            *need = need.max((text_width(cell) + 18.).min(LONG));
        }
    }
    needs
}

/// Share `width` among columns. Short ones get all they need before the long
/// ones divide the rest. Also says which got enough to stay on one line.
pub fn share_columns(needs: &[f32], width: f32) -> Vec<(f32, bool)> {
    let total: f32 = needs.iter().sum();
    let short: f32 = needs.iter().filter(|n| **n <= SHORT).sum();
    let long = total - short;
    // Long columns also take any spare room, or if there are none, all do.
    let squeezed = total > width && (long == 0. || width - short < long * 0.25);
    needs
        .iter()
        .map(|need| {
            let given = if squeezed || long == 0. {
                need * width / total
            } else if *need <= SHORT {
                *need
            } else {
                need * (width - short) / long
            };
            (given / width, given >= *need - 0.5 && *need < LONG)
        })
        .collect()
}

impl Figure {
    pub fn needs_width(&self) -> f32 {
        match self {
            Figure::Table { columns, rows } => table_needs(columns, rows).iter().sum(),
            _ => 0.,
        }
    }
}

pub fn table_needs(columns: &[(String, bool)], rows: &[Row]) -> Vec<f32> {
    let head = columns.iter().map(|(name, _)| name.as_str()).collect();
    let rows = rows.iter().take(TABLE_ROWS).map(|r| r.cells.iter().map(String::as_str).collect());
    column_needs(columns.len(), std::iter::once(head).chain(rows))
}

/// Round values from below `low` to above `high`, always including zero.
pub fn ticks(low: f64, high: f64) -> Vec<f64> {
    let (low, high) = (low.min(0.), high.max(0.));
    let span = if high > low { high - low } else { 1. };
    let rough = span / 4.;
    let unit = 10f64.powf(rough.log10().floor());
    let step = [1., 2., 2.5, 5., 10.].iter().map(|m| m * unit).find(|s| *s >= rough * 0.999).unwrap_or(unit * 10.);
    let (first, last) = ((low / step).floor() as i64, ((low + span) / step - 1e-9).ceil() as i64);
    (first..=last.max(first + 1)).map(|i| i as f64 * step).collect()
}

/// Whether the unit is a symbol, short enough to repeat on an axis.
pub fn is_symbol(unit: &str) -> bool {
    matches!(unit, "$" | "£" | "€" | "¥" | "%")
}

/// `1,284`, `12.9K`, `$4.2M`, `38%`.
pub fn show(value: f64, unit: &str) -> String {
    let size = value.abs();
    let (scaled, suffix) = match size {
        s if s >= 999_950_000. => (size / 1e9, "B"),
        s if s >= 999_950. => (size / 1e6, "M"),
        s if s >= 10_000. => (size / 1e3, "K"),
        _ => (size, ""),
    };
    let places = if suffix.is_empty() && size < 1. && size > 0. { 3 } else if suffix.is_empty() { 2 } else { 1 };
    let digits = format!("{scaled:.places$}");
    let digits = digits.trim_end_matches('0').trim_end_matches('.');
    let (whole, rest) = digits.split_at(digits.find('.').unwrap_or(digits.len()));
    let mut grouped = String::new();
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    let sign = if value < 0. && digits != "0" { "-" } else { "" };
    let number = format!("{grouped}{rest}{suffix}");
    match unit {
        "$" | "£" | "€" | "¥" => format!("{sign}{unit}{number}"),
        "" | "%" => format!("{sign}{number}{unit}"),
        unit => format!("{sign}{number} {unit}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_well() {
        let shown: Vec<_> = [0., 0.125, 1284., 9999.5, 12_940., 999_999., -4.2e6, 3e9]
            .iter()
            .map(|v| show(*v, ""))
            .collect();
        assert_eq!(shown, ["0", "0.125", "1,284", "9,999.5", "12.9K", "1M", "-4.2M", "3B"]);
        assert_eq!(show(-4.5, "$"), "-$4.5");
        assert_eq!((show(38., "%"), show(12., "ms")), ("38%".into(), "12 ms".into()));
    }

    #[test]
    fn short_columns_keep_their_width() {
        // The table that prompted this: numbers wrapped so titles could have more.
        let rows = [
            vec!["PR", "Title", "Review", "Checks", "Updated"],
            vec!["#6147", "BOO-12403: Count errored spider runs as finished and retry Vantage job details",
                "Needed, nobody requested", "Pending", "Dec 16"],
        ];
        let needs = column_needs(5, rows.into_iter());
        let shared = share_columns(&needs, 680.);
        assert!((shared.iter().map(|s| s.0).sum::<f32>() - 1.).abs() < 0.01, "{shared:?}");
        let one_line: Vec<_> = shared.iter().map(|s| s.1).collect();
        assert_eq!(one_line, [true, false, false, true, true]);
        // Measured in the system font, plus padding: what each really takes.
        for (need, real) in needs.iter().zip([35.3, 450.8, 154.1, 46., 48.7]) {
            assert!(*need >= real + 16., "{need} for {real}");
        }
        let roomy = share_columns(&needs, needs.iter().sum::<f32>() + 100.);
        assert!(roomy[0].1 && roomy[2].1 && roomy[4].1, "{roomy:?}");
        // Too many to fit any way: all give some up, and none vanish.
        let many = share_columns(&[100.; 12], 600.);
        assert!(many.iter().all(|(w, fits)| *w > 0.08 && !fits));
    }

    #[test]
    fn ticks_are_round_and_cover_the_data() {
        assert_eq!(ticks(3., 37.), [0., 10., 20., 30., 40.]);
        assert_eq!(ticks(0., 0.), [0., 0.25, 0.5, 0.75, 1.]);
        for (low, high) in [(-13., 8.), (0., 1e-6), (0., 7.3e11), (-5., -1.), (99., 100.)] {
            let t = ticks(low, high);
            assert!(t[0] <= low && *t.last().unwrap() >= high * 0.999 && t.len() <= 8, "{t:?}");
            assert!(t.contains(&0.));
        }
    }
}
