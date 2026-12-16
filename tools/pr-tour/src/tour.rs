//! The tour: what Claude produces, the prompts that ask for it, and the
//! invariants we enforce on the result.

use std::{collections::HashSet, path::PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    diff::Diff,
    github::{Pr, PrRef},
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Tour {
    /// What the change does and why, in a few sentences.
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub context: TourContext,
    /// Requirements from the ticket/docs, checked against the diff.
    #[serde(default)]
    pub requirements: Vec<Requirement>,
    #[serde(default)]
    pub stops: Vec<Stop>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TourContext {
    #[serde(default)]
    pub ticket: Option<Ticket>,
    #[serde(default)]
    pub docs: Vec<Doc>,
    #[serde(default)]
    pub slack: Vec<SlackThread>,
    /// Sources that were looked for and not found / not reachable.
    #[serde(default)]
    pub gaps: Vec<String>,
    /// Screenshots, mockups and recordings found in the ticket and docs.
    #[serde(default)]
    pub media: Vec<MediaRef>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MediaRef {
    /// image | video
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub caption: String,
    /// Ticket key or document title it is attached to.
    #[serde(default)]
    pub source: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Ticket {
    #[serde(default)]
    pub key: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub summary: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Doc {
    /// PRD, Spike, TDD, …
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub key_points: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SlackThread {
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub summary: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Requirement {
    #[serde(default)]
    pub text: String,
    /// Where it comes from: ticket key or doc title.
    #[serde(default)]
    pub source: String,
    /// met | partial | missing | unclear
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub evidence: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Stop {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub narrative: String,
    #[serde(default)]
    pub look_for: Vec<String>,
    /// Hunk ids, in reading order.
    #[serde(default)]
    pub hunks: Vec<String>,
    #[serde(default)]
    pub suggestions: Vec<Suggestion>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Suggestion {
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub line: u32,
    /// "new" (added/context line) or "old" (removed line)
    #[serde(default)]
    pub side: String,
    /// blocking | question | suggestion | nit
    #[serde(default)]
    pub severity: String,
    #[serde(default)]
    pub body: String,
}

pub fn schema() -> Value {
    let s = || json!({ "type": "string" });
    let strings = || json!({ "type": "array", "items": { "type": "string" } });
    json!({
        "type": "object",
        "required": ["summary", "context", "requirements", "stops"],
        "properties": {
            "summary": s(),
            "context": {
                "type": "object",
                "required": ["docs", "slack", "gaps"],
                "properties": {
                    "ticket": {
                        "type": "object",
                        "properties": {
                            "key": s(), "title": s(), "url": s(), "status": s(), "summary": s()
                        }
                    },
                    "docs": { "type": "array", "items": {
                        "type": "object",
                        "required": ["kind", "title", "summary"],
                        "properties": {
                            "kind": s(), "title": s(), "url": s(), "summary": s(),
                            "key_points": strings()
                        }
                    }},
                    "slack": { "type": "array", "items": {
                        "type": "object",
                        "required": ["summary"],
                        "properties": { "channel": s(), "url": s(), "summary": s() }
                    }},
                    "gaps": strings(),
                    "media": { "type": "array", "items": {
                        "type": "object",
                        "required": ["kind", "url"],
                        "properties": {
                            "kind": { "type": "string", "enum": ["image", "video"] },
                            "url": s(), "caption": s(), "source": s()
                        }
                    }}
                }
            },
            "requirements": { "type": "array", "items": {
                "type": "object",
                "required": ["text", "status"],
                "properties": {
                    "text": s(), "source": s(),
                    "status": { "type": "string", "enum": ["met", "partial", "missing", "unclear"] },
                    "evidence": s()
                }
            }},
            "stops": { "type": "array", "items": {
                "type": "object",
                "required": ["title", "narrative", "hunks"],
                "properties": {
                    "title": s(),
                    "narrative": s(),
                    "look_for": strings(),
                    "hunks": strings(),
                    "suggestions": { "type": "array", "items": {
                        "type": "object",
                        "required": ["path", "line", "side", "body"],
                        "properties": {
                            "path": s(),
                            "line": { "type": "integer" },
                            "side": { "type": "string", "enum": ["new", "old"] },
                            "severity": { "type": "string", "enum": ["blocking", "question", "suggestion", "nit"] },
                            "body": s()
                        }
                    }}
                }
            }}
        }
    })
}

pub fn build_prompt(
    pr_ref: &PrRef,
    pr: &Pr,
    diff: &Diff,
    has_checkout: bool,
    stack: Option<&str>,
) -> String {
    let stack = match stack {
        Some(text) => format!("# Stack\n\n{text}\n"),
        None => String::new(),
    };
    let checkout = if has_checkout {
        format!(
            "Your working directory is a local checkout of {slug}. Use Read/Grep/Glob and read-only git \
             (`git show {sha}:<path>`, `git log`, `git grep`) to see how the changed code is used: callers, \
             types, tests, neighbouring modules. The checkout may be on a different commit than the PR head, \
             so prefer `git show {sha}:<path>` when the head commit is available locally.",
            slug = pr_ref.slug(),
            sha = pr.head_ref_oid,
        )
    } else {
        "There is no local checkout. If you need surrounding code, read it with \
         `gh api repos/OWNER/REPO/contents/PATH?ref=SHA` (GET only)."
            .to_string()
    };

    format!(
        r#"You are a docent preparing a guided tour of a pull request for a human reviewer. Your job is to
make the change easy to understand in the right order and to point at what deserves scrutiny. The
reviewer makes the judgement calls; you make sure they are judging with full context.

This session is read-only. Tools that modify anything are blocked; do not attempt them.

# Pull request

{url}
Title: {title}
Author: {author}
Branch: {head} -> {base}   Head commit: {sha}
Size: +{adds} -{dels} across {files} files

Description:
<pr_description>
{body}
</pr_description>

{stack}# Step 1: gather context (use your MCP tools; find them with ToolSearch if they are not loaded)

1. Ticket. Find the ticket this PR implements: look for an issue key or link in the title, branch
   name and description. Read it with whichever tracker MCP is connected (Linear, Jira, Asana, GitHub
   issues, ...), including its comments.
2. Design documents. Find the PRD, spike, or technical design doc (TDD/RFC) behind this work: follow
   links from the ticket and the PR description first, then search the connected document tools
   (Notion, Confluence, Google Drive/Docs, Linear documents, ...) by ticket key and feature name. Read
   the relevant ones.
3. Slack. Search Slack for the PR link, the ticket key and the feature name. Read threads that
   contain decisions, constraints or disagreements that bear on this change.

Budget roughly 20 tool calls for this step. If a source is not connected, needs authentication, or
turns up nothing, say so in `context.gaps` in one plain sentence each and move on. Never invent a
ticket, document, quote or link: every item in `context` must be something you actually read.

If the ticket or a design document has screenshots, mockups or screen recordings attached or
embedded, list them in `context.media` with the exact URL as it appears in the tool output, a short
caption saying what it shows, and where it is from. The reviewer sees them next to the code. Do not
list images from the PR description itself; those are collected separately.

# Step 2: understand the change in the codebase

{checkout}

# Step 3: write the tour

Order the stops the way you would explain the change to a colleague at a whiteboard: the concept or
data model first, then the core logic, then the callers and integration points, then tests, then
config and incidental changes. Group hunks by what they mean, not by file. Aim for 3 to 10 stops.

- `summary`: what this PR does and why, in 2 to 4 sentences, grounded in the ticket/docs when found.
- `requirements`: each acceptance criterion or explicit requirement from the ticket and docs, with
  whether the diff meets it (`met`, `partial`, `missing`, `unclear`) and one line of evidence. Leave
  empty if you found no stated requirements.
- For each stop:
  - `title`: short, names the idea (not the file).
  - `narrative`: markdown, 1 to 3 short paragraphs. What changes here, why, and how it connects to
    the previous stops and to the ticket/design docs. Mention decisions from Slack or docs where they
    explain a choice. Name identifiers in backticks.
  - `look_for`: 1 to 4 specific things the reviewer should verify here.
  - `hunks`: the hunk ids (e.g. "H3") covered by this stop, in reading order. Every hunk id in the
    diff must appear in exactly one stop.
  - `suggestions`: review comments worth posting, only where you have a concrete concern: a bug, a
    missed requirement, a risky edge case, a divergence from the design doc, or a cleaner way to
    write something. No praise, no restating the code, no style nits a linter would catch. Zero
    suggestions is a fine answer for a stop. Each one is written in first person as the reviewer
    would post it, concise, and anchored to a line that appears in this stop's hunks: `path`,
    `line`, and `side` ("new" for added/context lines using the new line number, "old" for removed
    lines using the old line number).

    Commit to a position. Before writing a comment as a question, try to answer it yourself: read
    the callers, the types, the tests, the ticket. Then post what you found, not the question.
    - If the answer shows there is no problem, drop the comment.
    - If it shows there is one, state it as a finding: what is wrong, the evidence (the caller,
      input or requirement that breaks), and the change you would make. Write "This panics when
      `items` is empty, which `sync_all` passes on first run; guard with an early return", not
      "Could this panic when `items` is empty?" and not "Should we handle the empty case?".
    - Do not soften a finding you verified into a question or hedge it with "might", "maybe",
      "I wonder if", "have you considered". Hedge only the specific part you could not verify,
      and say what that part is.
    - When the fix replaces exactly the anchored line (and `side` is "new"), end the body with a
      GitHub suggestion block holding the replacement line, indentation included:
      ```suggestion
      <the replacement line>
      ```

    `severity` says how sure you are and how much it matters:
    - `blocking`: verified, and it must change before merge (a bug, data loss, a missed requirement).
    - `suggestion`: verified, a concrete improvement with the change spelled out. Not a blocker.
    - `nit`: small and certain (naming, a dead branch, a simpler expression, a misleading comment),
      stated as the change to make. Keep these few; only ones you would bother posting yourself.
    - `question`: the last resort, for what only the author can answer: intent, a product decision,
      or behaviour of a system you cannot read. Say what you checked and what the answer would
      change. If reading more code could settle it, it is not a `question`; go and read.
    Most comments on a typical PR should be `suggestion` or `nit`; a stop full of `question`s means
    the checking was skipped.

# The diff

Each hunk is labelled with its id. Rows are `OLD NEW ±|code`: the old line number, the new line
number, then `+` added, `-` removed or blank for context.
{diff}
"#,
        url = pr_ref.url(),
        title = pr.title,
        author = pr.author.login,
        head = pr.head_ref_name,
        base = pr.base_ref_name,
        sha = pr.head_ref_oid,
        adds = pr.additions,
        dels = pr.deletions,
        files = pr.changed_files,
        body = pr.body.trim(),
        checkout = checkout,
        stack = stack,
        diff = diff.annotated(400_000),
    )
}

/// Where the reviewer is when they ask something.
pub struct QuestionContext<'a> {
    pub stop_title: &'a str,
    pub line: Option<(&'a str, u32, &'a str, &'a str)>, // path, line, side, text
}

pub fn question_prompt(ctx: &QuestionContext, question: &str) -> String {
    let location = match ctx.line {
        Some((path, line, side, text)) => format!(
            "They are looking at `{path}` line {line} ({side} side of the diff):\n```\n{text}\n```\n"
        ),
        None => String::new(),
    };
    format!(
        "The reviewer is now walking the tour you built and is at the stop \"{stop}\". {location}\n\
         Their question:\n{question}\n\n\
         Answer it directly, in markdown, in a few short paragraphs at most. Lead with the answer. \
         Ground it in the diff, the codebase and the ticket/docs/Slack context you already gathered; \
         read more code or context if you need to verify something rather than guessing, and say so \
         plainly when you cannot verify. If the honest answer is that this is a problem or a \
         worthwhile improvement, end with a line starting `Suggested comment:` followed by the \
         comment as the reviewer would post it: a statement of what is wrong and the change to \
         make, not a question to the author, unless only the author can know the answer. \
         Do not output JSON.",
        stop = ctx.stop_title,
    )
}

impl Tour {
    /// A plain file-order tour, shown while the real one is being built and
    /// kept if Claude is unavailable.
    pub fn fallback(diff: &Diff) -> Tour {
        let stops = diff
            .files
            .iter()
            .filter(|f| !f.hunks.is_empty())
            .map(|f| Stop {
                title: f.path.clone(),
                narrative: String::new(),
                hunks: f.hunks.iter().map(|&i| diff.hunks[i].id.clone()).collect(),
                ..Default::default()
            })
            .collect();
        Tour { stops, ..Default::default() }
    }

    /// Enforce the invariants the UI relies on: hunk ids exist, each hunk is
    /// shown exactly once, and nothing in the diff is left out of the tour.
    pub fn reconcile(mut self, diff: &Diff) -> Tour {
        let mut seen = HashSet::new();
        for stop in &mut self.stops {
            stop.hunks
                .retain(|id| diff.hunk(id).is_some() && seen.insert(id.clone()));
        }
        self.stops
            .retain(|s| !s.hunks.is_empty() || !s.narrative.trim().is_empty());
        let missed: Vec<String> = diff
            .hunks
            .iter()
            .filter(|h| !seen.contains(&h.id))
            .map(|h| h.id.clone())
            .collect();
        if !missed.is_empty() {
            self.stops.push(Stop {
                title: "Remaining changes".into(),
                narrative: "Changes the tour did not place in an earlier stop.".into(),
                hunks: missed,
                ..Default::default()
            });
        }
        self
    }
}

#[derive(Serialize, Deserialize)]
pub struct Cached {
    pub tour: Tour,
    pub session_id: String,
    /// The directory the session was created in. Claude Code keys sessions
    /// by working directory, so questions must run from the same place.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// Whether Claude was told about the PR's stack when it built this.
    #[serde(default)]
    pub stack_aware: bool,
    /// `Diff::fingerprint` of the diff the tour was built from. Absent in
    /// tours cached before this was recorded.
    #[serde(default)]
    pub diff: Option<String>,
}

impl Cached {
    /// Whether this tour was built from `diff`. The head commit is not
    /// enough: when the PR's base moves (a lower PR in the stack merges, the
    /// PR is retargeted) the diff changes under the same commit, and the
    /// tour's stops would point at hunks that are no longer there.
    pub fn fits(&self, diff: &Diff) -> bool {
        match &self.diff {
            Some(fingerprint) => *fingerprint == diff.fingerprint,
            // Older cache entry: at least every hunk it shows must exist.
            None => self
                .tour
                .stops
                .iter()
                .flat_map(|s| &s.hunks)
                .all(|id| diff.hunk(id).is_some()),
        }
    }
}

pub fn cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("pr-tour")
}

fn cache_path(pr: &PrRef, head: &str) -> PathBuf {
    let sha = &head[..head.len().min(12)];
    cache_dir().join(format!("{}-{}-{}-{sha}.json", pr.owner, pr.repo, pr.number))
}

pub fn has_cached(pr: &PrRef, head: &str) -> bool {
    cache_path(pr, head).exists()
}

/// Tours are cached per head commit: a new push builds a new tour.
pub fn load_cached(pr: &PrRef, head: &str, diff: &Diff) -> Option<Cached> {
    let raw = std::fs::read_to_string(cache_path(pr, head)).ok()?;
    serde_json::from_str::<Cached>(&raw).ok().filter(|c| c.fits(diff))
}

pub fn save_cached(pr: &PrRef, head: &str, cached: &Cached) {
    let path = cache_path(pr, head);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(raw) = serde_json::to_string_pretty(cached) {
        let _ = std::fs::write(path, raw);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diff() -> Diff {
        crate::diff::parse(
            "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-a\n+b\n@@ -9 +9 @@\n-c\n+d\n\
             diff --git a/b.rs b/b.rs\n--- a/b.rs\n+++ b/b.rs\n@@ -1 +1 @@\n-e\n+f\n",
        )
    }

    #[test]
    fn a_cached_tour_only_fits_the_diff_it_was_built_from() {
        let d = diff();
        let cached = |tour: Tour, fingerprint: Option<&str>| Cached {
            tour,
            session_id: String::new(),
            cwd: None,
            stack_aware: false,
            diff: fingerprint.map(str::to_string),
        };
        assert!(cached(Tour::fallback(&d), Some(&d.fingerprint)).fits(&d));
        // Same commit, but the base moved and the diff is different now.
        assert!(!cached(Tour::fallback(&d), Some("0000")).fits(&d));

        // Entries from before fingerprints: kept unless they show hunks the
        // diff does not have.
        assert!(cached(Tour::fallback(&d), None).fits(&d));
        let mut stale = Tour::fallback(&d);
        stale.stops[0].hunks.push("H100".into());
        assert!(!cached(stale, None).fits(&d));
    }

    #[test]
    fn reconcile_never_loses_or_repeats_a_hunk() {
        let d = diff();
        let tour: Tour = serde_json::from_value(json!({
            "summary": "s",
            "stops": [
                { "title": "one", "narrative": "n", "hunks": ["H2", "H9", "H2"] },
                { "title": "dup", "narrative": "", "hunks": ["H2"] },
            ]
        }))
        .unwrap();
        let tour = tour.reconcile(&d);
        let all: Vec<&String> = tour.stops.iter().flat_map(|s| &s.hunks).collect();
        assert_eq!(all.len(), 3);
        assert_eq!(all.iter().collect::<HashSet<_>>().len(), 3);
        assert_eq!(tour.stops.len(), 2, "empty duplicate stop dropped, remainder stop added");
        assert_eq!(tour.stops[0].hunks, vec!["H2"]);
        assert_eq!(tour.stops[1].title, "Remaining changes");
        assert_eq!(tour.stops[1].hunks, vec!["H1", "H3"]);
    }

    #[test]
    fn fallback_covers_every_hunk() {
        let d = diff();
        let tour = Tour::fallback(&d).reconcile(&d);
        assert_eq!(tour.stops.len(), 2);
        assert_eq!(tour.stops.iter().map(|s| s.hunks.len()).sum::<usize>(), 3);
    }

    #[test]
    fn schema_matches_the_model() {
        // A document shaped like the schema's required fields must deserialize.
        let v = json!({
            "summary": "x",
            "context": { "docs": [{ "kind": "PRD", "title": "t", "summary": "s" }], "slack": [], "gaps": ["none"] },
            "requirements": [{ "text": "r", "status": "met" }],
            "stops": [{ "title": "t", "narrative": "n", "hunks": ["H1"],
                        "suggestions": [{ "path": "a.rs", "line": 1, "side": "new", "body": "b" }] }]
        });
        let tour: Tour = serde_json::from_value(v).unwrap();
        assert_eq!(tour.context.docs[0].kind, "PRD");
        assert_eq!(tour.stops[0].suggestions[0].line, 1);
        assert!(schema()["properties"]["stops"].is_object());
    }
}
