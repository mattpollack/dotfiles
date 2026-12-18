//! Drawing for `figure.rs` and `markdown.rs`.

use gpui::{AnyView, Bounds, HighlightStyle, InteractiveText, PathBuilder, Pixels, StyledText, fill, point, relative};

use super::*;
use crate::{
    figure::{self, Chart, ChartKind, Figure, Series, TABLE_ROWS},
    markdown::{Block, Drawn, Spans},
};

const AXIS: f32 = 48.;
const THICKEST: f32 = 24.;

struct Tip(Vec<(Option<Rgba>, String)>);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(theme::border())
            .bg(theme::bg_raised())
            .text_size(theme::sz(12.))
            .text_color(theme::fg())
            .font_family(theme::UI_FONT)
            .children(self.0.iter().map(|(color, text)| {
                div().flex().items_center().gap_2().children(color.map(swatch)).child(text.clone())
            }))
    }
}

fn tip(lines: Vec<(Option<Rgba>, String)>) -> impl Fn(&mut Window, &mut App) -> AnyView {
    move |_, cx| cx.new(|_| Tip(lines.clone())).into()
}

fn swatch(color: Rgba) -> gpui::Div {
    div().flex_none().size(theme::sz(8.)).rounded_full().bg(color)
}

fn note(text: impl Into<SharedString>) -> gpui::Div {
    div().text_size(theme::sz(12.)).text_color(theme::muted()).child(text.into())
}

fn series_color(series: &Series, index: usize) -> Rgba {
    series.color.as_deref().map_or_else(|| theme::series(index), color_of)
}

/// The label, then every series' value at it.
fn tip_for(chart: &Chart, at: usize) -> Vec<(Option<Rgba>, String)> {
    let mut lines = vec![(None, chart.labels[at].clone())];
    for (i, s) in chart.series.iter().enumerate() {
        let value = s.values[at].map_or("no data".into(), |v| figure::show(v, &chart.unit));
        let named = if s.name.is_empty() { value } else { format!("{}  {value}", s.name) };
        lines.push((Some(series_color(s, i)), named));
    }
    if chart.stacked && chart.series.len() > 1 {
        let total = chart.series.iter().filter_map(|s| s.values[at]).sum();
        lines.push((None, format!("Total  {}", figure::show(total, &chart.unit))));
    }
    if let Some((value, label)) = &chart.target {
        let label = if label.is_empty() { "Target" } else { label };
        lines.push((None, format!("{label}  {}", figure::show(*value, &chart.unit))));
    }
    lines
}

/// For each series, what it spans at each label. Stacked series sit on those
/// before them.
fn spans_of(chart: &Chart) -> Vec<Vec<Option<(f64, f64)>>> {
    let mut base = vec![0.; chart.labels.len()];
    let stack = chart.stacked && chart.kind != ChartKind::Line;
    chart
        .series
        .iter()
        .map(|s| {
            s.values
                .iter()
                .zip(&mut base)
                .map(|(value, base)| {
                    let from = *base;
                    value.map(|v| {
                        if stack {
                            *base += v;
                        }
                        (from, from + v)
                    })
                })
                .collect()
        })
        .collect()
}

fn line(from: gpui::Point<Pixels>, to: gpui::Point<Pixels>, dashed: bool, color: Rgba, window: &mut Window) {
    let mut path = PathBuilder::stroke(px(1.5));
    if dashed {
        path = path.dash_array(&[px(6.), px(4.)]);
    }
    path.move_to(from);
    path.line_to(to);
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// Everything inside the axes.
fn paint_plot(chart: &Chart, low: f64, high: f64, ticks: &[f64], grown: f32, bounds: Bounds<Pixels>, window: &mut Window) {
    let (width, height) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    let slot = width / chart.labels.len() as f32;
    let y = |v: f64| bounds.origin.y + px(height * (1. - ((v - low) / (high - low)) as f32));
    let x = |i: usize| bounds.origin.x + px(slot * (i as f32 + 0.5));
    for tick in ticks {
        let color = if *tick == 0. { theme::faint() } else { theme::tint(theme::faint(), 0.35) };
        window.paint_quad(fill(Bounds::new(point(bounds.origin.x, y(*tick)), size(px(width), px(1.))), color));
    }
    let mut spans = spans_of(chart);
    for (from, to) in spans.iter_mut().flatten().flatten() {
        (*from, *to) = (*from * grown as f64, *to * grown as f64);
    }
    if chart.kind == ChartKind::Column {
        // Side by side unless stacked, with a gap wherever bars touch.
        let side = if chart.stacked { 1 } else { chart.series.len() };
        let thick = ((slot * 0.8) / side as f32 - 2.).clamp(1., THICKEST);
        for (s, spans) in spans.iter().enumerate() {
            let color = series_color(&chart.series[s], s);
            let lane = if chart.stacked { 0. } else { s as f32 };
            for (i, span) in spans.iter().enumerate() {
                let Some((from, to)) = span.filter(|(from, to)| from != to) else { continue };
                let left = x(i) + px((thick + 2.) * (lane - side as f32 / 2.) + 1.);
                let (top, mut bottom) = (y(from.max(to)), y(from.min(to)));
                if from > 0. {
                    bottom -= px(2.);
                }
                let tall = (bottom - top).max(px(1.));
                let ends = !chart.stacked || spans_above(&chart.series[s + 1..], i);
                let round = if ends { px(4.).min(tall).min(px(thick / 2.)) } else { px(0.) };
                let corners = if to >= from {
                    gpui::Corners { top_left: round, top_right: round, ..Default::default() }
                } else {
                    gpui::Corners { bottom_left: round, bottom_right: round, ..Default::default() }
                };
                window.paint_quad(fill(Bounds::new(point(left, top), size(px(thick), tall)), color).corner_radii(corners));
            }
        }
    }
    if let Some((target, _)) = &chart.target {
        line(point(bounds.origin.x, y(*target)), point(bounds.origin.x + px(width), y(*target)), true, theme::muted(), window);
    }
    if matches!(chart.kind, ChartKind::Line | ChartKind::Area) {
        for (s, spans) in spans.iter().enumerate() {
            let color = series_color(&chart.series[s], s);
            // Missing data breaks the line rather than being guessed at.
            for run in runs(spans) {
                let at = |i: usize, v: f64| point(x(i), y(v));
                if chart.kind == ChartKind::Area && run.len() > 1 {
                    let mut area = PathBuilder::fill();
                    area.move_to(at(run[0].0, run[0].1.0));
                    run.iter().for_each(|(i, (_, to))| area.line_to(at(*i, *to)));
                    run.iter().rev().for_each(|(i, (from, _))| area.line_to(at(*i, *from)));
                    area.close();
                    if let Ok(area) = area.build() {
                        window.paint_path(area, theme::tint(color, 0.14));
                    }
                }
                if run.len() > 1 {
                    let mut path = PathBuilder::stroke(px(2.));
                    path.move_to(at(run[0].0, run[0].1.1));
                    run[1..].iter().for_each(|(i, (_, to))| path.line_to(at(*i, *to)));
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                }
                let (i, (_, to)) = *run.last().unwrap();
                for (radius, color) in [(6., theme::bg_dark()), (4., color)] {
                    let corner = at(i, to) - point(px(radius), px(radius));
                    window.paint_quad(
                        fill(Bounds::new(corner, size(px(radius * 2.), px(radius * 2.))), color).corner_radii(px(radius)),
                    );
                }
            }
        }
    }
}

fn spans_above(series: &[Series], at: usize) -> bool {
    series.iter().all(|s| s.values[at].unwrap_or(0.) == 0.)
}

type Run = Vec<(usize, (f64, f64))>;

/// Split where there is no data.
fn runs(spans: &[Option<(f64, f64)>]) -> Vec<Run> {
    let mut runs: Vec<Run> = vec![vec![]];
    for (i, span) in spans.iter().enumerate() {
        match span {
            Some(span) => runs.last_mut().unwrap().push((i, *span)),
            None => runs.push(vec![]),
        }
    }
    runs.retain(|r| !r.is_empty());
    runs
}

fn legend(chart: &Chart) -> Option<gpui::Div> {
    (chart.series.len() > 1).then(|| {
        div().flex().flex_wrap().gap_x_4().gap_y_1().children(chart.series.iter().enumerate().map(|(i, s)| {
            div().flex().items_center().gap_1().child(swatch(series_color(s, i))).child(note(s.name.clone()))
        }))
    })
}

fn draw_plot(chart: &Chart, width: f32, id: usize, length: Duration) -> gpui::Div {
    let spans = spans_of(chart);
    let ends = || spans.iter().flatten().flatten().flat_map(|(from, to)| [*from, *to]).chain(chart.target.iter().map(|t| t.0));
    let ticks = figure::ticks(ends().fold(0., f64::min), ends().fold(0., f64::max));
    let (low, high) = (ticks[0], *ticks.last().unwrap());
    let count = chart.labels.len();
    // A word would not fit on the axis; it is beside the title instead.
    let unit = if figure::is_symbol(&chart.unit) { chart.unit.as_str() } else { "" };
    let up = |v: f64| ((v - low) / (high - low)) as f32;

    let longest = chart.labels.iter().map(|l| l.chars().count()).max().unwrap_or(0).min(16) as f32;
    let slot = (width - AXIS).max(80.) / count as f32;
    let every = (((longest * 6.5 + 12.) / slot).ceil() as usize).max(1);
    let axis_label = |text: String| note(text).text_size(theme::sz(11.)).line_height(theme::sz(14.));

    // With room and only one series, say the values on the bars themselves.
    let caps = chart.kind == ChartKind::Column && chart.series.len() == 1 && slot >= 34.;
    let last = (matches!(chart.kind, ChartKind::Line | ChartKind::Area) && chart.series.len() == 1)
        .then(|| chart.series[0].values.iter().rposition(Option::is_some))
        .flatten();
    let labelled = (0..count).filter(|i| caps || last == Some(*i)).filter_map(|i| {
        let value = chart.series[0].values[i]?;
        let above = up(value.max(0.)) * chart.height + 6.;
        Some(
            axis_label(figure::show(value, unit))
                .absolute()
                .bottom(theme::sz(above))
                .w(theme::sz(80.))
                .text_color(theme::fg())
                .map(|d| match caps {
                    true => d.left(relative((i as f32 + 0.5) / count as f32)).ml(theme::sz(-40.)).text_center(),
                    false => d.right(relative(1. - (i as f32 + 1.) / count as f32)).text_right(),
                }),
        )
    });
    let (drawn, at_ticks) = (chart.clone(), ticks.clone());
    let plot = div()
        .relative()
        .flex_1()
        .min_w_0()
        .h(theme::sz(chart.height))
        .child(motion::follow("plot", 0., 1., length, move |grown| {
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| paint_plot(&drawn, low, high, &at_ticks, grown, bounds, window),
            )
            .absolute()
            .size_full()
            .into_any_element()
        }))
        .children(labelled)
        .child(div().absolute().size_full().flex().children((0..count).map(|i| {
            div()
                .id(("slot", id * 1000 + i))
                .debug_selector(|| format!("slot-{i}"))
                .flex_1()
                .h_full()
                .hover(|d| d.bg(theme::tint(theme::fg(), 0.06)))
                .tooltip(tip(tip_for(chart, i)))
        })));
    let axis = div().relative().flex_none().w(theme::sz(AXIS)).h(theme::sz(chart.height)).children(ticks.iter().map(|t| {
        axis_label(figure::show(*t, unit))
            .absolute()
            .right(theme::sz(8.))
            .bottom(theme::sz(up(*t) * chart.height - 7.))
            .whitespace_nowrap()
    }));
    let names = div().ml(theme::sz(AXIS)).h(theme::sz(16.)).relative().children((0..count).step_by(every).map(|i| {
        axis_label(chart.labels[i].clone())
            .absolute()
            .left(relative(i as f32 / count as f32))
            .w(relative(every.min(count - i) as f32 / count as f32))
            .truncate()
            .when(every == 1, |d| d.text_center())
    }));
    div()
        .flex()
        .flex_col()
        .gap_1()
        // Room for what is written above the tallest mark.
        .pt(theme::sz(if caps || last.is_some() { 18. } else { 6. }))
        .child(div().flex().child(axis).child(plot))
        .child(names)
}

fn draw_bars(chart: &Chart, id: usize, length: Duration) -> gpui::Div {
    let single = chart.series.len() == 1;
    let totals = |i: usize| chart.series.iter().filter_map(|s| s.values[i]).sum::<f64>();
    let most = match chart.stacked {
        true => (0..chart.labels.len()).map(totals).fold(0., f64::max),
        false => chart.series.iter().flat_map(|s| &s.values).flatten().fold(0., |a, b| f64::max(a, *b)),
    }
    .max(f64::MIN_POSITIVE);
    let value = |v: Option<f64>| {
        note(v.map_or("–".into(), |v| figure::show(v, &chart.unit)))
            .text_color(theme::fg())
            .whitespace_nowrap()
            .debug_selector(|| format!("value-{}", v.unwrap_or(0.)))
    };
    let bar = |name: usize, v: f64, color: Rgba, thick: f32, ends: bool| {
        motion::follow(("bar", name), 0., (v / most) as f32, length, move |share| {
            div()
                .flex_none()
                .h(theme::sz(thick))
                // Leaves the end of the row for the number.
                .w(relative(share * 0.84))
                .min_w(px(1.))
                .when(ends, |d| d.rounded_r(px(4.)))
                .bg(color)
                .debug_selector(|| format!("length-{v}"))
                .into_any_element()
        })
    };
    div().flex().flex_col().gap_1().children(chart.labels.iter().enumerate().map(|(i, label)| {
        let bars = if chart.stacked && !single {
            div().flex().items_center().child(div().flex_1().flex().gap(px(2.)).items_center().children(
                chart.series.iter().enumerate().filter_map(|(s, series)| {
                    let v = series.values[i].filter(|v| *v > 0.)?;
                    let ends = spans_above(&chart.series[s + 1..], i);
                    Some(bar(s, v, series_color(series, s), 14., ends))
                }),
            ).child(value(Some(totals(i))).ml_2()))
        } else {
            div().flex().flex_col().gap(px(2.)).children(chart.series.iter().enumerate().map(|(s, series)| {
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(bar(s, series.values[i].unwrap_or(0.), series_color(series, s), if single { 14. } else { 10. }, true))
                    .child(value(series.values[i]))
            }))
        };
        div()
            .id(("bar", id * 1000 + i))
            .debug_selector(|| format!("bar-{i}"))
            .flex()
            .items_center()
            .gap_3()
            .rounded_sm()
            .hover(|d| d.bg(theme::tint(theme::fg(), 0.06)))
            .tooltip(tip(tip_for(chart, i)))
            .child(div().w(relative(0.28)).flex_none().truncate().text_right().text_size(theme::sz(12.)).child(label.clone()))
            .child(bars.flex_1().min_w_0())
    }))
}

fn draw_share(chart: &Chart, id: usize) -> gpui::Div {
    let values: Vec<f64> = chart.series[0].values.iter().map(|v| v.unwrap_or(0.)).collect();
    let total: f64 = values.iter().sum();
    let share = |v: f64| figure::show((v / total * 1000.).round() / 10., "%");
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(div().flex().h(theme::sz(20.)).children(values.iter().enumerate().filter(|(_, v)| **v > 0.).map(|(i, v)| {
            div()
                .id(("share", id * 1000 + i))
                .h_full()
                .w(relative((*v / total) as f32))
                .min_w(px(2.))
                .border_r_2()
                .border_color(theme::bg_dark())
                .rounded(px(4.))
                .bg(theme::series(i))
                .tooltip(tip(vec![(Some(theme::series(i)), format!("{}  {}  {}", chart.labels[i], figure::show(*v, &chart.unit), share(*v)))]))
        })))
        .children(values.iter().enumerate().map(|(i, v)| {
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(theme::sz(12.))
                .child(swatch(theme::series(i)))
                .child(div().flex_1().min_w_0().truncate().child(chart.labels[i].clone()))
                .child(figure::show(*v, &chart.unit))
                .child(note(share(*v)).w(theme::sz(48.)).text_right())
        }))
}

fn sparkline(values: &[f64]) -> impl IntoElement {
    let (low, high) = values.iter().fold((f64::MAX, f64::MIN), |(l, h), v| (l.min(*v), h.max(*v)));
    let values = values.to_vec();
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let mut path = PathBuilder::stroke(px(1.5));
            for (i, v) in values.iter().enumerate() {
                let across = i as f32 / (values.len() - 1) as f32;
                let up = if high > low { ((v - low) / (high - low)) as f32 } else { 0.5 };
                let at = bounds.origin + point(bounds.size.width * across, bounds.size.height * (1. - up));
                if i == 0 { path.move_to(at) } else { path.line_to(at) }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, theme::series(0));
            }
        },
    )
    .w_full()
    .h(theme::sz(22.))
}

fn draw_spans(spans: &Spans, id: impl Into<gpui::ElementId>) -> AnyElement {
    let styles = spans.styles.iter().map(|(range, style)| {
        let highlight = HighlightStyle {
            color: match (style.link, style.code) {
                (true, _) => Some(theme::accent().into()),
                (_, true) => Some(theme::yellow().into()),
                _ => None,
            },
            font_weight: style.bold.then_some(gpui::FontWeight::BOLD),
            font_style: style.italic.then_some(gpui::FontStyle::Italic),
            background_color: style.code.then(|| theme::bg_raised().into()),
            underline: style.link.then(|| gpui::UnderlineStyle { thickness: px(1.), ..Default::default() }),
            strikethrough: style.strike.then(|| gpui::StrikethroughStyle { thickness: px(1.), ..Default::default() }),
            ..Default::default()
        };
        (range.clone(), highlight)
    });
    let text = StyledText::new(spans.text.clone()).with_highlights(styles.collect::<Vec<_>>());
    if spans.links.is_empty() {
        return text.into_any_element();
    }
    let (ranges, urls): (Vec<_>, Vec<_>) = spans.links.iter().cloned().unzip();
    let shown = spans.links.clone();
    InteractiveText::new(id, text)
        .on_click(ranges, move |i, _, _| {
            if urls[i].starts_with("https://") || urls[i].starts_with("http://") {
                system::open(&urls[i]);
            }
        })
        // A link's text can say anything; show where it goes.
        .tooltip(move |at, _, cx| {
            let (_, url) = shown.iter().find(|(range, _)| range.contains(&at))?;
            Some(cx.new(|_| Tip(vec![(None, url.clone())])).into())
        })
        .into_any_element()
}

impl Genie {
    pub(super) fn draw_figure(&self, figure: &Figure, scope: &mut Scope, cx: &mut Context<Self>) -> AnyElement {
        let id = scope.next_id;
        let length = if scope.moves || scope.compact && !self.still { motion::VALUE } else { Duration::ZERO };
        match figure {
            Figure::Stat { label, value, delta, good, trend } => div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .debug_selector(|| format!("stat-{label}"))
                .child(note(label.clone()).truncate())
                .child(
                    div()
                        .text_size(theme::sz(24.))
                        .line_height(theme::sz(30.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .truncate()
                        .child(value.clone()),
                )
                .when(!delta.is_empty(), |d| {
                    d.child(note(delta.clone()).truncate().when_some(*good, |d, good| {
                        d.text_color(if good { theme::green() } else { theme::red() })
                    }))
                })
                .when(trend.len() > 1, |d| d.child(sparkline(trend)))
                .into_any_element(),
            Figure::Facts(rows) => div()
                .flex()
                .flex_col()
                .gap_1()
                .text_size(theme::sz(13.))
                .children(rows.iter().map(|(name, value)| {
                    div()
                        .flex()
                        .gap_3()
                        .child(div().w(relative(0.3)).flex_none().text_color(theme::muted()).child(name.clone()))
                        .child(div().flex_1().min_w_0().child(value.clone()))
                }))
                .into_any_element(),
            Figure::Badge { text, color } => div()
                .flex_none()
                .px_2()
                .rounded_full()
                .bg(theme::tint(color_of(color), 0.16))
                .text_color(color_of(color))
                .text_size(theme::sz(11.))
                .line_height(theme::sz(18.))
                .child(text.clone())
                .into_any_element(),
            Figure::Progress { label, value, color } => {
                let color = color_of(color);
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w(theme::sz(90.))
                    .when(!label.is_empty(), |d| d.child(note(label.clone()).truncate()))
                    .child(
                        div()
                            .flex_1()
                            .h(theme::sz(6.))
                            .rounded_full()
                            .bg(theme::tint(color, 0.2))
                            .child(motion::follow(("progress", if scope.compact { id } else { 0 }), 0., *value, length, move |value| {
                                div().h_full().w(relative(value)).rounded_full().bg(color).into_any_element()
                            })),
                    )
                    .child(note(format!("{:.0}%", value * 100.)))
                    .into_any_element()
            }
            Figure::Chart(chart) => div()
                .flex()
                .flex_col()
                .gap_2()
                .child({
                    let on_axis = !matches!(chart.kind, ChartKind::Bar | ChartKind::Share);
                    let word = on_axis && !chart.unit.is_empty() && !figure::is_symbol(&chart.unit);
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(theme::sz(13.))
                        .when(!chart.title.is_empty(), |d| {
                            d.child(div().font_weight(gpui::FontWeight::SEMIBOLD).child(chart.title.clone()))
                        })
                        .when(word, |d| d.child(note(chart.unit.clone())))
                })
                .children(legend(chart))
                .child(match chart.kind {
                    ChartKind::Bar => draw_bars(chart, id, length),
                    ChartKind::Share => draw_share(chart, id),
                    _ => draw_plot(chart, scope.width, id, length),
                })
                .into_any_element(),
            Figure::Table { columns, rows } => {
                let widths = figure::share_columns(&figure::table_needs(columns, rows), scope.width);
                let cell = |i: usize, text: &str| {
                    div()
                        .w(relative(widths[i].0))
                        .flex_none()
                        .flex()
                        .min_w_0()
                        .px_2()
                        .py_1()
                        .debug_selector(|| format!("cell-{text}"))
                        .when(columns[i].1 && !rows.is_empty(), |d| d.justify_end())
                        // Wraps if the column is narrower than planned,
                        // rather than running into the next one.
                        .child(div().min_w_0().debug_selector(|| format!("words-{text}")).child(Words(text.to_string().into())))
                };
                let body: Vec<_> = rows.iter().take(TABLE_ROWS).enumerate().map(|(r, row)| {
                    let url = row.url.clone();
                    div()
                        .id(("cells", id * 1000 + r))
                        .flex()
                        .border_t_1()
                        .border_color(theme::tint(theme::faint(), 0.35))
                        .children(row.cells.iter().enumerate().map(|(i, text)| cell(i, text)))
                        .when(!url.is_empty(), |d| {
                            d.cursor_pointer().hover(|d| d.bg(theme::bg_hover())).on_click(cx.listener(move |this, _, _, cx| {
                                let item = Item { kind: "url".into(), id: url.clone(), value: url.clone(), ..Default::default() };
                                this.act(item, None, cx);
                            }))
                        })
                }).collect();
                let more = rows.len().saturating_sub(TABLE_ROWS);
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .text_size(theme::sz(12.))
                    .child(
                        div()
                            .flex()
                            .text_color(theme::muted())
                            .children(columns.iter().enumerate().map(|(i, (name, _))| cell(i, name))),
                    )
                    .children(body)
                    .when(more > 0, |d| d.child(note(format!("and {more} more")).px_2().pt_1()))
                    .into_any_element()
            }
            Figure::Timeline(events) => div()
                .flex()
                .flex_col()
                .children(events.iter().enumerate().map(|(i, event)| {
                    let last = i + 1 == events.len();
                    div()
                        .flex()
                        .gap_3()
                        .text_size(theme::sz(13.))
                        .child(note(event.time.clone()).flex_none().w(theme::sz(84.)).pt(px(1.)).text_right())
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .flex_col()
                                .items_center()
                                .pt(theme::sz(6.))
                                .child(swatch(color_of(&event.color)))
                                .when(!last, |d| d.child(div().flex_1().w(px(1.)).bg(theme::border()))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .when(!last, |d| d.pb_3())
                                .child(event.title.clone())
                                .when(!event.text.is_empty(), |d| d.child(note(event.text.clone()))),
                        )
                }))
                .into_any_element(),
            Figure::Markdown(text) => {
                // An extension draws with elements, so a drawing in its text
                // is only text.
                let text = text.replace("```genie", "```");
                self.draw_blocks(&crate::markdown::parse(&text, &[]), id, cx)
            }
        }
    }

    pub(super) fn draw_blocks(&self, blocks: &[Block], id: usize, cx: &mut Context<Self>) -> AnyElement {
        let drawn: Vec<_> = blocks.iter().enumerate().map(|(i, block)| self.draw_block(block, i, cx)).collect();
        div().id(("blocks", id)).flex().flex_col().gap_2().min_w_0().children(drawn).into_any_element()
    }

    fn draw_block(&self, block: &Block, i: usize, cx: &mut Context<Self>) -> AnyElement {
        match block {
            Block::Text { level, quote, indent, marker, spans } => {
                let size = match level {
                    1 => 19.,
                    2 => 17.,
                    _ => 14.,
                };
                div()
                    .flex()
                    .gap_2()
                    .ml(theme::sz(16. * indent.saturating_sub(1) as f32))
                    .text_size(theme::sz(size))
                    .line_height(theme::sz(size * 1.5))
                    .when(*level > 0, |d| d.font_weight(gpui::FontWeight::SEMIBOLD).when(i > 0, |d| d.pt_1()))
                    .when(*quote, |d| d.pl_3().border_l_2().border_color(theme::faint()).text_color(theme::muted()))
                    .when(*indent > 0, |d| {
                        d.child(div().flex_none().w(theme::sz(18.)).text_right().text_color(theme::muted()).child(marker.clone()))
                    })
                    .child(div().flex_1().min_w_0().child(draw_spans(spans, ("text", i))))
                    .into_any_element()
            }
            Block::Code(code) => {
                let copied = code.clone();
                div()
                    .relative()
                    .p_2()
                    .rounded_md()
                    .bg(theme::bg_dark())
                    .font_family(theme::MONO_FONT)
                    .text_size(theme::sz(12.))
                    .line_height(theme::sz(17.))
                    .child(div().pr(theme::sz(52.)).child(code.clone()))
                    .child(
                        div().absolute().top_1().right_1().font_family(theme::UI_FONT).child(
                            button(("copy", i), "Copy").text_size(theme::sz(11.)).px_2().py_0().on_click(cx.listener(
                                move |_, _, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(copied.clone())),
                            )),
                        ),
                    )
                    .into_any_element()
            }
            Block::Table { head, rows } => {
                let widths = figure::share_columns(&markdown::cell_needs(head, rows), self.width() - 60.);
                let cells = |cells: &[Spans], r: usize| {
                    div().flex().children(cells.iter().enumerate().map(|(c, spans)| {
                        div().debug_selector(|| format!("markdown-{r}-{c}")).w(relative(widths[c].0)).flex_none().min_w_0().px_2().py_1().child(draw_spans(spans, ("cell", r * 100 + c)))
                    })).into_any_element()
                };
                let rows = rows.iter().enumerate().map(|(r, row)| {
                    div().border_t_1().border_color(theme::tint(theme::faint(), 0.35)).child(cells(row, r + 1))
                });
                div()
                    .id(("table", i))
                    .w(px(self.width() - 60.))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .text_size(theme::sz(13.))
                    .child(div().text_color(theme::muted()).child(cells(head, 0)))
                    .children(rows)
                    .into_any_element()
            }
            Block::Rule => div().h(px(1.)).bg(theme::border()).into_any_element(),
            Block::Drawing { drawn, .. } => match drawn {
                Drawn::Pending if self.busy => note("Drawing…").into_any_element(),
                Drawn::Pending => note("This drawing was not finished").into_any_element(),
                Drawn::Replaced => div().into_any_element(),
                Drawn::Failed(error) => note(format!("Couldn't draw this: {}", brief(error))).into_any_element(),
                Drawn::Done(node, _) => {
                    let mut scope = Scope { inline: true, width: self.width() - CHAT_INSET, ..Scope::new("") };
                    // An exact width: left to itself the box can shrink to its
                    // contents, and columns are shares of the full width.
                    let body = div()
                        .debug_selector(|| "drawing".into())
                        .w(px(self.width() - CHAT_INSET + 26.))
                        .max_w_full()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(theme::border())
                        .bg(theme::bg_dark())
                        .child(self.draw_tree(node, &mut scope, cx));
                    div().id(("drawing", i)).child(self.appear(body, "drawing".into())).into_any_element()
                }
            },
        }
    }
}
