//! Claude's replies, as blocks to draw. A fenced block marked `genie` is a
//! drawing: Luau that returns `ui` elements, run once in a sandbox of its own.

use std::{ops::Range, rc::Rc};

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::{figure, host::Extension, layout::Layout, node::Node};

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Spans {
    pub text: String,
    /// In order and not overlapping.
    pub styles: Vec<(Range<usize>, Style)>,
    pub links: Vec<(Range<usize>, String)>,
}

#[derive(Debug, Clone)]
pub enum Block {
    /// Level 0 is body text.
    Text { level: u8, quote: bool, indent: usize, marker: String, spans: Spans },
    Code(String),
    Table { head: Vec<Spans>, rows: Vec<Vec<Spans>> },
    Rule,
    Drawing { source: String, drawn: Drawn },
}

#[derive(Debug, Clone)]
pub enum Drawn {
    /// Still being written.
    Pending,
    Done(Rc<Node>, Layout),
    Failed(String),
    /// Failed, and Claude has been asked for another.
    Replaced,
}

impl Block {
    /// The width a table in it would like, or 0.
    pub fn needs_width(&self) -> f32 {
        match self {
            Block::Table { head, rows } => cell_needs(head, rows).iter().sum(),
            Block::Drawing { drawn: Drawn::Done(node, _), .. } => node.needs_width(),
            _ => 0.,
        }
    }
}

pub fn cell_needs(head: &[Spans], rows: &[Vec<Spans>]) -> Vec<f32> {
    // Drawn a little larger than a ui.table.
        let columns = head.len();
    let head = head.iter().map(|s| s.text.as_str()).collect();
    let needs = figure::column_needs(columns, std::iter::once(head).chain(rows.iter().map(|row| row.iter().map(|s| s.text.as_str()).collect())));
    needs.into_iter().map(|n| n * 13. / 12.).collect()
}

/// `before` is the previous parse of a shorter version of the same text, so
/// that finished drawings are not run again for every word that follows.
pub fn parse(text: &str, before: &[Block]) -> Vec<Block> {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut out = vec![];
    let mut spans = Spans::default();
    let mut style = Style::default();
    let (mut level, mut quote) = (0, 0);
    // For each open list, the next number if it has them.
    let mut lists: Vec<Option<u64>> = vec![];
    let mut marker = String::new();
    let mut link: Option<(usize, String)> = None;
    let mut code: Option<(bool, String)> = None;
    let (mut head, mut rows, mut row) = (vec![], vec![], vec![]);

    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        macro_rules! flush {
            () => {
                if !spans.text.trim().is_empty() {
                    out.push(Block::Text {
                        level,
                        quote: quote > 0,
                        indent: lists.len(),
                        marker: std::mem::take(&mut marker),
                        spans: std::mem::take(&mut spans),
                    });
                } else {
                    spans = Spans::default();
                }
            };
        }
        let mut push = |text: &str, style: Style| {
            let start = spans.text.len();
            spans.text += text;
            if style != Style::default() && !text.is_empty() {
                spans.styles.push((start..spans.text.len(), style));
            }
        };
        match event {
            Event::Text(text) => match &mut code {
                Some((_, code)) => *code += &text,
                None => push(&text, style),
            },
            Event::Code(text) => push(&text, Style { code: true, ..style }),
            // Not HTML here: show what was written.
            Event::Html(text) | Event::InlineHtml(text) => push(&text, style),
            Event::SoftBreak => push(" ", style),
            Event::HardBreak => push("\n", style),
            Event::TaskListMarker(done) => marker = if done { "☑" } else { "☐" }.into(),
            Event::Rule => out.push(Block::Rule),
            Event::Start(tag) => match tag {
                Tag::Heading { level: l, .. } => level = l as u8,
                Tag::BlockQuote(_) => quote += 1,
                Tag::Strong => style.bold = true,
                Tag::Emphasis => style.italic = true,
                Tag::Strikethrough => style.strike = true,
                Tag::Link { dest_url, .. } => {
                    style.link = true;
                    link = Some((spans.text.len(), dest_url.to_string()));
                }
                Tag::List(start) => {
                    flush!(); // the parent item's own text comes first
                    lists.push(start);
                }
                Tag::Item => {
                    marker = match lists.last_mut() {
                        Some(Some(n)) => {
                            *n += 1;
                            format!("{}.", *n - 1)
                        }
                        _ => "•".into(),
                    }
                }
                Tag::CodeBlock(kind) => {
                    flush!();
                    let drawing = matches!(&kind, CodeBlockKind::Fenced(lang) if lang.trim() == "genie");
                    code = Some((drawing, String::new()));
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph | TagEnd::Item | TagEnd::HtmlBlock => flush!(),
                TagEnd::Heading(_) => {
                    flush!();
                    level = 0;
                }
                TagEnd::BlockQuote(_) => quote -= 1,
                TagEnd::Strong => style.bold = false,
                TagEnd::Emphasis => style.italic = false,
                TagEnd::Strikethrough => style.strike = false,
                TagEnd::Link => {
                    style.link = false;
                    if let Some((start, url)) = link.take() {
                        spans.links.push((start..spans.text.len(), url));
                    }
                }
                TagEnd::List(_) => drop(lists.pop()),
                TagEnd::CodeBlock => {
                    let Some((drawing, code)) = code.take() else { continue };
                    if !drawing {
                        out.push(Block::Code(code.trim_end().into()));
                        continue;
                    }
                    let written = text[range].trim_end();
                    let closed = written.lines().count() > 1
                        && written.lines().last().is_some_and(|l| l.trim().starts_with("```"));
                    let known = before.iter().find_map(|b| match b {
                        Block::Drawing { source, drawn } if *source == code && !matches!(drawn, Drawn::Pending) => {
                            Some(drawn.clone())
                        }
                        _ => None,
                    });
                    let drawn = match known {
                        Some(drawn) => drawn,
                        None if closed => draw(&code).map_or_else(Drawn::Failed, |(n, l)| Drawn::Done(Rc::new(n), l)),
                        None => Drawn::Pending,
                    };
                    out.push(Block::Drawing { source: code, drawn });
                }
                TagEnd::TableCell => row.push(std::mem::take(&mut spans)),
                TagEnd::TableHead => head = std::mem::take(&mut row),
                TagEnd::TableRow => rows.push(std::mem::take(&mut row)),
                TagEnd::Table => out.push(Block::Table {
                    head: std::mem::take(&mut head),
                    rows: std::mem::take(&mut rows),
                }),
                _ => {}
            },
            _ => {}
        }
    }
    out
}

/// Run a drawing. Nothing of it survives but the tree, so it cannot hold code.
pub fn draw(source: &str) -> Result<(Node, Layout), String> {
    let code = source.trim();
    let code = if code.starts_with("ui.") { format!("return {code}") } else { code.into() };
    let drawing = Extension::load("drawing", &format!("return {{ view = function() {code}\nend }}"), None)?;
    let (node, layout) = drawing.arranged_view()?;
    if layout.input_below {
        return Err("a drawing cannot move the text area; only an extension can use `input`".into());
    }
    if node.has_code() {
        return Err("a drawing cannot use on_click or on_select; give a button `ask`, and list items a `kind` or `url`".into());
    }
    if !node.terminals().is_empty() {
        return Err("a drawing cannot hold a terminal; only an extension can".into());
    }
    if node.is_blank() {
        return Err("it drew nothing; return a ui element".into());
    }
    Ok((node, layout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replies_become_blocks() {
        let blocks = parse(
            "## Hi\nSome **bold *both*** and `code`, [a link](https://x.y).\n\n1. one\n   - inner\n2. two\n\n\
             > said\n\n```sh\nls\n```\n\n| a | b |\n|---|--:|\n| 1 | **2** |\n\n---\n<b>raw</b>",
            &[],
        );
        let texts: Vec<_> = blocks
            .iter()
            .filter_map(|b| match b {
                Block::Text { level, quote, indent, marker, spans } => {
                    Some(format!("{level}{quote}{indent}{marker}{}", spans.text))
                }
                _ => None,
            })
            .collect();
        assert_eq!(texts, [
            "2false0Hi",
            "0false0Some bold both and code, a link.",
            "0false11.one",
            "0false2•inner",
            "0false12.two",
            "0true0said",
            "0false0<b>raw</b>",
        ]);
        let Block::Text { spans, .. } = &blocks[1] else { panic!() };
        assert_eq!(spans.styles.len(), 4);
        assert!(spans.styles[1].1.bold && spans.styles[1].1.italic);
        assert_eq!(&spans.text[spans.links[0].0.clone()], "a link");
        assert!(blocks.iter().any(|b| matches!(b, Block::Code(c) if c == "ls")));
        assert!(blocks.iter().any(|b| matches!(b, Block::Table { head, rows }
            if head.len() == 2 && rows[0][1].text == "2")));
    }

    fn drawing(blocks: &[Block]) -> &Drawn {
        blocks.iter().find_map(|b| match b { Block::Drawing { drawn, .. } => Some(drawn), _ => None }).unwrap()
    }

    #[test]
    fn a_drawing_runs_once_when_complete() {
        let half = "Look:\n```genie\nlocal n = 2\nreturn ui.stat { label = 'n', value = n }\n";
        let blocks = parse(half, &[]);
        assert!(matches!(drawing(&blocks), Drawn::Pending));
        let whole = format!("{half}```\n");
        let first = parse(&whole, &blocks);
        let Drawn::Done(node, _) = drawing(&first) else { panic!("{first:?}") };
        let later = parse(&format!("{whole}And more."), &first);
        assert!(matches!(drawing(&later), Drawn::Done(same, _) if Rc::ptr_eq(same, node)));
    }

    #[test]
    fn a_drawing_cannot_do_anything() {
        for (source, why) in [
            ("ui.button { 'x', on_click = function() end }", "cannot use on_click"),
            ("ui.card { ui.list { items = {}, on_select = function() end } }", "cannot use on_click"),
            ("genie.run({ 'ls' }, function() end) return ui.text 'x'", ""),
            ("genie.ask 'x' return ui.text 'x'", ""),
            ("while true do end", "too long"),
            ("ui.text ''", "drew nothing"),
            ("return ui.text 'x', { input = 'bottom' }", "cannot move the text area"),
            ("ui.chart { kind = 'line', labels = { 'a', 'b' }, values = { 1 } }", "2 labels but 1 values"),
            ("ui.chart { kind = 'line', labels = { 'a' }, values = { 0/0 } }", "finite"),
        ] {
            let error = draw(source).expect_err(source);
            assert!(error.contains(why), "{source}: {error}");
        }
        assert!(draw("ui.button { 'Why?', ask = 'Why is it slow?' }").is_ok());
    }
}
