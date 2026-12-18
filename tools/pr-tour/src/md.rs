//! A small markdown renderer for narratives and answers: paragraphs,
//! headings, bullets, `inline code`, **bold**, and fenced code blocks
//! (tree-sitter highlighted when the language is known).

use std::ops::Range;

use gpui::{Div, FontWeight, HighlightStyle, StyledText, div, prelude::*};

use crate::theme::sz;
use crate::{highlight, theme};

/// Strip inline markers and return the plain text plus styled ranges.
pub fn inline(text: &str) -> (String, Vec<(Range<usize>, HighlightStyle)>) {
    let mut out = String::with_capacity(text.len());
    let mut styles = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('`') {
            if let Some(end) = after.find('`') {
                let start = out.len();
                out.push_str(&after[..end]);
                styles.push((
                    start..out.len(),
                    HighlightStyle {
                        color: Some(theme::yellow().into()),
                        background_color: Some(theme::bg_raised().into()),
                        ..Default::default()
                    },
                ));
                rest = &after[end + 1..];
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("**") {
            if let Some(end) = after.find("**") {
                let start = out.len();
                out.push_str(&after[..end]);
                styles.push((
                    start..out.len(),
                    HighlightStyle { font_weight: Some(FontWeight::BOLD), ..Default::default() },
                ));
                rest = &after[end + 2..];
                continue;
            }
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    (out, styles)
}

pub fn text(source: &str) -> StyledText {
    let (plain, styles) = inline(source);
    StyledText::new(plain).with_highlights(styles)
}

pub fn code_block(lang: &str, code: &str) -> Div {
    let spans = highlight::language_for(lang)
        .map(|l| highlight::highlight_text(l, code))
        .unwrap_or_default();
    div()
        .my_1()
        .p_2()
        .rounded_md()
        .bg(theme::bg_dark())
        .border_1()
        .border_color(theme::border())
        .font_family(theme::MONO_FONT)
        .text_size(sz(12.))
        .flex()
        .flex_col()
        .children(code.split('\n').enumerate().map(|(i, line)| {
            let styles = spans.get(i).cloned().unwrap_or_default();
            code_line(line, &styles)
        }))
}

/// One line of code with syntax colours. Tabs are expanded so columns line up.
pub fn code_line(line: &str, spans: &[highlight::Span]) -> StyledText {
    let (text, spans) = expand_tabs(line, spans);
    let styles: Vec<_> = spans
        .into_iter()
        .filter(|(r, _)| r.start < r.end && r.end <= text.len())
        .map(|(r, c)| {
            (r, HighlightStyle { color: Some(gpui::rgb(c).into()), ..Default::default() })
        })
        .collect();
    let text = if text.is_empty() { " ".to_string() } else { text };
    StyledText::new(text).with_highlights(styles)
}

fn expand_tabs(line: &str, spans: &[highlight::Span]) -> (String, Vec<highlight::Span>) {
    if !line.contains('\t') {
        return (line.to_string(), spans.to_vec());
    }
    // map[i] = offset in the expanded string of original byte offset i.
    let mut map = Vec::with_capacity(line.len() + 1);
    let mut out = String::new();
    for ch in line.chars() {
        for _ in 0..ch.len_utf8() {
            map.push(out.len());
        }
        if ch == '\t' {
            out.push_str("    ");
        } else {
            out.push(ch);
        }
    }
    map.push(out.len());
    let spans = spans
        .iter()
        .filter(|(r, _)| r.end < map.len())
        .map(|(r, c)| (map[r.start]..map[r.end], *c))
        .collect();
    (out, spans)
}

pub fn render(source: &str) -> Div {
    let mut root = div().flex().flex_col().gap_2();
    let mut paragraph = String::new();
    let mut lines = source.lines().peekable();

    fn flush(root: Div, paragraph: &mut String) -> Div {
        if paragraph.trim().is_empty() {
            paragraph.clear();
            return root;
        }
        let p = std::mem::take(paragraph);
        root.child(div().child(text(p.trim())))
    }

    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        if let Some(info) = trimmed.strip_prefix("```") {
            root = flush(root, &mut paragraph);
            let mut code = Vec::new();
            for l in lines.by_ref() {
                if l.trim_start().starts_with("```") {
                    break;
                }
                code.push(l);
            }
            root = root.child(code_block(info.trim(), &code.join("\n")));
        } else if trimmed.is_empty() {
            root = flush(root, &mut paragraph);
        } else if let Some(h) = trimmed.strip_prefix('#') {
            root = flush(root, &mut paragraph);
            root = root.child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::fg())
                    .child(text(h.trim_start_matches('#').trim())),
            );
        } else if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            root = flush(root, &mut paragraph);
            // Continuation lines belong to the same bullet.
            let mut item = item.to_string();
            while let Some(next) = lines.peek() {
                let t = next.trim_start();
                if t.is_empty() || t.starts_with("- ") || t.starts_with("* ") || t.starts_with("```") || t.starts_with('#') {
                    break;
                }
                item.push(' ');
                item.push_str(t);
                lines.next();
            }
            root = root.child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_none().text_color(theme::muted()).child("•"))
                    .child(div().flex_1().min_w_0().child(text(&item))),
            );
        } else {
            if !paragraph.is_empty() {
                paragraph.push(' ');
            }
            paragraph.push_str(trimmed);
        }
    }
    flush(root, &mut paragraph)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_strips_markers_and_tracks_ranges() {
        let (plain, styles) = inline("call `foo()` **now** ok");
        assert_eq!(plain, "call foo() now ok");
        assert_eq!(styles.len(), 2);
        assert_eq!(&plain[styles[0].0.clone()], "foo()");
        assert_eq!(&plain[styles[1].0.clone()], "now");
    }

    #[test]
    fn unbalanced_markers_are_literal() {
        let (plain, styles) = inline("a ` b ** c");
        assert_eq!(plain, "a ` b ** c");
        assert!(styles.is_empty());
    }

    #[test]
    fn tabs_expand_and_spans_follow() {
        let (text, spans) = expand_tabs("\tlet x", &[(1..4, 1)]);
        assert_eq!(text, "    let x");
        assert_eq!(&text[spans[0].0.clone()], "let");
    }
}
