//! Tree-sitter syntax highlighting for diff hunks and fenced code blocks.

use std::{
    collections::HashMap,
    ops::Range,
    sync::{Arc, Mutex, OnceLock},
};

use tree_sitter_highlight::{HighlightConfiguration, HighlightEvent, Highlighter};

use crate::{
    diff::{Hunk, LineKind},
    theme::CAPTURES,
};

/// Byte range within one line, and its colour as 0xRRGGBB.
pub type Span = (Range<usize>, u32);

fn build(lang: &str) -> Option<HighlightConfiguration> {
    use tree_sitter_javascript as js;
    use tree_sitter_typescript as ts;

    let ts_query = || format!("{}\n{}", js::HIGHLIGHT_QUERY, ts::HIGHLIGHTS_QUERY);
    let (language, highlights, injections, locals): (tree_sitter::Language, String, &str, &str) =
        match lang {
            "rust" => (
                tree_sitter_rust::LANGUAGE.into(),
                tree_sitter_rust::HIGHLIGHTS_QUERY.into(),
                "",
                "",
            ),
            "typescript" => (ts::LANGUAGE_TYPESCRIPT.into(), ts_query(), "", ts::LOCALS_QUERY),
            "tsx" => (
                ts::LANGUAGE_TSX.into(),
                format!("{}\n{}", ts_query(), js::JSX_HIGHLIGHT_QUERY),
                "",
                ts::LOCALS_QUERY,
            ),
            "javascript" => (
                js::LANGUAGE.into(),
                format!("{}\n{}", js::HIGHLIGHT_QUERY, js::JSX_HIGHLIGHT_QUERY),
                "",
                js::LOCALS_QUERY,
            ),
            "python" => (
                tree_sitter_python::LANGUAGE.into(),
                tree_sitter_python::HIGHLIGHTS_QUERY.into(),
                "",
                "",
            ),
            "go" => (
                tree_sitter_go::LANGUAGE.into(),
                tree_sitter_go::HIGHLIGHTS_QUERY.into(),
                "",
                "",
            ),
            "json" => (
                tree_sitter_json::LANGUAGE.into(),
                tree_sitter_json::HIGHLIGHTS_QUERY.into(),
                "",
                "",
            ),
            "ruby" => (
                tree_sitter_ruby::LANGUAGE.into(),
                tree_sitter_ruby::HIGHLIGHTS_QUERY.into(),
                "",
                tree_sitter_ruby::LOCALS_QUERY,
            ),
            "bash" => (
                tree_sitter_bash::LANGUAGE.into(),
                tree_sitter_bash::HIGHLIGHT_QUERY.into(),
                "",
                "",
            ),
            "lua" => (
                tree_sitter_lua::LANGUAGE.into(),
                tree_sitter_lua::HIGHLIGHTS_QUERY.into(),
                "",
                tree_sitter_lua::LOCALS_QUERY,
            ),
            "css" => (
                tree_sitter_css::LANGUAGE.into(),
                tree_sitter_css::HIGHLIGHTS_QUERY.into(),
                "",
                "",
            ),
            "html" => (
                tree_sitter_html::LANGUAGE.into(),
                tree_sitter_html::HIGHLIGHTS_QUERY.into(),
                "",
                "",
            ),
            "yaml" => (
                tree_sitter_yaml::LANGUAGE.into(),
                tree_sitter_yaml::HIGHLIGHTS_QUERY.into(),
                "",
                "",
            ),
            "toml" => (
                tree_sitter_toml_ng::LANGUAGE.into(),
                tree_sitter_toml_ng::HIGHLIGHTS_QUERY.into(),
                "",
                "",
            ),
            "java" => (
                tree_sitter_java::LANGUAGE.into(),
                tree_sitter_java::HIGHLIGHTS_QUERY.into(),
                "",
                "",
            ),
            "c" => (
                tree_sitter_c::LANGUAGE.into(),
                tree_sitter_c::HIGHLIGHT_QUERY.into(),
                "",
                "",
            ),
            "elixir" => (
                tree_sitter_elixir::LANGUAGE.into(),
                tree_sitter_elixir::HIGHLIGHTS_QUERY.into(),
                "",
                "",
            ),
            _ => return None,
        };
    let mut config =
        HighlightConfiguration::new(language, lang, &highlights, injections, locals).ok()?;
    let names: Vec<&str> = CAPTURES.iter().map(|(n, _)| *n).collect();
    config.configure(&names);
    Some(config)
}

fn config(lang: &str) -> Option<Arc<HighlightConfiguration>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<HighlightConfiguration>>>>> =
        OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    cache
        .entry(lang.to_string())
        .or_insert_with(|| build(lang).map(Arc::new))
        .clone()
}

/// Map a file path or a fenced-code info string to a grammar name.
pub fn language_for(name: &str) -> Option<&'static str> {
    let lower = name.to_ascii_lowercase();
    let base = lower.rsplit('/').next().unwrap_or(&lower);
    let ext = base.rsplit('.').next().unwrap_or(base);
    Some(match ext {
        "rs" | "rust" => "rust",
        "ts" | "mts" | "cts" | "typescript" => "typescript",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" | "jsx" | "javascript" => "javascript",
        "py" | "pyi" | "python" => "python",
        "go" => "go",
        "json" | "jsonc" => "json",
        "rb" | "rake" | "gemspec" | "ruby" | "gemfile" | "rakefile" => "ruby",
        "sh" | "bash" | "zsh" | "shell" => "bash",
        "lua" => "lua",
        "css" | "scss" => "css",
        "html" | "htm" => "html",
        "yml" | "yaml" => "yaml",
        "toml" => "toml",
        "java" => "java",
        "c" | "h" => "c",
        "ex" | "exs" | "elixir" => "elixir",
        _ => return None,
    })
}

/// Highlight `source` and return colour spans per line (split on `\n`).
pub fn highlight_text(lang: &str, source: &str) -> Vec<Vec<Span>> {
    let line_count = source.split('\n').count();
    let mut out: Vec<Vec<Span>> = vec![Vec::new(); line_count];
    let Some(config) = config(lang) else {
        return out;
    };

    // Byte offset at which each line starts.
    let mut starts = Vec::with_capacity(line_count);
    let mut offset = 0;
    for line in source.split('\n') {
        starts.push(offset);
        offset += line.len() + 1;
    }

    let mut highlighter = Highlighter::new();
    let Ok(events) = highlighter.highlight(&config, source.as_bytes(), None, None, |_| None) else {
        return out;
    };
    let mut stack: Vec<u32> = Vec::new();
    for event in events {
        match event {
            Ok(HighlightEvent::HighlightStart(h)) => stack.push(CAPTURES[h.0].1),
            Ok(HighlightEvent::HighlightEnd) => {
                stack.pop();
            }
            Ok(HighlightEvent::Source { start, end }) => {
                let Some(&color) = stack.last() else { continue };
                // A span may cross lines (block comments, strings): split it.
                let mut line = starts.partition_point(|&s| s <= start).saturating_sub(1);
                let mut pos = start;
                while pos < end && line < line_count {
                    let line_start = starts[line];
                    let line_end = starts.get(line + 1).map(|s| s - 1).unwrap_or(source.len());
                    let seg_end = end.min(line_end);
                    if seg_end > pos {
                        out[line].push((pos - line_start..seg_end - line_start, color));
                    }
                    pos = line_end + 1;
                    line += 1;
                }
            }
            Err(_) => break,
        }
    }
    out
}

/// Spans for every row of a hunk. Each side is highlighted as its own
/// contiguous text (old = context + deletions, new = context + additions) so
/// removed and added code both parse in a coherent syntactic context.
pub fn highlight_hunk(hunk: &Hunk) -> Vec<Vec<Span>> {
    let Some(lang) = language_for(&hunk.path) else {
        return vec![Vec::new(); hunk.lines.len()];
    };
    let side = |skip: LineKind| -> (Vec<usize>, String) {
        let rows: Vec<usize> = (0..hunk.lines.len())
            .filter(|&i| hunk.lines[i].kind != skip)
            .collect();
        let text = rows
            .iter()
            .map(|&i| hunk.lines[i].text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        (rows, text)
    };
    let (new_rows, new_text) = side(LineKind::Del);
    let (old_rows, old_text) = side(LineKind::Add);
    let new_spans = highlight_text(lang, &new_text);
    let has_dels = hunk.lines.iter().any(|l| l.kind == LineKind::Del);
    let old_spans = if has_dels {
        highlight_text(lang, &old_text)
    } else {
        Vec::new()
    };

    let mut out = vec![Vec::new(); hunk.lines.len()];
    for (i, &row) in new_rows.iter().enumerate() {
        out[row] = new_spans.get(i).cloned().unwrap_or_default();
    }
    for (i, &row) in old_rows.iter().enumerate() {
        if hunk.lines[row].kind == LineKind::Del {
            out[row] = old_spans.get(i).cloned().unwrap_or_default();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_grammar_loads() {
        for lang in [
            "rust", "typescript", "tsx", "javascript", "python", "go", "json", "ruby", "bash",
            "lua", "css", "html", "yaml", "toml", "java", "c", "elixir",
        ] {
            assert!(build(lang).is_some(), "{lang} failed to build");
        }
    }

    #[test]
    fn highlights_per_line_within_bounds() {
        let src = "fn main() {\n    /* multi\n       line */\n    let x = \"hi\";\n}";
        let spans = highlight_text("rust", src);
        assert_eq!(spans.len(), 5);
        assert!(!spans[0].is_empty(), "keyword/function on line 0");
        assert!(!spans[2].is_empty(), "block comment continues onto line 2");
        for (line, spans) in src.split('\n').zip(&spans) {
            for (range, _) in spans {
                assert!(range.end <= line.len());
                assert!(line.is_char_boundary(range.start) && line.is_char_boundary(range.end));
            }
        }
    }

    #[test]
    fn hunk_rows_get_spans_from_their_own_side() {
        let d = crate::diff::parse(
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,2 +1,2 @@\n fn a() {}\n-let s = \"old\";\n+let n = 42;\n",
        );
        let spans = highlight_hunk(&d.hunks[0]);
        assert_eq!(spans.len(), 3);
        assert!(spans.iter().all(|s| !s.is_empty()));
    }
}
