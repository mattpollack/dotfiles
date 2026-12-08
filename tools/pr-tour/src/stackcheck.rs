//! Requirements checked across a whole stack.
//!
//! A single PR's tour can only say whether *that diff* meets a requirement.
//! In a stack that is the wrong question: the endpoint lands in one PR, its
//! tests in the next, the migration in a third. This runs one Claude session
//! over every PR in the stack (including ones not assigned to me) and reports
//! each requirement once, with the PRs that deliver it.
//!
//! Reports are shared between the board and every tour in the stack, so they
//! live in a gpui global rather than in any one view.

use std::{collections::HashMap, path::PathBuf};

use gpui::{App, BorrowAppContext, Global, Task};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use smol::channel;

use crate::{
    app,
    claude::{self, Event, Request, Session},
    diff, github,
    stack::Stack,
    tour,
};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// How complete the stack is against what was asked for, in a sentence or two.
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub requirements: Vec<Requirement>,
    /// Sources looked for and not found.
    #[serde(default)]
    pub gaps: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Requirement {
    #[serde(default)]
    pub text: String,
    /// Ticket key or document title it comes from.
    #[serde(default)]
    pub source: String,
    /// met | partial | missing | unclear, judged over the whole stack.
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub evidence: String,
    /// Numbers of the PRs in the stack that deliver (part of) it.
    #[serde(default)]
    pub prs: Vec<u64>,
}

impl Report {
    /// (met, partial, missing, unclear)
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let count = |status: &str| self.requirements.iter().filter(|r| r.status == status).count();
        let (met, partial, missing) = (count("met"), count("partial"), count("missing"));
        (met, partial, missing, self.requirements.len() - met - partial - missing)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Running(String),
    Ready(Report),
    Failed(String),
}

#[derive(Default)]
pub struct Checks {
    /// Model for new runs (the app's `--model`).
    pub model: Option<String>,
    states: HashMap<String, Option<State>>,
    tasks: HashMap<String, Task<()>>,
}

impl Global for Checks {}

/// Identifies a stack *at its current commits*. A push to any PR in the
/// stack changes it, so an older report is not shown as current.
pub fn signature(stack: &Stack) -> String {
    let parts: Vec<String> = stack
        .members
        .iter()
        .map(|m| format!("{}@{}", m.pr.number, m.head))
        .collect();
    let slug = stack.members.first().map(|m| m.pr.slug()).unwrap_or_default();
    format!("{slug}:{}", parts.join(","))
}

fn cache_path(stack: &Stack) -> PathBuf {
    // FNV-1a: a short, stable name for the signature.
    let hash = signature(stack)
        .bytes()
        .fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    let bottom = stack.members.first();
    tour::cache_dir().join(format!(
        "stack-{}-{}-{}-{hash:016x}.json",
        bottom.map(|m| m.pr.owner.as_str()).unwrap_or(""),
        bottom.map(|m| m.pr.repo.as_str()).unwrap_or(""),
        bottom.map(|m| m.pr.number).unwrap_or(0),
    ))
}

pub fn load_cached(stack: &Stack) -> Option<Report> {
    serde_json::from_str(&std::fs::read_to_string(cache_path(stack)).ok()?).ok()
}

fn save_cached(stack: &Stack, report: &Report) {
    let path = cache_path(stack);
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(raw) = serde_json::to_string_pretty(report) {
        let _ = std::fs::write(path, raw);
    }
}

pub fn schema() -> Value {
    let s = || json!({ "type": "string" });
    json!({
        "type": "object",
        "required": ["summary", "requirements", "gaps"],
        "properties": {
            "summary": s(),
            "requirements": { "type": "array", "items": {
                "type": "object",
                "required": ["text", "status", "prs"],
                "properties": {
                    "text": s(),
                    "source": s(),
                    "status": { "type": "string", "enum": ["met", "partial", "missing", "unclear"] },
                    "evidence": s(),
                    "prs": { "type": "array", "items": { "type": "integer" } }
                }
            }},
            "gaps": { "type": "array", "items": { "type": "string" } }
        }
    })
}

/// Total diff text inlined in the prompt; beyond it, PRs are listed without
/// their diff and Claude reads them with `gh pr diff`.
const DIFF_BUDGET: usize = 320_000;

/// The prompt, given each member's description and diff (`None` where the
/// fetch failed).
pub fn prompt(stack: &Stack, bodies: &[Option<(String, String)>], has_checkout: bool) -> String {
    let slug = stack.members.first().map(|m| m.pr.slug()).unwrap_or_default();
    let total = stack.len();
    let mut listing = String::new();
    let mut sections = String::new();
    let mut used = 0;
    for (i, member) in stack.members.iter().enumerate() {
        listing.push_str(&format!(
            "{}/{total}  #{}  {}  [{}]\n",
            i + 1,
            member.pr.number,
            member.title,
            member.status()
        ));
        sections.push_str(&format!("\n\n## PR {}/{total}: #{} {}\n", i + 1, member.pr.number, member.title));
        match bodies.get(i).and_then(Option::as_ref) {
            Some((body, diff)) if used + diff.len() <= DIFF_BUDGET => {
                used += diff.len();
                sections.push_str(&format!(
                    "\n<pr_description>\n{}\n</pr_description>\n{diff}",
                    body.trim()
                ));
            }
            _ => sections.push_str(&format!(
                "\n[diff not inlined; read it with `gh pr diff {} -R {slug}`]\n",
                member.pr.number
            )),
        }
    }
    let checkout = if has_checkout {
        format!(
            "Your working directory is a checkout of {slug}; read surrounding code where you need it to \
             judge whether something is really wired up (`git show <sha>:<path>`, Read, Grep)."
        )
    } else {
        "There is no local checkout; work from the diffs.".to_string()
    };

    format!(
        r#"You are checking a stack of dependent pull requests against what was asked for. A reviewer
is working through the stack one PR at a time and needs the view no single PR gives: is the work,
taken as a whole, complete?

This session is read-only. Tools that modify anything are blocked; do not attempt them.

# The stack ({slug}, bottom first; each PR is based on the one before it)

{listing}
The reviewer is assigned to some of these, not necessarily all. Every PR counts towards what the
stack delivers.

# Step 1: find what was asked for

Find the ticket or tickets these PRs implement (keys and links in titles, branch names and
descriptions) and read them with your MCP tools, including comments. Follow links to the PRD, spike
or technical design doc and read the relevant parts. Search Slack for the ticket key if decisions
seem to be missing. Use ToolSearch to find the tools if they are not loaded. Budget about 15 tool
calls. Anything you could not find or reach goes in `gaps`, one plain sentence each. Never invent a
requirement: every one must come from a ticket or document you read, or be stated explicitly in a PR
description (say which).

# Step 2: check each requirement against the whole stack

{checkout}

For each acceptance criterion or explicit requirement, decide across all the PRs together:
- `met`: the stack delivers it. List the PRs that do in `prs`.
- `partial`: part of it is there. Say what is and is not, and list the PRs that carry the part.
- `missing`: no PR in the stack does it. `prs` is empty.
- `unclear`: you cannot tell from the diffs and code; say what you would need to see.

`evidence` is one or two sentences naming files or functions. Where a requirement is split across
PRs, say which PR does which part. A requirement is not met merely because a PR description claims
it: look at the diff. `summary` is one or two sentences on how complete the stack is and what, if
anything, is still outstanding.

# The pull requests

Rows in each diff are `OLD NEW ±|code`.{sections}
"#
    )
}

/// Gather the stack's descriptions and diffs and build the Claude request.
/// Blocking (runs `gh`); call off the main thread.
pub fn request(stack: &Stack, model: Option<String>) -> Request {
    let bottom = stack.members[0].pr.clone();
    let (cwd, has_checkout) = app::working_dir(&bottom, None);
    let bodies: Vec<Option<(String, String)>> = stack
        .members
        .iter()
        .map(|member| {
            if has_checkout {
                github::fetch_head(&cwd, &member.pr);
            }
            let (pr, text) = github::fetch_pr(&member.pr).ok()?;
            Some((pr.body, diff::parse(&text).annotated(120_000)))
        })
        .collect();
    Request {
        prompt: prompt(stack, &bodies, has_checkout),
        cwd,
        model,
        session: Session::New,
        schema: Some(schema()),
    }
}

/// Turn Claude's answer into a report and cache it for this stack state.
pub fn finish(stack: &Stack, structured: Option<Value>, text: &str) -> anyhow::Result<Report> {
    let mut report: Report = match structured {
        Some(value) => serde_json::from_value(value)?,
        None => serde_json::from_str(text)?,
    };
    // Only PRs that are actually in the stack can be credited.
    for requirement in &mut report.requirements {
        requirement
            .prs
            .retain(|n| stack.members.iter().any(|m| m.pr.number == *n));
    }
    save_cached(stack, &report);
    Ok(report)
}

/// The report for this stack at its current commits, if one exists or is
/// being produced.
pub fn state(stack: &Stack, cx: &mut App) -> Option<State> {
    let key = signature(stack);
    // Read-only on the common path: this is called while rendering, and
    // touching the global mutably would notify its observers and redraw
    // forever.
    if let Some(known) = cx.try_global::<Checks>().and_then(|c| c.states.get(&key)) {
        return known.clone();
    }
    // First time this stack state is asked about: look on disk once and
    // remember the answer, including "none".
    let loaded = load_cached(stack).map(State::Ready);
    cx.default_global::<Checks>().states.insert(key, loaded.clone());
    loaded
}

fn set(key: &str, state: State, cx: &mut App) {
    cx.default_global::<Checks>();
    cx.update_global::<Checks, _>(|checks, _| {
        checks.states.insert(key.to_string(), Some(state));
    });
}

#[cfg(test)]
pub fn set_for_test(stack: &Stack, state: State, cx: &mut App) {
    set(&signature(stack), state, cx);
}

/// Start (or restart) the check for this stack in the background.
pub fn run(stack: &Stack, cx: &mut App) {
    let key = signature(stack);
    if matches!(state(stack, cx), Some(State::Running(_))) {
        return;
    }
    set(&key, State::Running("Reading every PR in the stack".into()), cx);
    let model = cx.try_global::<Checks>().and_then(|c| c.model.clone());
    let stack = stack.clone();
    let task = cx.spawn({
        let key = key.clone();
        async move |cx| {
            let background = cx.background_executor().clone();
            let request = background
                .spawn({
                    let stack = stack.clone();
                    async move { request(&stack, model) }
                })
                .await;
            let (tx, rx) = channel::unbounded();
            let _run = background.spawn(claude::run(request, tx));
            while let Ok(event) = rx.recv().await {
                let next = match event {
                    Event::Activity(note) => State::Running(note),
                    Event::Done { text, structured, .. } => match finish(&stack, structured, &text) {
                        Ok(report) => State::Ready(report),
                        Err(err) => State::Failed(format!("Claude's report was not valid: {err}")),
                    },
                    Event::Failed(err) => State::Failed(err),
                    _ => continue,
                };
                if cx.update(|cx| set(&key, next, cx)).is_err() {
                    break;
                }
            }
        }
    });
    cx.default_global::<Checks>().tasks.insert(key, task);
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::stack::{build, tests::member};

    pub fn stack() -> Stack {
        let mut members = vec![
            member(6, "part-1", "main"),
            member(7, "part-2", "part-1"),
            member(8, "part-3", "part-2"),
        ];
        members[0].requested = true;
        members[1].requested = true;
        build(members, "main").remove(0)
    }

    pub fn report() -> Report {
        serde_json::from_value(json!({
            "summary": "Two of three requirements land; the export is not in the stack.",
            "requirements": [
                { "text": "Rows render flat", "source": "ENG-1", "status": "met", "evidence": "`Rows` in rows.tsx", "prs": [6] },
                { "text": "Nested audiences render as cards", "source": "ENG-1", "status": "partial",
                  "evidence": "Cards in #7; the empty state is in #8", "prs": [7, 8] },
                { "text": "CSV export", "source": "PRD", "status": "missing", "evidence": "No PR adds it", "prs": [] }
            ],
            "gaps": ["No Slack discussion found."]
        }))
        .unwrap()
    }

    #[test]
    fn the_prompt_covers_every_pr_including_unassigned_ones() {
        let stack = stack();
        let bodies = vec![
            Some(("First body".to_string(), "=== FILE a.rs ===\n+one".to_string())),
            None,
            Some(("Third body".to_string(), "=== FILE c.rs ===\n+three".to_string())),
        ];
        let text = prompt(&stack, &bodies, false);
        assert!(text.contains("1/3  #6  PR 6  [your review requested]"));
        assert!(text.contains("3/3  #8  PR 8  [not assigned to you]"));
        assert!(text.contains("## PR 1/3: #6 PR 6") && text.contains("First body") && text.contains("+one"));
        assert!(text.contains("read it with `gh pr diff 7 -R acme/api`"), "a PR whose diff failed is still listed");
        assert!(text.contains("+three"));
        assert!(text.contains("There is no local checkout"));
    }

    #[test]
    fn oversized_stacks_fall_back_to_reading_diffs_on_demand() {
        let stack = stack();
        let big = "x".repeat(DIFF_BUDGET - 10);
        let bodies = vec![Some((String::new(), big)), Some((String::new(), "+small-but-over".repeat(4))), None];
        let text = prompt(&stack, &bodies, true);
        assert!(text.contains("`gh pr diff 7 -R acme/api`"));
        assert!(!text.contains("small-but-over"));
    }

    #[test]
    fn reports_are_tied_to_the_stacks_commits() {
        let stack = stack();
        let mut pushed = stack.clone();
        pushed.members[2].head = "new".into();
        assert_ne!(signature(&stack), signature(&pushed), "a push anywhere in the stack makes the report stale");
        assert_ne!(cache_path(&stack), cache_path(&pushed));
        assert_eq!(cache_path(&stack), cache_path(&stack.clone()));
    }

    #[test]
    fn finish_parses_counts_and_drops_prs_outside_the_stack() {
        unsafe { std::env::set_var("XDG_CACHE_HOME", std::env::temp_dir().join("pr-tour-stackcheck-test")) };
        let stack = stack();
        let mut value = serde_json::to_value(report()).unwrap();
        value["requirements"][0]["prs"] = json!([6, 999]);
        let report = finish(&stack, Some(value), "").unwrap();
        assert_eq!(report.requirements[0].prs, vec![6]);
        assert_eq!(report.counts(), (1, 1, 1, 0));
        assert_eq!(load_cached(&stack).unwrap(), report, "cached for this stack state");
        assert!(finish(&stack, None, "not json").is_err());
    }
}
