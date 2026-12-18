//! Unified-diff parsing. Every hunk gets a short stable id (`H1`, `H2`, …)
//! that the tour refers to, so the model never has to echo diff text back.

use std::fmt::Write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineKind {
    Context,
    Add,
    Del,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Side {
    Old,
    New,
}

impl Side {
    /// The value GitHub's review API expects.
    pub fn github(self) -> &'static str {
        match self {
            Side::Old => "LEFT",
            Side::New => "RIGHT",
        }
    }

    pub fn parse(s: &str) -> Side {
        match s.to_ascii_lowercase().as_str() {
            "old" | "left" | "base" => Side::Old,
            _ => Side::New,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DiffLine {
    pub kind: LineKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

impl DiffLine {
    /// The (side, line number) a review comment on this row attaches to.
    pub fn anchor(&self) -> (Side, u32) {
        match self.kind {
            LineKind::Del => (Side::Old, self.old.unwrap_or(0)),
            _ => (Side::New, self.new.unwrap_or(0)),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Hunk {
    pub id: String,
    pub path: String,
    pub header: String,
    pub lines: Vec<DiffLine>,
}

/// Where a hunk sits in the new file, for showing more of the file around it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edges {
    /// Last line of the new file above the hunk (0 when it starts the file).
    pub above: u32,
    /// First line of the new file below the hunk.
    pub below: u32,
    /// New line number minus old line number, above and below the hunk.
    pub shift_above: i64,
    pub shift_below: i64,
}

impl Hunk {
    pub fn edges(&self) -> Option<Edges> {
        let (old_start, new_start) = parse_hunk_header(&self.header)?;
        let old_len = self.lines.iter().filter(|l| l.old.is_some()).count() as u32;
        let new_len = self.lines.iter().filter(|l| l.new.is_some()).count() as u32;
        // A side with no lines names the line *before* the gap, not the first line.
        let above_new = if new_len == 0 { new_start } else { new_start.saturating_sub(1) };
        let above_old = if old_len == 0 { old_start } else { old_start.saturating_sub(1) };
        Some(Edges {
            above: above_new,
            below: above_new + new_len + 1,
            shift_above: above_new as i64 - above_old as i64,
            shift_below: (above_new + new_len) as i64 - (above_old + old_len) as i64,
        })
    }
}

#[derive(Clone, Debug)]
pub struct FileDiff {
    pub path: String,
    pub old_path: Option<String>,
    pub status: &'static str,
    pub binary: bool,
    pub hunks: Vec<usize>,
}

#[derive(Clone, Debug, Default)]
pub struct Diff {
    pub files: Vec<FileDiff>,
    pub hunks: Vec<Hunk>,
    /// A short hash of the diff text. A PR's diff can change without a push
    /// (its base moves, or it is retargeted), so the head commit alone does
    /// not say whether something built from the diff still fits it.
    pub fingerprint: String,
}

fn strip_prefix_path(p: &str) -> Option<String> {
    let p = p.trim().trim_matches('"');
    if p == "/dev/null" {
        return None;
    }
    Some(
        p.strip_prefix("a/")
            .or_else(|| p.strip_prefix("b/"))
            .unwrap_or(p)
            .to_string(),
    )
}

/// Parse `@@ -a,b +c,d @@ context` into (old_start, new_start, context).
fn parse_hunk_header(line: &str) -> Option<(u32, u32)> {
    let rest = line.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let start = |s: &str| s.split(',').next()?.parse::<u32>().ok();
    Some((start(old)?, start(new)?))
}

pub fn parse(text: &str) -> Diff {
    let mut diff = Diff::default();
    // FNV-1a over the text.
    let hash = text
        .bytes()
        .fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    diff.fingerprint = format!("{hash:016x}");
    let mut old_no = 0u32;
    let mut new_no = 0u32;
    let mut in_hunk = false;

    for raw in text.lines() {
        if let Some(rest) = raw.strip_prefix("diff --git ") {
            // `a/path b/path`; fall back to the b-side for the display path.
            let path = rest
                .rsplit_once(" b/")
                .map(|(_, b)| b.to_string())
                .unwrap_or_else(|| rest.to_string());
            diff.files.push(FileDiff {
                path,
                old_path: None,
                status: "modified",
                binary: false,
                hunks: Vec::new(),
            });
            in_hunk = false;
            continue;
        }
        let Some(file) = diff.files.last_mut() else {
            continue;
        };

        if raw.starts_with("@@ ") {
            if let Some((o, n)) = parse_hunk_header(raw) {
                old_no = o;
                new_no = n;
                in_hunk = true;
                let id = format!("H{}", diff.hunks.len() + 1);
                file.hunks.push(diff.hunks.len());
                diff.hunks.push(Hunk {
                    id,
                    path: file.path.clone(),
                    header: raw.to_string(),
                    lines: Vec::new(),
                });
            }
            continue;
        }

        if !in_hunk {
            if raw.starts_with("new file mode") {
                file.status = "added";
            } else if raw.starts_with("deleted file mode") {
                file.status = "deleted";
            } else if let Some(p) = raw.strip_prefix("rename from ") {
                file.status = "renamed";
                file.old_path = Some(p.to_string());
            } else if let Some(p) = raw.strip_prefix("rename to ") {
                file.path = p.to_string();
            } else if raw.starts_with("Binary files ") || raw.starts_with("GIT binary patch") {
                file.binary = true;
            } else if let Some(p) = raw.strip_prefix("+++ ") {
                if let Some(p) = strip_prefix_path(p) {
                    file.path = p;
                }
            }
            continue;
        }

        let hunk = diff.hunks.last_mut().unwrap();
        let (kind, body) = match raw.as_bytes().first() {
            Some(b'+') => (LineKind::Add, &raw[1..]),
            Some(b'-') => (LineKind::Del, &raw[1..]),
            Some(b' ') => (LineKind::Context, &raw[1..]),
            Some(b'\\') => continue, // "\ No newline at end of file"
            None => (LineKind::Context, ""),
            _ => {
                in_hunk = false;
                continue;
            }
        };
        let (old, new) = match kind {
            LineKind::Add => (None, Some(new_no)),
            LineKind::Del => (Some(old_no), None),
            LineKind::Context => (Some(old_no), Some(new_no)),
        };
        if old.is_some() {
            old_no += 1;
        }
        if new.is_some() {
            new_no += 1;
        }
        hunk.lines.push(DiffLine {
            kind,
            old,
            new,
            text: body.trim_end_matches('\r').to_string(),
        });
    }
    diff
}

impl Diff {
    pub fn hunk(&self, id: &str) -> Option<&Hunk> {
        self.hunks.iter().find(|h| h.id == id)
    }

    pub fn file(&self, path: &str) -> Option<&FileDiff> {
        self.files.iter().find(|f| f.path == path)
    }

    /// The diff as the model sees it: hunk ids plus explicit old/new line
    /// numbers on every row, so suggestions can be anchored exactly.
    /// Hunks past `max_bytes` are listed by header only.
    pub fn annotated(&self, max_bytes: usize) -> String {
        let mut out = String::new();
        let mut truncated = 0;
        for file in &self.files {
            let _ = write!(out, "\n=== FILE {} ({})", file.path, file.status);
            if let Some(old) = &file.old_path {
                let _ = write!(out, " renamed from {old}");
            }
            if file.binary {
                out.push_str(" [binary]");
            }
            out.push_str(" ===\n");
            for &ix in &file.hunks {
                let hunk = &self.hunks[ix];
                let _ = writeln!(out, "--- HUNK {} {}", hunk.id, hunk.header);
                if out.len() > max_bytes {
                    truncated += 1;
                    let _ = writeln!(out, "    [{} lines omitted for size]", hunk.lines.len());
                    continue;
                }
                for l in &hunk.lines {
                    let num = |n: Option<u32>| n.map(|n| n.to_string()).unwrap_or_default();
                    let sign = match l.kind {
                        LineKind::Add => '+',
                        LineKind::Del => '-',
                        LineKind::Context => ' ',
                    };
                    let _ = writeln!(out, "{:>5} {:>5} {}|{}", num(l.old), num(l.new), sign, l.text);
                }
            }
        }
        if truncated > 0 {
            let _ = writeln!(
                out,
                "\n[{truncated} hunks were too large to inline; read them with `gh pr diff` if needed]"
            );
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "diff --git a/src/a.rs b/src/a.rs
index 111..222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -10,4 +10,5 @@ fn main() {
 let a = 1;
-let b = 2;
+let b = 3;
+let c = 4;
 done();
\\ No newline at end of file
@@ -40 +41,2 @@
-old
+new
+newer
diff --git a/old.txt b/new.txt
similarity index 90%
rename from old.txt
rename to new.txt
diff --git a/gone.rs b/gone.rs
deleted file mode 100644
--- a/gone.rs
+++ /dev/null
@@ -1,2 +0,0 @@
-x
-y
";

    #[test]
    fn edges_place_a_hunk_in_the_new_file() {
        let d = parse("diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -10,3 +10,4 @@\n a\n-b\n+c\n+d\n e\n@@ -30,2 +31,0 @@\n-x\n-y\n");
        assert_eq!(d.hunks[0].edges().unwrap(), Edges { above: 9, below: 14, shift_above: 0, shift_below: 1 });
        // A pure deletion names the line before the gap: old 30-31 went after new 31.
        assert_eq!(d.hunks[1].edges().unwrap(), Edges { above: 31, below: 32, shift_above: 2, shift_below: 0 });
    }

    #[test]
    fn parses_files_hunks_and_line_numbers() {
        let d = parse(SAMPLE);
        assert_eq!(d.files.len(), 3);
        assert_eq!(d.hunks.len(), 3);
        assert_eq!(d.files[1].status, "renamed");
        assert_eq!(d.files[1].path, "new.txt");
        assert_eq!(d.files[2].status, "deleted");
        assert_eq!(d.files[2].path, "gone.rs");

        let h = &d.hunks[0];
        assert_eq!(h.id, "H1");
        assert_eq!(h.lines.len(), 5);
        assert_eq!((h.lines[0].old, h.lines[0].new), (Some(10), Some(10)));
        assert_eq!(h.lines[1].anchor(), (Side::Old, 11));
        assert_eq!(h.lines[2].anchor(), (Side::New, 11));
        assert_eq!(h.lines[3].anchor(), (Side::New, 12));
        assert_eq!((h.lines[4].old, h.lines[4].new), (Some(12), Some(13)));

        // Count-omitted header.
        assert_eq!(d.hunks[1].lines[0].old, Some(40));
        assert_eq!(d.hunks[1].lines[2].new, Some(42));
    }

    #[test]
    fn annotated_marks_every_hunk() {
        let d = parse(SAMPLE);
        let a = d.annotated(usize::MAX);
        for h in &d.hunks {
            assert!(a.contains(&format!("--- HUNK {} ", h.id)));
        }
        assert!(a.contains("   11       -|let b = 2;"));
    }
}
