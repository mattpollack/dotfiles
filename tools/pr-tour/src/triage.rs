//! The review queue: which PRs are waiting on me, which column each belongs
//! in, and when a PR should move on its own.
//!
//! A PR's column is *derived* from GitHub state plus a little local state
//! (did I open its tour?). That is what makes moves automatic: when the author
//! pushes, or I submit a review, the derived column changes on the next
//! refresh. A manual move is an override that holds only until the PR's
//! state changes again, at which point automation takes back over.

use std::{
    collections::HashMap,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::github::{self, PrRef};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Column {
    /// Open but not ready for review yet.
    Draft,
    Inbox,
    InReview,
    Waiting,
    ReReview,
    Done,
}

impl Column {
    pub const ALL: [Column; 6] = [
        Column::Draft,
        Column::Inbox,
        Column::InReview,
        Column::Waiting,
        Column::ReReview,
        Column::Done,
    ];

    pub fn index(self) -> usize {
        Column::ALL.iter().position(|c| *c == self).unwrap()
    }

    pub fn title(self) -> &'static str {
        match self {
            Column::Draft => "Drafts",
            Column::Inbox => "Inbox",
            Column::InReview => "In review",
            Column::Waiting => "Waiting on author",
            Column::ReReview => "Re-review",
            Column::Done => "Done",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            Column::Draft => "Not ready for review yet",
            Column::Inbox => "Review requested, not started",
            Column::InReview => "Tour opened or review in progress",
            Column::Waiting => "You reviewed; the author owes a response",
            Column::ReReview => "Changed or re-requested since your review",
            Column::Done => "Approved, merged or closed",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MyReview {
    /// APPROVED | CHANGES_REQUESTED | COMMENTED | DISMISSED
    pub state: String,
    pub at: i64,
    pub commit: String,
}

#[derive(Clone, Debug)]
pub struct Card {
    pub pr: PrRef,
    pub title: String,
    pub url: String,
    pub author: String,
    /// I wrote it: it is here for self-review, not because anyone asked.
    pub mine: bool,
    pub draft: bool,
    /// OPEN | MERGED | CLOSED
    pub state: String,
    pub additions: u64,
    pub deletions: u64,
    pub files: u64,
    pub created: i64,
    pub updated: i64,
    pub head: String,
    /// SUCCESS | FAILURE | ERROR | PENDING | EXPECTED
    pub ci: Option<String>,
    /// My review is currently requested (directly or through a team).
    pub requested: bool,
    pub review: Option<MyReview>,
    /// I have an unsubmitted review sitting on GitHub.
    pub pending_review: bool,
    /// Review threads nobody has resolved yet.
    pub open_threads: usize,
}

impl Card {
    pub fn key(&self) -> String {
        format!("{}#{}", self.pr.slug(), self.pr.number)
    }

    /// Everything automation looks at. When this changes, the PR has moved
    /// on and any manual placement or snooze is stale.
    pub fn signature(&self) -> String {
        format!(
            "{}|{}|{}|{}|{}{}",
            self.head,
            self.review.as_ref().map(|r| r.state.as_str()).unwrap_or("-"),
            self.requested,
            self.state,
            self.pending_review,
            // Marking a PR ready (or back to draft) is the PR moving on too.
            if self.draft { "|draft" } else { "" },
        )
    }

    pub fn ci_failed(&self) -> bool {
        matches!(self.ci.as_deref(), Some("FAILURE" | "ERROR"))
    }
}

// ── Local state ─────────────────────────────────────────────────────────────

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Started {
    pub sha: String,
    pub at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Pinned {
    pub column: Column,
    pub signature: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Snooze {
    pub until: i64,
    pub signature: String,
}

/// A note left on a card when automation moved it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Notice {
    pub text: String,
    /// Moved backwards in the process (needs my attention again).
    pub back: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Entry {
    /// Set when the tour is opened.
    #[serde(default)]
    pub started: Option<Started>,
    /// Manual placement.
    #[serde(default)]
    pub manual: Option<Pinned>,
    #[serde(default)]
    pub snooze: Option<Snooze>,
    /// Where the card was last shown, to detect automatic moves.
    #[serde(default)]
    pub last_column: Option<Column>,
    #[serde(default)]
    pub notice: Option<Notice>,
    /// The head commit a tour was last built for. When the PR's head moves
    /// past it, the tour is rebuilt for the new code.
    #[serde(default)]
    pub toured_sha: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Store {
    #[serde(default)]
    pub entries: HashMap<String, Entry>,
}

pub fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/state")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("pr-tour")
}

fn store_path() -> PathBuf {
    state_dir().join("board.json")
}

impl Store {
    pub fn load() -> Store {
        std::fs::read_to_string(store_path())
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let path = store_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(raw) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, raw);
        }
    }

    pub fn entry(&mut self, key: &str) -> &mut Entry {
        self.entries.entry(key.to_string()).or_default()
    }
}

// ── Placement ───────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    pub column: Column,
    /// Why the card is here, in plain words.
    pub reason: String,
    pub manual: bool,
    pub snoozed: bool,
}

/// The column GitHub state alone puts this PR in.
pub fn auto_place(card: &Card, entry: &Entry) -> (Column, String) {
    if card.state == "MERGED" {
        return (Column::Done, "Merged".into());
    }
    if card.state == "CLOSED" {
        return (Column::Done, "Closed without merging".into());
    }
    if card.pending_review {
        return (Column::InReview, "You have an unsubmitted review on GitHub".into());
    }
    // A draft is not asking for a review yet, whatever came before.
    if card.draft {
        let why = match &card.review {
            _ if card.mine => "Your draft",
            Some(_) => "Back in draft since your review",
            None => "Draft; the author has not marked it ready",
        };
        return (Column::Draft, why.into());
    }
    let Some(review) = &card.review else {
        return match &entry.started {
            Some(_) => (Column::InReview, "You opened the tour; no review submitted yet".into()),
            None if card.mine => (Column::Inbox, "Your PR; not self-reviewed yet".into()),
            None => (Column::Inbox, "Review requested".into()),
        };
    };

    let changed = review.commit != card.head;
    let stale = match review.state.as_str() {
        "DISMISSED" => Some("Your review was dismissed"),
        // An approval stands through later pushes unless I am asked again.
        "APPROVED" if card.requested => Some("Review re-requested after your approval"),
        "APPROVED" => None,
        _ if card.requested => Some("The author re-requested your review"),
        _ if changed => Some("New commits since your review"),
        _ => None,
    };
    if let Some(why) = stale {
        // Opening the tour on the current commit means I have picked it back up.
        let resumed = entry
            .started
            .as_ref()
            .is_some_and(|s| s.sha == card.head && s.at > review.at);
        return if resumed {
            (Column::InReview, format!("{why}; you have started re-reviewing"))
        } else {
            (Column::ReReview, why.into())
        };
    }
    match review.state.as_str() {
        "APPROVED" if changed => (Column::Done, "You approved (commits were pushed since)".into()),
        "APPROVED" => (Column::Done, "You approved; waiting to merge".into()),
        "CHANGES_REQUESTED" => (Column::Waiting, "You requested changes".into()),
        _ => (Column::Waiting, "You left comments".into()),
    }
}

pub fn place(card: &Card, entry: &Entry, now: i64) -> Placement {
    let signature = card.signature();
    let snoozed = entry
        .snooze
        .as_ref()
        .is_some_and(|s| s.until > now && s.signature == signature);
    if let Some(pin) = entry.manual.as_ref().filter(|p| p.signature == signature) {
        return Placement {
            column: pin.column,
            reason: "You moved it here; it will move again when the PR changes".into(),
            manual: true,
            snoozed,
        };
    }
    let (column, reason) = auto_place(card, entry);
    Placement { column, reason, manual: false, snoozed }
}

/// True when going from `from` to `to` puts work back on my plate.
fn is_back(from: Column, to: Column) -> bool {
    match to {
        Column::ReReview => matches!(from, Column::Waiting | Column::Done | Column::InReview),
        _ => to.index() < from.index(),
    }
}

/// Place every card, drop overrides the PR has outgrown, and leave a notice
/// on cards that moved by themselves since they were last shown.
pub fn reconcile(store: &mut Store, cards: &[Card], now: i64) -> HashMap<String, Placement> {
    let mut placements = HashMap::new();
    for card in cards {
        let key = card.key();
        let entry = store.entry(&key);
        let signature = card.signature();
        if entry.manual.as_ref().is_some_and(|p| p.signature != signature) {
            entry.manual = None;
        }
        if entry
            .snooze
            .as_ref()
            .is_some_and(|s| s.until <= now || s.signature != signature)
        {
            entry.snooze = None;
        }
        let placement = place(card, entry, now);
        if let Some(previous) = entry.last_column.filter(|p| *p != placement.column) {
            if !placement.manual {
                let back = is_back(previous, placement.column);
                entry.notice = Some(Notice {
                    text: format!(
                        "{} from {}: {}",
                        if back { "Moved back" } else { "Moved on" },
                        previous.title(),
                        placement.reason
                    ),
                    back,
                });
            }
        }
        entry.last_column = Some(placement.column);
        placements.insert(key, placement);
    }
    // Forget PRs that have left the queue entirely.
    store.entries.retain(|key, _| placements.contains_key(key));
    placements
}

/// Card order within a column: what to pick up first is at the top.
pub fn sort_key(card: &Card, placement: &Placement) -> (bool, bool, bool, bool, i64) {
    match placement.column {
        // Oldest request first; drafts and red builds can wait.
        Column::Inbox | Column::ReReview => {
            // Other people's requests come before my own self-reviews.
            (placement.snoozed, card.draft, card.ci_failed(), card.mine, card.created)
        }
        // Still-open approvals above merged history, then most recent.
        Column::Done => (placement.snoozed, false, false, card.state != "OPEN", -card.updated),
        _ => (placement.snoozed, false, false, false, -card.updated),
    }
}

// ── Fetching ────────────────────────────────────────────────────────────────

const QUERY: &str = r#"
query($requested: String!, $reviewed: String!, $finished: String!, $authored: String!) {
  viewer { login }
  requested: search(query: $requested, type: ISSUE, first: 50) { nodes { ... on PullRequest { ...pr } } }
  reviewed: search(query: $reviewed, type: ISSUE, first: 50) { nodes { ... on PullRequest { ...pr } } }
  finished: search(query: $finished, type: ISSUE, first: 30) { nodes { ... on PullRequest { ...pr } } }
  authored: search(query: $authored, type: ISSUE, first: 50) { nodes { ... on PullRequest { ...pr } } }
}
fragment pr on PullRequest {
  number title url isDraft state additions deletions changedFiles createdAt updatedAt headRefOid
  repository { nameWithOwner }
  author { login }
  commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
  latestReviews(first: 40) { nodes { author { login } state submittedAt commit { oid } } }
  pending: reviews(states: PENDING, first: 1) { totalCount }
  reviewThreads(first: 50) { nodes { isResolved } }
}"#;

/// How long merged and closed PRs stay in Done.
const DONE_DAYS: i64 = 7;

pub fn fetch() -> Result<(String, Vec<Card>)> {
    let since = iso_date(now() - DONE_DAYS * 86_400);
    let raw = github::gh(
        &[
            "api", "graphql",
            "-f", &format!("query={QUERY}"),
            "-f", "requested=is:pr is:open review-requested:@me archived:false",
            "-f", "reviewed=is:pr is:open reviewed-by:@me -author:@me archived:false",
            "-f", &format!("finished=is:pr is:closed reviewed-by:@me -author:@me archived:false closed:>={since}"),
            "-f", "authored=is:pr is:open author:@me archived:false",
        ],
        None,
    )?;
    let json: Value = serde_json::from_str(&raw).context("unexpected GitHub response")?;
    parse_response(&json).context("unexpected GitHub response shape")
}

pub fn parse_response(json: &Value) -> Option<(String, Vec<Card>)> {
    let data = &json["data"];
    let login = data["viewer"]["login"].as_str()?.to_string();
    let mut cards: Vec<Card> = Vec::new();
    for (set, requested) in [("requested", true), ("reviewed", false), ("finished", false), ("authored", false)] {
        for node in data[set]["nodes"].as_array().into_iter().flatten() {
            let Some(card) = parse_card(node, &login, requested) else { continue };
            // A re-requested PR appears in both sets; the first (requested) wins.
            if !cards.iter().any(|c| c.pr == card.pr) {
                cards.push(card);
            }
        }
    }
    Some((login, cards))
}

fn parse_card(node: &Value, login: &str, requested: bool) -> Option<Card> {
    let slug = node["repository"]["nameWithOwner"].as_str()?;
    let (owner, repo) = slug.split_once('/')?;
    let text = |key: &str| node[key].as_str().unwrap_or("").to_string();
    let review = node["latestReviews"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["author"]["login"].as_str() == Some(login) && r["state"] != "PENDING")
        .max_by_key(|r| parse_iso(r["submittedAt"].as_str().unwrap_or("")))
        .map(|r| MyReview {
            state: r["state"].as_str().unwrap_or("COMMENTED").to_string(),
            at: parse_iso(r["submittedAt"].as_str().unwrap_or("")),
            commit: r["commit"]["oid"].as_str().unwrap_or("").to_string(),
        });
    Some(Card {
        pr: PrRef { owner: owner.into(), repo: repo.into(), number: node["number"].as_u64()? },
        title: text("title"),
        url: text("url"),
        author: node["author"]["login"].as_str().unwrap_or("ghost").to_string(),
        mine: node["author"]["login"].as_str() == Some(login),
        draft: node["isDraft"].as_bool().unwrap_or(false),
        state: text("state"),
        additions: node["additions"].as_u64().unwrap_or(0),
        deletions: node["deletions"].as_u64().unwrap_or(0),
        files: node["changedFiles"].as_u64().unwrap_or(0),
        created: parse_iso(&text("createdAt")),
        updated: parse_iso(&text("updatedAt")),
        head: text("headRefOid"),
        ci: node["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"]
            .as_str()
            .map(str::to_string),
        requested,
        review,
        pending_review: node["pending"]["totalCount"].as_u64().unwrap_or(0) > 0,
        open_threads: node["reviewThreads"]["nodes"]
            .as_array()
            .map(|threads| threads.iter().filter(|t| t["isResolved"] == false).count())
            .unwrap_or(0),
    })
}

// ── Time (no chrono: three small functions) ─────────────────────────────────

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// `2026-12-03T20:43:11Z` to Unix seconds; 0 if unparseable.
pub fn parse_iso(s: &str) -> i64 {
    let num = |range: std::ops::Range<usize>| s.get(range).and_then(|v| v.parse::<i64>().ok());
    let (Some(y), Some(m), Some(d), Some(h), Some(mi), Some(sec)) =
        (num(0..4), num(5..7), num(8..10), num(11..13), num(14..16), num(17..19))
    else {
        return 0;
    };
    // Days from civil date (Howard Hinnant's algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    (era * 146_097 + doe - 719_468) * 86_400 + h * 3600 + mi * 60 + sec
}

/// Unix seconds to `YYYY-MM-DD` (UTC).
pub fn iso_date(t: i64) -> String {
    let z = t.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn age(now: i64, then: i64) -> String {
    let secs = (now - then).max(0);
    match secs {
        s if s < 3600 => format!("{}m", (s / 60).max(1)),
        s if s < 86_400 => format!("{}h", s / 3600),
        s if s < 86_400 * 60 => format!("{}d", s / 86_400),
        s => format!("{}mo", s / (86_400 * 30)),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::json;

    pub fn card(number: u64) -> Card {
        Card {
            pr: PrRef { owner: "acme".into(), repo: "api".into(), number },
            title: format!("PR {number}"),
            url: format!("https://github.com/acme/api/pull/{number}"),
            author: "octo".into(),
            mine: false,
            draft: false,
            state: "OPEN".into(),
            additions: 10,
            deletions: 2,
            files: 1,
            created: 1_000,
            updated: 2_000,
            head: "aaa".into(),
            ci: Some("SUCCESS".into()),
            requested: true,
            review: None,
            pending_review: false,
            open_threads: 0,
        }
    }

    pub fn reviewed(number: u64, state: &str, commit: &str) -> Card {
        Card {
            requested: false,
            review: Some(MyReview { state: state.into(), at: 5_000, commit: commit.into() }),
            ..card(number)
        }
    }

    fn column(card: &Card, entry: &Entry) -> Column {
        auto_place(card, entry).0
    }

    #[test]
    fn derives_the_column_from_github_state() {
        let none = Entry::default();
        let started = Entry { started: Some(Started { sha: "aaa".into(), at: 100 }), ..Default::default() };

        assert_eq!(column(&card(1), &none), Column::Inbox);
        assert_eq!(column(&card(1), &started), Column::InReview);
        assert_eq!(column(&Card { pending_review: true, ..card(1) }, &none), Column::InReview);

        assert_eq!(column(&reviewed(1, "COMMENTED", "aaa"), &none), Column::Waiting);
        assert_eq!(column(&reviewed(1, "CHANGES_REQUESTED", "aaa"), &none), Column::Waiting);
        assert_eq!(column(&reviewed(1, "APPROVED", "aaa"), &none), Column::Done);

        assert_eq!(column(&Card { state: "MERGED".into(), ..card(1) }, &none), Column::Done);
        assert_eq!(column(&Card { state: "CLOSED".into(), ..reviewed(1, "COMMENTED", "aaa") }, &none), Column::Done);
    }

    #[test]
    fn moves_back_when_the_author_responds() {
        let none = Entry::default();
        // New commits after my comments / change request.
        assert_eq!(column(&reviewed(1, "CHANGES_REQUESTED", "old"), &none), Column::ReReview);
        assert_eq!(column(&reviewed(1, "COMMENTED", "old"), &none), Column::ReReview);
        // Re-requested without a push.
        assert_eq!(column(&Card { requested: true, ..reviewed(1, "COMMENTED", "aaa") }, &none), Column::ReReview);
        assert_eq!(column(&reviewed(1, "DISMISSED", "aaa"), &none), Column::ReReview);
        // An approval survives later pushes unless I am asked again.
        assert_eq!(column(&reviewed(1, "APPROVED", "old"), &none), Column::Done);
        assert_eq!(column(&Card { requested: true, ..reviewed(1, "APPROVED", "old") }, &none), Column::ReReview);
    }

    #[test]
    fn opening_the_tour_on_the_new_commit_picks_a_re_review_back_up() {
        let pr = reviewed(1, "CHANGES_REQUESTED", "old");
        let before = Entry { started: Some(Started { sha: "old".into(), at: 100 }), ..Default::default() };
        let stale_sha = Entry { started: Some(Started { sha: "old".into(), at: 9_000 }), ..Default::default() };
        let resumed = Entry { started: Some(Started { sha: "aaa".into(), at: 9_000 }), ..Default::default() };
        assert_eq!(column(&pr, &before), Column::ReReview, "the first tour does not count");
        assert_eq!(column(&pr, &stale_sha), Column::ReReview);
        assert_eq!(column(&pr, &resumed), Column::InReview);
    }

    #[test]
    fn reconcile_notes_automatic_moves_in_both_directions() {
        let mut store = Store::default();
        let waiting = reviewed(1, "CHANGES_REQUESTED", "aaa");
        let p = reconcile(&mut store, &[waiting.clone()], 0);
        assert_eq!(p[&waiting.key()].column, Column::Waiting);
        assert!(store.entries[&waiting.key()].notice.is_none(), "first sighting is not a move");

        // The author pushes: back to Re-review, flagged as a backward move.
        let pushed = Card { head: "bbb".into(), ..waiting.clone() };
        let p = reconcile(&mut store, &[pushed.clone()], 0);
        assert_eq!(p[&pushed.key()].column, Column::ReReview);
        let notice = store.entries[&pushed.key()].notice.clone().unwrap();
        assert!(notice.back);
        assert_eq!(notice.text, "Moved back from Waiting on author: New commits since your review");

        // I approve: forward to Done.
        let approved = Card { review: Some(MyReview { state: "APPROVED".into(), at: 9_000, commit: "bbb".into() }), ..pushed };
        let p = reconcile(&mut store, &[approved.clone()], 0);
        assert_eq!(p[&approved.key()].column, Column::Done);
        let notice = store.entries[&approved.key()].notice.clone().unwrap();
        assert!(!notice.back);
        assert!(notice.text.starts_with("Moved on from Re-review"));

        // PRs that leave the queue are forgotten.
        reconcile(&mut store, &[], 0);
        assert!(store.entries.is_empty());
    }

    #[test]
    fn a_manual_move_holds_until_the_pr_changes() {
        let mut store = Store::default();
        let pr = card(1);
        reconcile(&mut store, &[pr.clone()], 0);
        store.entry(&pr.key()).manual = Some(Pinned { column: Column::Waiting, signature: pr.signature() });

        let p = reconcile(&mut store, &[pr.clone()], 0);
        assert_eq!(p[&pr.key()].column, Column::Waiting);
        assert!(p[&pr.key()].manual);
        assert!(store.entries[&pr.key()].notice.is_none(), "my own move is not announced");

        // A push changes the signature: automation takes over again.
        let pushed = Card { head: "bbb".into(), ..pr };
        let p = reconcile(&mut store, &[pushed.clone()], 0);
        assert_eq!(p[&pushed.key()].column, Column::Inbox);
        assert!(!p[&pushed.key()].manual);
        assert!(store.entries[&pushed.key()].manual.is_none());
        assert!(store.entries[&pushed.key()].notice.as_ref().unwrap().back);
    }

    #[test]
    fn snooze_expires_by_time_or_by_change() {
        let mut store = Store::default();
        let pr = card(1);
        store.entry(&pr.key()).snooze = Some(Snooze { until: 100, signature: pr.signature() });
        assert!(reconcile(&mut store, &[pr.clone()], 50)[&pr.key()].snoozed);
        assert!(!reconcile(&mut store, &[pr.clone()], 150)[&pr.key()].snoozed);

        store.entry(&pr.key()).snooze = Some(Snooze { until: 100, signature: pr.signature() });
        let pushed = Card { head: "bbb".into(), ..pr };
        assert!(!reconcile(&mut store, &[pushed.clone()], 50)[&pushed.key()].snoozed);
    }

    #[test]
    fn inbox_puts_the_oldest_ready_pr_first() {
        let p = Placement { column: Column::Inbox, reason: String::new(), manual: false, snoozed: false };
        let mut cards = vec![
            Card { created: 300, ..card(1) },
            Card { created: 100, draft: true, ..card(2) },
            Card { created: 200, ci: Some("FAILURE".into()), ..card(3) },
            Card { created: 250, ..card(4) },
        ];
        cards.sort_by_key(|c| sort_key(c, &p));
        let order: Vec<u64> = cards.iter().map(|c| c.pr.number).collect();
        assert_eq!(order, vec![4, 1, 3, 2]);
    }

    #[test]
    fn drafts_wait_in_their_own_column_until_marked_ready() {
        let none = Entry::default();
        let started = Entry { started: Some(Started { sha: "aaa".into(), at: 5 }), ..Default::default() };
        let draft = Card { draft: true, ..card(1) };
        assert_eq!(column(&draft, &none), Column::Draft);
        assert_eq!(column(&draft, &started), Column::Draft, "peeking at a draft does not start a review");
        assert_eq!(column(&Card { draft: true, ..reviewed(1, "COMMENTED", "old") }, &none), Column::Draft);
        // Work of mine that is in flight, and finished PRs, are not hidden.
        assert_eq!(column(&Card { pending_review: true, ..draft.clone() }, &none), Column::InReview);
        assert_eq!(column(&Card { state: "MERGED".into(), ..draft.clone() }, &none), Column::Done);

        // Marking it ready moves it on by itself, past a manual placement.
        let mut store = Store::default();
        reconcile(&mut store, &[draft.clone()], 0);
        store.entry(&draft.key()).manual = Some(Pinned { column: Column::Waiting, signature: draft.signature() });
        let ready = card(1);
        let p = reconcile(&mut store, &[ready.clone()], 0);
        assert_eq!(p[&ready.key()].column, Column::Inbox);
        let notice = store.entry(&ready.key()).notice.clone().unwrap();
        assert!(!notice.back && notice.text.starts_with("Moved on from Drafts"), "{}", notice.text);
    }

    #[test]
    fn my_own_prs_flow_through_the_same_columns() {
        let none = Entry::default();
        let started = Entry { started: Some(Started { sha: "aaa".into(), at: 5 }), ..Default::default() };
        let mine = Card { mine: true, requested: false, ..card(1) };
        // They move through the same columns as everyone else's.
        assert_eq!(auto_place(&mine, &none), (Column::Inbox, "Your PR; not self-reviewed yet".into()));
        assert_eq!(column(&mine, &started), Column::InReview);
        assert_eq!(auto_place(&Card { draft: true, ..mine.clone() }, &none), (Column::Draft, "Your draft".into()));
        assert_eq!(column(&Card { mine: true, ..reviewed(1, "COMMENTED", "aaa") }, &none), Column::Waiting);
        assert_eq!(column(&Card { mine: true, ..reviewed(1, "COMMENTED", "old") }, &none), Column::ReReview);
        // Someone else's request sorts above my own self-review.
        let p = Placement { column: Column::Inbox, reason: String::new(), manual: false, snoozed: false };
        assert!(sort_key(&Card { created: 900, ..card(2) }, &p) < sort_key(&Card { created: 100, ..mine.clone() }, &p));
    }

    #[test]
    fn parses_the_search_response() {
        let pr = |n: u64, reviews: Value| {
            json!({
                "number": n, "title": "T", "url": "u", "isDraft": false, "state": "OPEN",
                "additions": 5, "deletions": 1, "changedFiles": 2,
                "createdAt": "2026-12-01T00:00:00Z", "updatedAt": "2026-12-02T00:00:00Z",
                "headRefOid": "head", "repository": { "nameWithOwner": "acme/api" },
                "author": { "login": "octo" },
                "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "state": "FAILURE" } } }] },
                "latestReviews": { "nodes": reviews }, "pending": { "totalCount": 0 }
            })
        };
        let mine = json!([
            { "author": { "login": "someone" }, "state": "APPROVED", "submittedAt": "2026-12-02T00:00:00Z", "commit": { "oid": "head" } },
            { "author": { "login": "me" }, "state": "CHANGES_REQUESTED", "submittedAt": "2026-12-01T12:00:00Z", "commit": { "oid": "old" } }
        ]);
        let response = json!({ "data": {
            "viewer": { "login": "me" },
            "requested": { "nodes": [pr(1, json!([])), pr(2, mine.clone())] },
            "reviewed": { "nodes": [pr(2, mine), {}] },
            "finished": { "nodes": [] }
        }});
        let (login, cards) = parse_response(&response).unwrap();
        assert_eq!(login, "me");
        assert_eq!(cards.len(), 2, "duplicates collapse; empty nodes are skipped");
        assert!(cards[0].review.is_none());
        assert!(cards[0].ci_failed());
        let review = cards[1].review.as_ref().unwrap();
        assert_eq!(review.state, "CHANGES_REQUESTED", "only my review counts");
        assert!(cards[1].requested, "the requested copy wins");
        assert_eq!(auto_place(&cards[1], &Entry::default()).0, Column::ReReview);
    }

    #[test]
    fn time_helpers_round_trip() {
        assert_eq!(parse_iso("1970-01-01T00:00:00Z"), 0);
        assert_eq!(parse_iso("2026-12-03T20:43:11Z"), 1_796_330_591);
        assert_eq!(iso_date(1_796_330_591), "2026-12-03");
        assert_eq!(iso_date(parse_iso("2024-02-29T23:59:59Z")), "2024-02-29");
        assert_eq!(parse_iso("garbage"), 0);
        assert_eq!(age(7200, 0), "2h");
        assert_eq!(age(86_400 * 3, 0), "3d");
    }
}
