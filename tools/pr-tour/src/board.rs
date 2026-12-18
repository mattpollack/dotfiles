//! The review board: every PR waiting on me, in the column its state puts
//! it in. Cards move by themselves as GitHub changes; I can also drag them
//! or move them with the keyboard.

use std::{collections::HashMap, time::Duration};

use gpui::{
    App, Context, Div, EventEmitter, FocusHandle, Focusable, FontWeight, KeyDownEvent, Rgba,
    SharedString, Stateful, Task, Window, div, prelude::*,
};

use crate::theme::sz;
use crate::{
    app::{button, pill},
    github::PrRef,
    media::{self, Kind},
    notify::{self, Notification},
    stack::{self, Member, Stack},
    stackcheck,
    theme, tour,
    triage::{self, Card, Column, Pinned, Placement, Snooze, Started, Store},
};

/// How often the queue is re-read from GitHub.
const POLL: Duration = Duration::from_secs(120);
/// `s` hides a card's urgency for this long (or until the PR changes).
const SNOOZE_SECS: i64 = 20 * 3600;

enum Status {
    Loading,
    Ready,
    Failed(String),
}

/// What is carried while dragging a card.
#[derive(Clone)]
struct DragCard {
    key: String,
    title: SharedString,
}

impl Render for DragCard {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .w(sz(240.))
            .p_2()
            .rounded_md()
            .bg(theme::bg_hover())
            .border_1()
            .border_color(theme::accent())
            .text_color(theme::fg())
            .text_size(sz(12.))
            .opacity(0.9)
            .child(self.title.clone())
    }
}


/// A change to a PR in my queue that is worth telling me about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Requested,
    Ready,
    Again,
    DraftOpened,
    BackToDraft,
    Merged,
    Closed,
}

impl Change {
    fn needs_me(self) -> bool {
        matches!(self, Change::Requested | Change::Ready | Change::Again)
    }

    fn title(self) -> &'static str {
        match self {
            Change::Requested => "Review requested",
            Change::Ready => "Ready for review",
            Change::Again => "Back for re-review",
            Change::DraftOpened => "Draft opened",
            Change::BackToDraft => "Moved back to draft",
            Change::Merged => "Merged",
            Change::Closed => "Closed without merging",
        }
    }

    /// Subtitle when every change in a burst is of this kind.
    fn plural(self) -> &'static str {
        match self {
            Change::Requested => "New review requests",
            Change::Ready => "Marked ready for review",
            Change::Again => "Back for re-review",
            Change::DraftOpened => "New drafts",
            Change::BackToDraft => "Moved back to draft",
            Change::Merged => "Merged",
            Change::Closed => "Closed without merging",
        }
    }

    /// After a count, in a mixed burst: "2 new, 1 merged".
    fn short(self) -> &'static str {
        match self {
            Change::Requested => "new",
            Change::Ready => "ready for review",
            Change::Again => "back for re-review",
            Change::DraftOpened => "in draft",
            Change::BackToDraft => "back to draft",
            Change::Merged => "merged",
            Change::Closed => "closed",
        }
    }
}

/// The board asks the shell to show a PR's tour.
pub enum BoardEvent {
    Open { pr: PrRef, head: String },
    /// Build this PR's tour in the background, staying on the board.
    Prepare { pr: PrRef, head: String },
    /// The author pushed: `head` is the PR's new head commit.
    Pushed { pr: PrRef, head: String },
}

/// Where a card's background tour build stands.
#[derive(Clone, Debug, PartialEq)]
pub enum Prep {
    Queued,
    Building(String),
    Ready,
    Failed,
}

impl EventEmitter<BoardEvent> for Board {}

pub struct Board {
    prepare_on_load: bool,
    login: String,
    cards: Vec<Card>,
    store: Store,
    placements: HashMap<String, Placement>,
    /// Card indices per column, in display order.
    columns: [Vec<usize>; Column::ALL.len()],
    /// Stacks that any of my cards belong to, including members that are
    /// not assigned to me.
    stacks: Vec<Stack>,
    /// Card key to (stack index, position in the stack).
    stack_of: HashMap<String, (usize, usize)>,
    /// PRs with a tour already built for their current commit.
    toured: HashMap<String, bool>,
    /// Background tour builds, by card key.
    prep: HashMap<String, Prep>,
    /// Screenshots and videos already downloaded per card: (images, videos).
    media_counts: HashMap<String, (usize, usize)>,
    /// `key@head` of PRs whose media has been fetched (or is being fetched).
    media_fetched: std::collections::HashSet<String>,
    /// Off in tests, which must not reach GitHub.
    prefetch_media: bool,
    /// What the last refresh would notify about (sent only when enabled).
    announced: Vec<Notification>,
    /// `key@head` of tours already regenerated automatically, so a build
    /// that fails is not retried on every poll.
    regenerated: std::collections::HashSet<String>,
    selected: Option<String>,
    status: Status,
    refreshing: bool,
    refreshed_at: i64,
    focus: FocusHandle,
    _poll: Option<Task<()>>,
}

impl Board {
    /// `prepare_on_load` queues a tour for everything waiting on me as soon
    /// as the queue first loads (`pr-tour --prepare`).
    pub fn new(prepare_on_load: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus);
        // Stack-wide reports are shared state; redraw when one changes.
        cx.default_global::<stackcheck::Checks>();
        cx.observe_global::<stackcheck::Checks>(|_, cx| cx.notify()).detach();
        Board {
            prepare_on_load,
            login: String::new(),
            cards: Vec::new(),
            store: Store::load(),
            placements: HashMap::new(),
            columns: Default::default(),
            stacks: Vec::new(),
            stack_of: HashMap::new(),
            toured: HashMap::new(),
            prep: HashMap::new(),
            regenerated: Default::default(),
            announced: Vec::new(),
            media_counts: HashMap::new(),
            media_fetched: Default::default(),
            prefetch_media: !cfg!(test),
            selected: None,
            status: Status::Loading,
            refreshing: false,
            refreshed_at: 0,
            focus,
            _poll: None,
        }
    }

    /// Load the queue now and keep it fresh.
    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.refresh(cx);
        self._poll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                    break;
                }
            }
        }));
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refreshing {
            return;
        }
        self.refreshing = true;
        cx.notify();
        let fetch = cx.background_executor().spawn(async {
            let queue = triage::fetch();
            // Stacks are context: if this query fails the board still loads.
            let stacks = queue.as_ref().ok().map(|(_, cards)| {
                let mut repos: Vec<(String, String)> = cards
                    .iter()
                    .filter(|c| c.state == "OPEN")
                    .map(|c| (c.pr.owner.clone(), c.pr.repo.clone()))
                    .collect();
                repos.sort();
                repos.dedup();
                stack::fetch(&repos).unwrap_or_default()
            });
            (queue, stacks)
        });
        cx.spawn(async move |this, cx| {
            let (result, stacks) = fetch.await;
            this.update(cx, |this, cx| {
                if let Some(stacks) = stacks {
                    this.stacks = stacks;
                }
                this.on_fetched(result, cx)
            })
            .ok();
        })
        .detach();
    }

    fn on_fetched(&mut self, result: anyhow::Result<(String, Vec<Card>)>, cx: &mut Context<Self>) {
        self.refreshing = false;
        match result {
            Ok((login, cards)) => {
                // Heads as of the previous refresh, to spot pushes.
                let before: HashMap<String, String> =
                    self.cards.iter().map(|c| (c.key(), c.head.clone())).collect();
                let states: HashMap<String, String> =
                    self.cards.iter().map(|c| (c.key(), c.state.clone())).collect();
                // What I already knew about, to tell new requests from old.
                let known: HashMap<String, Option<Column>> = self
                    .store
                    .entries
                    .iter()
                    .map(|(key, entry)| (key.clone(), entry.last_column))
                    .collect();
                self.login = login;
                self.cards = cards;
                self.status = Status::Ready;
                self.refreshed_at = triage::now();
                for card in &self.cards {
                    let key = card.key();
                    if before.get(&key).is_some_and(|old| *old != card.head) {
                        // Build status was for the old commit.
                        self.prep.remove(&key);
                        cx.emit(BoardEvent::Pushed { pr: card.pr.clone(), head: card.head.clone() });
                    }
                }
                self.rebuild();
                self.announced = self.changes(&known, &states);
                if notify::enabled() {
                    self.announced.iter().for_each(notify::send);
                }
                self.regenerate_outdated(cx);
                self.fetch_media(cx);
                if std::mem::take(&mut self.prepare_on_load) {
                    self.prepare_all(cx);
                }
            }
            // Keep showing the last good board if a refresh fails.
            Err(err) => self.status = Status::Failed(format!("{err:#}")),
        }
        cx.notify();
    }

    /// Recompute every placement from the cards and local state.
    fn rebuild(&mut self) {
        self.placements = triage::reconcile(&mut self.store, &self.cards, triage::now());
        self.store.save();

        self.columns = Default::default();
        for (ix, card) in self.cards.iter().enumerate() {
            let column = self.placements[&card.key()].column;
            self.columns[column.index()].push(ix);
        }
        // Only stacks I have a card in are interesting here.
        self.stacks.retain(|s| s.members.iter().any(|m| self.placements.contains_key(&m.key())));
        self.stack_of = self
            .stacks
            .iter()
            .enumerate()
            .flat_map(|(si, s)| s.members.iter().enumerate().map(move |(pos, m)| (m.key(), (si, pos))))
            .collect();

        for column in &mut self.columns {
            column.sort_by_key(|&ix| {
                let card = &self.cards[ix];
                triage::sort_key(card, &self.placements[&card.key()])
            });
            // Keep a stack's cards together, bottom of the stack first (the
            // order to review them in), where its most urgent card would sit.
            let mut first_rank: HashMap<usize, usize> = HashMap::new();
            let ranked: Vec<(usize, Option<(usize, usize)>)> = column
                .iter()
                .enumerate()
                .map(|(rank, &ix)| {
                    let stacked = self.stack_of.get(&self.cards[ix].key()).copied();
                    if let Some((si, _)) = stacked {
                        first_rank.entry(si).or_insert(rank);
                    }
                    (rank, stacked)
                })
                .collect();
            let mut order: Vec<(usize, usize, usize)> = ranked
                .iter()
                .zip(column.iter())
                .map(|(&(rank, stacked), &ix)| match stacked {
                    Some((si, pos)) => (first_rank[&si], pos, ix),
                    None => (rank, 0, ix),
                })
                .collect();
            order.sort();
            *column = order.into_iter().map(|(_, _, ix)| ix).collect();
        }
        self.toured = self
            .cards
            .iter()
            .map(|c| (c.key(), tour::has_cached(&c.pr, &c.head)))
            .collect();
        // Remember which commit each tour is for, so a later push is noticed
        // even if it happens while the app is closed.
        let mut dirty = false;
        for card in &self.cards {
            let key = card.key();
            if self.toured[&key] {
                let entry = self.store.entry(&key);
                if entry.toured_sha.as_deref() != Some(card.head.as_str()) {
                    entry.toured_sha = Some(card.head.clone());
                    dirty = true;
                }
            }
        }
        if dirty {
            self.store.save();
        }

        let still_there = self
            .selected
            .as_ref()
            .is_some_and(|key| self.placements.contains_key(key));
        if !still_there {
            // Start where the work is: the first card that needs me.
            self.selected = [Column::ReReview, Column::Inbox, Column::InReview, Column::Waiting, Column::Done, Column::Draft]
                .iter()
                .find_map(|c| self.columns[c.index()].first())
                .map(|&ix| self.cards[ix].key());
        }
    }

    /// A later fetch, keeping local state (unlike `load_for_test`).
    #[cfg(test)]
    pub fn refresh_for_test(&mut self, cards: Vec<Card>, cx: &mut Context<Self>) {
        self.on_fetched(Ok(("me".into(), cards)), cx);
    }

    #[cfg(test)]
    pub fn load_for_test(&mut self, cards: Vec<Card>, cx: &mut Context<Self>) {
        self.store = Store::default();
        self.on_fetched(Ok(("me".into(), cards)), cx);
    }

    #[cfg(test)]
    pub fn unprepared_for_test(&self) -> Vec<String> {
        self.unprepared()
    }

    #[cfg(test)]
    pub fn column_len(&self, column: Column) -> usize {
        self.columns[column.index()].len()
    }

    #[cfg(test)]
    pub fn selected_key(&self) -> Option<String> {
        self.selected.clone()
    }

    fn card(&self, key: &str) -> Option<&Card> {
        self.cards.iter().find(|c| c.key() == key)
    }

    /// (column, row) of the selected card.
    fn position(&self) -> Option<(usize, usize)> {
        let key = self.selected.as_ref()?;
        self.columns.iter().enumerate().find_map(|(c, rows)| {
            rows.iter()
                .position(|&ix| &self.cards[ix].key() == key)
                .map(|r| (c, r))
        })
    }

    fn select_at(&mut self, column: usize, row: usize, cx: &mut Context<Self>) {
        if let Some(rows) = self.columns.get(column).filter(|r| !r.is_empty()) {
            self.selected = Some(self.cards[rows[row.min(rows.len() - 1)]].key());
            cx.notify();
        }
    }

    /// Move the selection sideways to the nearest column that has cards.
    fn select_sideways(&mut self, step: isize, cx: &mut Context<Self>) {
        let (column, row) = self.position().unwrap_or((0, 0));
        let mut next = column as isize + step;
        while (0..Column::ALL.len() as isize).contains(&next) {
            if !self.columns[next as usize].is_empty() {
                self.select_at(next as usize, row, cx);
                return;
            }
            next += step;
        }
    }

    // ── Actions ─────────────────────────────────────────────────────────────

    fn move_card(&mut self, key: &str, column: Column, cx: &mut Context<Self>) {
        let Some(card) = self.card(key) else { return };
        if self.placements.get(key).is_some_and(|p| p.column == column) {
            return;
        }
        let signature = card.signature();
        let entry = self.store.entry(key);
        entry.manual = Some(Pinned { column, signature });
        entry.last_column = Some(column);
        entry.notice = None;
        self.selected = Some(key.to_string());
        self.rebuild();
        cx.notify();
    }

    fn shift_selected(&mut self, step: isize, cx: &mut Context<Self>) {
        let (Some(key), Some((column, _))) = (self.selected.clone(), self.position()) else { return };
        let target = column as isize + step;
        if (0..Column::ALL.len() as isize).contains(&target) {
            self.move_card(&key, Column::ALL[target as usize], cx);
        }
    }

    /// Drop the manual placement and let automation decide again.
    fn release(&mut self, key: &str, cx: &mut Context<Self>) {
        let entry = self.store.entry(key);
        entry.manual = None;
        entry.last_column = None;
        self.rebuild();
        cx.notify();
    }

    fn toggle_snooze(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(card) = self.card(key) else { return };
        let signature = card.signature();
        let snoozed = self.placements.get(key).is_some_and(|p| p.snoozed);
        self.store.entry(key).snooze = (!snoozed)
            .then(|| Snooze { until: triage::now() + SNOOZE_SECS, signature });
        self.rebuild();
        cx.notify();
    }

    /// PRs whose media should be on disk before I open them: everything
    /// still in play, once per commit.
    fn media_wanted(&mut self) -> Vec<(String, crate::github::PrRef)> {
        let mut wanted = Vec::new();
        for card in &self.cards {
            let key = card.key();
            let active = card.state == "OPEN"
                && self.placements.get(&key).is_some_and(|p| !matches!(p.column, Column::Done | Column::Draft));
            if active && self.media_fetched.insert(format!("{key}@{}", card.head)) {
                wanted.push((key, card.pr.clone()));
            }
        }
        wanted
    }

    /// Download screenshots and videos for the PRs waiting on me, in the
    /// background, so they are already there when a tour opens. One PR at a
    /// time: this is a courtesy, not something to hammer GitHub for.
    fn fetch_media(&mut self, cx: &mut Context<Self>) {
        let wanted = self.media_wanted();
        if wanted.is_empty() || !self.prefetch_media {
            return;
        }
        let (tx, rx) = smol::channel::unbounded();
        cx.background_executor()
            .spawn(async move {
                for (key, pr) in wanted {
                    let found = media::fetch_pr_media(&pr);
                    let have = |kind: Kind| found.iter().filter(|m| m.kind == kind && m.file.is_some()).count();
                    if tx.send((key, (have(Kind::Image), have(Kind::Video)))).await.is_err() {
                        break;
                    }
                }
            })
            .detach();
        cx.spawn(async move |this, cx| {
            while let Ok((key, counts)) = rx.recv().await {
                if this.update(cx, |this, cx| this.set_media_count(&key, counts, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn set_media_count(&mut self, key: &str, counts: (usize, usize), cx: &mut Context<Self>) {
        self.media_counts.insert(key.to_string(), counts);
        cx.notify();
    }

    /// What changed with this refresh that is worth a notification: new
    /// requests, drafts opened or marked ready, PRs back for re-review or
    /// back in draft, and PRs merged or closed. `known` is each PR's column
    /// as of the previous refresh (or the last run of the app); `states` is
    /// each PR's GitHub state as of the previous refresh. Moves I caused
    /// myself (posting a review, dragging a card) are not news.
    fn changes(
        &self,
        known: &HashMap<String, Option<Column>>,
        states: &HashMap<String, String>,
    ) -> Vec<Notification> {
        let mut found: Vec<(&Card, Change)> = Vec::new();
        for column in [Column::ReReview, Column::Inbox, Column::Draft, Column::Done] {
            for &ix in &self.columns[column.index()] {
                let card = &self.cards[ix];
                let key = card.key();
                if self.placements[&key].manual || card.mine {
                    continue; // I put it there myself, or it is my own PR.
                }
                // None: never seen. Some(None): seen, never placed.
                let before = known.get(&key).map(|c| c.unwrap_or(column));
                let was_open = states.get(&key).is_some_and(|s| s == "OPEN")
                    || before.is_some_and(|c| c != Column::Done);
                let change = match (column, before) {
                    (Column::Inbox, None) => Some(Change::Requested),
                    (Column::Inbox, Some(Column::Draft)) => Some(Change::Ready),
                    (Column::ReReview, before) if before != Some(Column::ReReview) => Some(Change::Again),
                    (Column::Draft, None) => Some(Change::DraftOpened),
                    (Column::Draft, Some(c)) if c != Column::Draft => Some(Change::BackToDraft),
                    (Column::Done, _) if was_open && card.state == "MERGED" => Some(Change::Merged),
                    (Column::Done, _) if was_open && card.state == "CLOSED" => Some(Change::Closed),
                    _ => None,
                };
                if let Some(change) = change {
                    found.push((card, change));
                }
            }
        }
        // A burst (first run, or back from a long break) is one notification.
        if found.len() > 3 {
            let mut kinds: Vec<(Change, usize)> = Vec::new();
            for (_, change) in &found {
                match kinds.iter_mut().find(|(k, _)| k == change) {
                    Some((_, n)) => *n += 1,
                    None => kinds.push((*change, 1)),
                }
            }
            let for_me = found.iter().all(|(_, c)| c.needs_me());
            return vec![Notification {
                title: if for_me {
                    format!("{} pull requests need your review", found.len())
                } else {
                    format!("{} pull request updates", found.len())
                },
                subtitle: match kinds.as_slice() {
                    [(kind, _)] => kind.plural().to_string(),
                    kinds => kinds
                        .iter()
                        .map(|(kind, n)| format!("{n} {}", kind.short()))
                        .collect::<Vec<_>>()
                        .join(", "),
                },
                body: found
                    .iter()
                    .take(3)
                    .map(|(c, _)| format!("#{} {}", c.pr.number, c.title))
                    .collect::<Vec<_>>()
                    .join("\n"),
            }];
        }
        found
            .into_iter()
            .map(|(card, change)| {
                let stack = self
                    .stack_at(&card.key())
                    .map(|(_, stack, at)| format!(" · stack {}/{}", at + 1, stack.len()))
                    .unwrap_or_default();
                Notification {
                    title: change.title().into(),
                    subtitle: format!("{}#{} · {}{stack}", card.pr.repo, card.pr.number, card.author),
                    body: if change == Change::Again {
                        format!("{} ({})", card.title, self.placements[&card.key()].reason)
                    } else {
                        card.title.clone()
                    },
                }
            })
            .collect()
    }

    /// A PR that had a tour and has since been pushed to gets a new tour for
    /// the new code, without being asked. Only for PRs still in play: one I
    /// have approved, or that is merged or closed, is left alone.
    fn regenerate_outdated(&mut self, cx: &mut Context<Self>) {
        let outdated: Vec<Card> = self
            .cards
            .iter()
            .filter(|card| {
                let key = card.key();
                let had_tour = self
                    .store
                    .entries
                    .get(&key)
                    .and_then(|e| e.toured_sha.as_ref())
                    .is_some_and(|sha| *sha != card.head);
                had_tour
                    && card.state == "OPEN"
                    // Not my own PRs either: I push to those all day.
                    && !card.mine
                    && self.placements.get(&key).is_some_and(|p| p.column != Column::Done)
                    && self.needs_tour(&key)
            })
            .cloned()
            .collect();
        for card in outdated {
            if self.regenerated.insert(format!("{}@{}", card.key(), card.head)) {
                cx.emit(BoardEvent::Prepare { pr: card.pr, head: card.head });
            }
        }
    }

    /// The shell reports progress on a background build.
    pub fn set_prep(&mut self, key: &str, prep: Prep, cx: &mut Context<Self>) {
        if prep == Prep::Ready {
            self.toured.insert(key.to_string(), true);
            if let Some(head) = self.card(key).map(|c| c.head.clone()) {
                self.store.entry(key).toured_sha = Some(head);
                self.store.save();
            }
        }
        self.prep.insert(key.to_string(), prep);
        cx.notify();
    }

    #[cfg(test)]
    pub fn prep(&self, key: &str) -> Option<&Prep> {
        self.prep.get(key)
    }

    fn needs_tour(&self, key: &str) -> bool {
        !self.toured.get(key).copied().unwrap_or(false)
            && !matches!(self.prep.get(key), Some(Prep::Queued | Prep::Building(_) | Prep::Ready))
    }

    /// Queue this PR's tour to be built in the background. Preparing does
    /// not move the card: it is still unstarted until I open it.
    fn prepare(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(card) = self.card(key).cloned() else { return };
        if self.needs_tour(key) {
            cx.emit(BoardEvent::Prepare { pr: card.pr, head: card.head });
        }
    }

    /// Cards that are waiting on me and have no tour yet, in triage order.
    fn unprepared(&self) -> Vec<String> {
        [Column::ReReview, Column::Inbox]
            .iter()
            .flat_map(|c| &self.columns[c.index()])
            // My own PRs get a tour when I ask for one, not in bulk.
            .filter(|&&ix| !self.cards[ix].mine)
            .map(|&ix| self.cards[ix].key())
            .filter(|key| !self.placements[key].snoozed && self.needs_tour(key))
            .collect()
    }

    fn prepare_all(&mut self, cx: &mut Context<Self>) {
        for key in self.unprepared() {
            self.prepare(&key, cx);
        }
    }

    #[cfg(test)]
    pub fn set_stacks_for_test(&mut self, stacks: Vec<Stack>) {
        self.stacks = stacks;
        self.rebuild();
    }

    fn stack_color(index: usize) -> Rgba {
        [theme::violet(), theme::aqua(), theme::orange(), theme::accent(), theme::yellow()][index % 5]
    }

    /// The stack a card is in, and its position.
    fn stack_at(&self, key: &str) -> Option<(usize, &Stack, usize)> {
        let &(si, pos) = self.stack_of.get(key)?;
        Some((si, self.stacks.get(si)?, pos))
    }

    /// This card's turn among the cards in its stack that still need my
    /// review, bottom-up: `(turn, of)`, where turn 1 is the one to review
    /// first. `None` if the card does not need review, or is the only one in
    /// its stack that does (then there is no order to show).
    fn review_turn(&self, key: &str) -> Option<(usize, usize)> {
        let (_, stack, _) = self.stack_at(key)?;
        let pending = self.stack_pending(stack);
        let turn = pending.iter().position(|k| k == key)? + 1;
        (pending.len() > 1).then_some((turn, pending.len()))
    }

    /// The stack's cards that still need my review, in review order.
    fn stack_pending(&self, stack: &Stack) -> Vec<String> {
        stack
            .members
            .iter()
            .map(Member::key)
            .filter(|key| {
                self.placements.get(key).is_some_and(|p| {
                    matches!(p.column, Column::Inbox | Column::InReview | Column::ReReview)
                })
            })
            .collect()
    }

    fn ordinal(n: usize) -> String {
        let suffix = match (n % 10, n % 100) {
            (_, 11..=13) => "th",
            (1, _) => "st",
            (2, _) => "nd",
            (3, _) => "rd",
            _ => "th",
        };
        format!("{n}{suffix}")
    }

    /// What the PR below this one in the stack means for reviewing it.
    fn stack_hint(&self, key: &str) -> Option<String> {
        let (_, stack, pos) = self.stack_at(key)?;
        let below = stack.members.get(pos.checked_sub(1)?)?;
        match self.placements.get(&below.key()) {
            Some(p) if matches!(p.column, Column::Inbox | Column::InReview | Column::ReReview) => {
                Some(format!("Review #{} first: this builds on it", below.pr.number))
            }
            Some(p) if p.column == Column::Draft => {
                Some(format!("Builds on #{}, which is still a draft", below.pr.number))
            }
            Some(p) if p.column == Column::Waiting => {
                Some(format!("Builds on #{}, which is waiting on its author", below.pr.number))
            }
            None if !below.mine() => {
                Some(format!("Builds on #{}, which is not assigned to you", below.pr.number))
            }
            _ => None,
        }
    }

    /// Open a stack member: a card if it is on my board, otherwise just its
    /// tour, as context.
    fn open_member(&mut self, member: &Member, cx: &mut Context<Self>) {
        let key = member.key();
        if self.card(&key).is_some() {
            self.open_tour(&key, cx);
        } else {
            cx.emit(BoardEvent::Open { pr: member.pr.clone(), head: member.head.clone() });
        }
    }

    /// Select the next card down (`-1`) or up (`1`) the selected card's stack.
    fn select_in_stack(&mut self, step: isize, cx: &mut Context<Self>) {
        let Some(key) = self.selected.clone() else { return };
        let Some((_, stack, pos)) = self.stack_at(&key) else { return };
        let mut at = pos as isize + step;
        // Skip members that are not on my board.
        while let Some(member) = usize::try_from(at).ok().and_then(|i| stack.members.get(i)) {
            if self.placements.contains_key(&member.key()) {
                self.selected = Some(member.key());
                cx.notify();
                return;
            }
            at += step;
        }
    }

    /// Record that a PR's tour was opened (from the board or from inside
    /// another tour). A no-op for PRs that are not on my board.
    pub fn mark_started(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(card) = self.card(key).cloned() else { return };
        let entry = self.store.entry(key);
        entry.started = Some(Started { sha: card.head.clone(), at: triage::now() });
        entry.notice = None;
        // Opening it is a decision about where it belongs; stop pinning it elsewhere.
        entry.manual = None;
        self.rebuild();
        cx.notify();
    }

    /// Open the guided tour. This is what moves a card into "In review".
    fn open_tour(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(card) = self.card(key).cloned() else { return };
        self.mark_started(key, cx);
        cx.emit(BoardEvent::Open { pr: card.pr, head: card.head });
    }

    fn on_key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let m = &event.keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return;
        }
        let (column, row) = self.position().unwrap_or((0, 0));
        let selected = self.selected.clone();
        match (event.keystroke.key.as_str(), m.shift) {
            ("h" | "left", true) => self.shift_selected(-1, cx),
            ("l" | "right", true) => self.shift_selected(1, cx),
            ("h" | "left", false) => self.select_sideways(-1, cx),
            ("l" | "right", false) => self.select_sideways(1, cx),
            ("j" | "down", _) => self.select_at(column, row + 1, cx),
            ("k" | "up", _) => self.select_at(column, row.saturating_sub(1), cx),
            ("r", _) => self.refresh(cx),
            ("[", _) => self.select_in_stack(-1, cx),
            ("]", _) => self.select_in_stack(1, cx),
            ("p", true) => self.prepare_all(cx),
            (key, _) => {
                let Some(selected) = selected else { return };
                match key {
                    "enter" => self.open_tour(&selected, cx),
                    "b" => {
                        if let Some(card) = self.card(&selected) {
                            cx.open_url(&card.url);
                        }
                    }
                    "p" => self.prepare(&selected, cx),
                    "s" => self.toggle_snooze(&selected, cx),
                    "u" => self.release(&selected, cx),
                    _ => return,
                }
            }
        }
        cx.stop_propagation();
    }

    // ── Rendering ───────────────────────────────────────────────────────────

    fn render_card(&self, ix: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let card = &self.cards[ix];
        let key = card.key();
        let placement = &self.placements[&key];
        let selected = self.selected.as_deref() == Some(key.as_str());
        let notice = self.store.entries.get(&key).and_then(|e| e.notice.clone());
        let now = triage::now();

        let ci = card.ci.as_deref().map(|state| match state {
            "SUCCESS" => ("checks pass", theme::green()),
            "FAILURE" | "ERROR" => ("checks fail", theme::red()),
            _ => ("checks running", theme::yellow()),
        });
        let verdict: Option<(&str, Rgba)> = match (card.state.as_str(), card.review.as_ref().map(|r| r.state.as_str())) {
            ("MERGED", _) => Some(("merged", theme::violet())),
            ("CLOSED", _) => Some(("closed", theme::muted())),
            (_, Some("APPROVED")) => Some(("approved", theme::green())),
            (_, Some("CHANGES_REQUESTED")) => Some(("changes requested", theme::red())),
            (_, Some("COMMENTED")) => Some(("commented", theme::accent())),
            _ => None,
        };

        let stack = self.stack_at(&key).map(|(si, stack, pos)| (Self::stack_color(si), pos + 1, stack.len()));
        let stack_hint = self.stack_hint(&key);
        let (select_key, open_key, drag_key) = (key.clone(), key.clone(), key.clone());
        div()
            .id(("card", ix))
            .debug_selector(|| format!("card-{}", card.pr.number))
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded_md()
            .bg(theme::bg_raised())
            .border_1()
            .border_color(if selected { theme::accent() } else { theme::border() })
            // A coloured edge ties a stack's cards together across columns.
            .when_some(stack, |d, (color, _, _)| d.border_l_4().border_color(color))
            .when(selected && stack.is_some(), |d| d.border_color(theme::accent()))
            .when(placement.snoozed, |d| d.opacity(0.45))
            .cursor_pointer()
            .hover(|s| s.bg(theme::bg_hover()))
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                if event.click_count() >= 2 {
                    this.open_tour(&open_key, cx);
                } else {
                    this.selected = Some(select_key.clone());
                    cx.notify();
                }
            }))
            .on_drag(
                DragCard { key: drag_key, title: card.title.clone().into() },
                |drag, _, _, cx| cx.new(|_| drag.clone()),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .text_size(sz(11.))
                    .text_color(theme::muted())
                    .child(div().flex_1().min_w_0().truncate().child(format!("{}#{}", card.pr.repo, card.pr.number)))
                    .child(div().flex_none().child(triage::age(now, card.created))),
            )
            .child(div().text_color(theme::fg()).child(card.title.clone()))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1p5()
                    .text_size(sz(11.))
                    .child(div().text_color(theme::fg_dim()).child(card.author.clone()))
                    .child(div().text_color(theme::green()).child(format!("+{}", card.additions)))
                    .child(div().text_color(theme::red()).child(format!("−{}", card.deletions)))
                    .child(div().text_color(theme::muted()).child(format!(
                        "{} file{}",
                        card.files,
                        if card.files == 1 { "" } else { "s" }
                    )))
                    .children(stack.map(|(color, at, of)| pill(format!("stack {at}/{of}"), color)))
                    // Which of the stack's cards to pick up first is spelled
                    // out, and the first one is filled in so it stands out.
                    .children(self.review_turn(&key).zip(stack).map(|((turn, _), (color, _, _))| {
                        if turn == 1 {
                            pill("▶ review 1st", theme::bg_dark()).bg(color).font_weight(FontWeight::BOLD)
                        } else {
                            pill(format!("review {}", Self::ordinal(turn)), theme::fg_dim())
                        }
                    }))
                    .when(card.mine, |d| d.child(pill("yours", theme::violet())))
                    .when(card.draft, |d| d.child(pill("draft", theme::muted())))
                    .when(card.open_threads > 0, |d| {
                        let n = card.open_threads;
                        d.child(pill(format!("{n} open thread{}", if n == 1 { "" } else { "s" }), theme::aqua()))
                    })
                    .children(verdict.map(|(label, color)| pill(label, color)))
                    .children(ci.map(|(label, color)| pill(label, color)))
                    .children(match (self.prep.get(&key), self.toured.get(&key).copied().unwrap_or(false)) {
                        (Some(Prep::Queued), _) => Some(pill("queued", theme::muted())),
                        (Some(Prep::Building(_)), _) => Some(pill("preparing tour…", theme::yellow())),
                        (Some(Prep::Failed), false) => Some(pill("tour failed", theme::red())),
                        (_, true) => Some(pill("tour ready", theme::aqua())),
                        _ => None,
                    })
                    .children(self.media_counts.get(&key).and_then(|&(images, videos)| {
                        let part = |n: usize, one: &str| match n {
                            0 => None,
                            1 => Some(format!("1 {one}")),
                            n => Some(format!("{n} {one}s")),
                        };
                        let label = [part(images, "screenshot"), part(videos, "video")]
                            .into_iter()
                            .flatten()
                            .collect::<Vec<_>>()
                            .join(", ");
                        (!label.is_empty()).then(|| pill(label, theme::fg_dim()))
                    }))
                    .when(placement.manual, |d| d.child(pill("moved by you", theme::fg_dim())))
                    .when(placement.snoozed, |d| d.child(pill("snoozed", theme::muted()))),
            )
            .children(match self.prep.get(&key) {
                Some(Prep::Building(activity)) if !activity.is_empty() => Some(
                    div().truncate().text_size(sz(11.)).text_color(theme::muted()).child(activity.clone()),
                ),
                _ => None,
            })
            .children(stack_hint.map(|hint| {
                div().text_size(sz(11.)).text_color(theme::violet()).child(format!("⛓ {hint}"))
            }))
            .children(notice.map(|n| {
                div()
                    .text_size(sz(11.))
                    .text_color(if n.back { theme::orange() } else { theme::green() })
                    .child(format!("{} {}", if n.back { "↩" } else { "→" }, n.text))
            }))
    }

    fn render_column(&self, column: Column, cx: &mut Context<Self>) -> Stateful<Div> {
        let rows = &self.columns[column.index()];
        let accent = match column {
            Column::Draft => theme::muted(),
            Column::Inbox => theme::accent(),
            Column::InReview => theme::yellow(),
            Column::Waiting => theme::muted(),
            Column::ReReview => theme::orange(),
            Column::Done => theme::green(),
        };
        div()
            .id(("column", column.index()))
            .debug_selector(|| format!("column-{}", column.index()))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .rounded_md()
            .bg(theme::bg_dark())
            .border_1()
            .border_color(theme::border())
            .drag_over::<DragCard>(|style, _, _, _| style.border_color(theme::accent()).bg(theme::select_bg()))
            .on_drop(cx.listener(move |this, drag: &DragCard, _, cx| {
                this.move_card(&drag.key, column, cx);
            }))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .px_2()
                    .py_2()
                    .border_b_1()
                    .border_color(theme::border())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().font_weight(FontWeight::BOLD).text_color(accent).child(column.title()))
                            .child(div().text_color(theme::muted()).child(rows.len().to_string())),
                    )
                    .child(div().text_size(sz(10.5)).text_color(theme::faint()).child(column.hint())),
            )
            .child(
                div()
                    .id(("column-scroll", column.index()))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_2()
                    .children(rows.iter().map(|&ix| self.render_card(ix, cx)))
                    .when(rows.is_empty(), |d| {
                        d.child(div().p_2().text_size(sz(11.5)).text_color(theme::faint()).child("Nothing here"))
                    }),
            )
    }

    /// The selected card's whole stack, bottom first, including PRs that are
    /// not mine. Clicking a member selects its card (or opens its tour, if it
    /// has no card).
    fn render_stack_rail(&self, cx: &mut Context<Self>) -> Option<Div> {
        let key = self.selected.as_ref()?;
        let (si, stack, at) = self.stack_at(key)?;
        let color = Self::stack_color(si);
        let total = stack.len();
        let members: Vec<(usize, Member)> = stack.members.iter().cloned().enumerate().collect();
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap_1p5()
                .px_3()
                .py_1p5()
                .bg(theme::bg_dark())
                .border_t_1()
                .border_color(theme::border())
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .text_size(sz(10.5))
                        .child(div().font_weight(FontWeight::BOLD).text_color(color).child("STACK"))
                        .child(div().text_color(theme::faint()).child("review left to right")),
                )
                .children(members.into_iter().map(|(i, member)| {
                    let member_key = member.key();
                    let placement = self.placements.get(&member_key);
                    let here = i == at;
                    let turn = self.review_turn(&member_key);
                    let state = match (placement, turn) {
                        (Some(p), Some((1, _))) => format!("▶ Review 1st  ·  {}", p.column.title()),
                        (Some(p), Some((n, _))) => format!("Review {}  ·  {}", Self::ordinal(n), p.column.title()),
                        (Some(p), None) if matches!(p.column, Column::Waiting | Column::Done) => {
                            format!("✓ {}", p.column.title())
                        }
                        (Some(p), None) => p.column.title().to_string(),
                        (None, _) => member.status(),
                    };
                    let first = matches!(turn, Some((1, _)));
                    let on_board = placement.is_some();
                    let label = format!("{}/{}  #{}  {}", i + 1, total, member.pr.number, member.title);
                    let number = member.pr.number;
                    div()
                        .id(("rail", i))
                        .debug_selector(|| format!("rail-{number}"))
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(if here { color } else { theme::border() })
                        .when(here, |d| d.bg(theme::select_bg()))
                        .when(!on_board, |d| d.opacity(0.6))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::bg_hover()))
                        .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                            if on_board && event.click_count() < 2 {
                                this.selected = Some(member_key.clone());
                                cx.notify();
                            } else {
                                this.open_member(&member, cx);
                            }
                        }))
                        .child(
                            div().truncate().text_size(sz(11.5)).child(label),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(sz(10.5))
                                .text_color(if first { color } else { theme::muted() })
                                .when(first, |d| d.font_weight(FontWeight::BOLD))
                                .child(state),
                        )
                }))
                .child(div().flex_none().text_size(sz(10.5)).text_color(theme::faint()).child("[ ]"))
                .child(self.render_stack_check(stack.clone(), cx)),
        )
    }

    /// The stack-wide requirements check, at the end of the rail: a button
    /// to run it, its progress, or its result in numbers. The detail is on
    /// the overview of any tour in the stack.
    fn render_stack_check(&self, stack: Stack, cx: &mut Context<Self>) -> Div {
        let slot = div().flex_none().flex().flex_col().items_end().text_size(sz(10.5));
        let run = |label: &'static str, stack: Stack, cx: &mut Context<Self>| {
            button("stack-check", label)
                .debug_selector(|| "stack-check".into())
                .on_click(cx.listener(move |_, _, _, cx| stackcheck::run(&stack, cx)))
        };
        match stackcheck::state(&stack, cx) {
            None => slot.child(run("Check requirements", stack, cx)),
            Some(stackcheck::State::Running(_)) => {
                slot.child(div().text_color(theme::yellow()).child("Checking requirements…"))
            }
            Some(stackcheck::State::Failed(_)) => slot
                .child(div().text_color(theme::red()).child("Requirements check failed"))
                .child(run("Try again", stack, cx)),
            Some(stackcheck::State::Ready(report)) => {
                let (met, partial, missing, unclear) = report.counts();
                slot.child(div().text_color(theme::muted()).child("REQUIREMENTS")).child(
                    div()
                        .flex()
                        .gap_1()
                        .child(pill(format!("{met} met"), theme::green()))
                        .when(partial > 0, |d| d.child(pill(format!("{partial} partial"), theme::yellow())))
                        .when(missing > 0, |d| d.child(pill(format!("{missing} missing"), theme::red())))
                        .when(unclear > 0, |d| d.child(pill(format!("{unclear} unclear"), theme::muted()))),
                )
            }
        }
    }

    /// The selected card: why it is where it is, and what I can do with it.
    fn render_detail(&self, cx: &mut Context<Self>) -> Div {
        let bar = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .py_2()
            .bg(theme::bg_dark())
            .border_t_1()
            .border_color(theme::border());
        let Some(key) = self.selected.clone() else {
            return bar.child(div().text_color(theme::muted()).child("No pull request selected"));
        };
        let (Some(card), Some(placement)) = (self.card(&key), self.placements.get(&key)) else {
            return bar;
        };
        let column = placement.column.index();
        let (k1, k2, k3, k4, k5) = (key.clone(), key.clone(), key.clone(), key.clone(), key.clone());
        let url = card.url.clone();
        bar.child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().truncate().font_weight(FontWeight::BOLD).child(format!("{}  {}", key, card.title)))
                .child(div().truncate().text_size(sz(11.5)).text_color(theme::fg_dim()).child(format!(
                    "{}: {}{}",
                    placement.column.title(),
                    placement.reason,
                    match self.review_turn(&key) {
                        Some((1, of)) => format!("  ·  Review this first of the {of} waiting in its stack"),
                        Some((turn, of)) => format!(
                            "  ·  {} of {of} to review in its stack{}",
                            Self::ordinal(turn),
                            self.stack_hint(&key).map(|h| format!("  ·  {h}")).unwrap_or_default()
                        ),
                        None => self.stack_hint(&key).map(|h| format!("  ·  {h}")).unwrap_or_default(),
                    }
                ))),
        )
        // On a card that is not first in line, offer the one that is.
        .children(
            self.review_turn(&key)
                .filter(|(turn, _)| *turn > 1)
                .and_then(|_| self.stack_at(&key))
                .and_then(|(_, stack, _)| self.stack_pending(stack).into_iter().next())
                .map(|first| {
                    let number = first.rsplit('#').next().unwrap_or("").to_string();
                    button("go-first", format!("Go to #{number} (review first)"))
                        .debug_selector(|| "go-first".into())
                        .border_color(theme::violet())
                        .text_color(theme::violet())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected = Some(first.clone());
                            cx.notify();
                        }))
                }),
        )
        .child(
            button("open-tour", "Open  ↵")
                .border_color(theme::accent())
                .text_color(theme::accent())
                .on_click(cx.listener(move |this, _, _, cx| this.open_tour(&k1, cx))),
        )
        .when(self.needs_tour(&key), |d| {
            let key = key.clone();
            d.child(button("prepare", "Prepare tour  p").on_click(cx.listener(move |this, _, _, cx| {
                this.prepare(&key, cx)
            })))
        })
        .child(button("open-gh", "GitHub  b").on_click(move |_, _, cx| cx.open_url(&url)))
        .when(column > 0, |d| {
            d.child(button("move-left", "← Move  ⇧H").on_click(cx.listener(move |this, _, _, cx| {
                this.move_card(&k2, Column::ALL[column - 1], cx)
            })))
        })
        .when(column + 1 < Column::ALL.len(), |d| {
            d.child(button("move-right", "Move →  ⇧L").on_click(cx.listener(move |this, _, _, cx| {
                this.move_card(&k3, Column::ALL[column + 1], cx)
            })))
        })
        .child(
            button("snooze", if placement.snoozed { "Unsnooze  s" } else { "Snooze  s" })
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_snooze(&k4, cx))),
        )
        .when(placement.manual, |d| {
            d.child(button("release", "Back to automatic  u").on_click(cx.listener(
                move |this, _, _, cx| this.release(&k5, cx),
            )))
        })
    }

    /// PRs waiting on my review. My own PRs are not counted: nobody is waiting.
    fn needs_me(&self) -> usize {
        [Column::Inbox, Column::ReReview]
            .iter()
            .flat_map(|c| &self.columns[c.index()])
            .filter(|&&ix| !self.cards[ix].mine)
            .count()
    }

    fn render_topbar(&self, cx: &mut Context<Self>) -> Div {
        let needs_me = self.needs_me();
        let (status, color) = match &self.status {
            Status::Loading => ("Loading your review queue…".to_string(), theme::muted()),
            Status::Failed(err) => (format!("Refresh failed: {err}"), theme::red()),
            Status::Ready if self.refreshing => ("Refreshing…".to_string(), theme::yellow()),
            Status::Ready => (
                format!("Updated {} ago", triage::age(triage::now(), self.refreshed_at)),
                theme::muted(),
            ),
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py_2()
            .bg(theme::bg_dark())
            .border_b_1()
            .border_color(theme::border())
            .child(div().font_weight(FontWeight::BOLD).child("Reviews"))
            .when(!self.login.is_empty(), |d| {
                d.child(div().text_color(theme::muted()).child(format!("@{}", self.login)))
            })
            .when(matches!(self.status, Status::Ready), |d| {
                d.child(if needs_me == 0 {
                    pill("nothing waiting on you", theme::green())
                } else {
                    pill(format!("{needs_me} waiting on you"), theme::orange())
                })
            })
            .child(div().flex_1())
            .child(div().max_w(sz(520.)).truncate().text_size(sz(11.5)).text_color(color).child(status))
            .children({
                let waiting = self.unprepared().len();
                (waiting > 0).then(|| {
                    button("prepare-all", format!("Prepare {waiting} tour{}  ⇧P", if waiting == 1 { "" } else { "s" }))
                        .debug_selector(|| "prepare-all".into())
                        .on_click(cx.listener(|this, _, _, cx| this.prepare_all(cx)))
                })
            })
            .child(button("refresh", "Refresh  r").on_click(cx.listener(|this, _, _, cx| this.refresh(cx))))
    }
}

impl Focusable for Board {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Board {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::bg())
            .text_color(theme::fg())
            .font_family(theme::UI_FONT)
            .text_size(sz(12.5))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .child(self.render_topbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .gap_2()
                    .p_2()
                    .children(Column::ALL.map(|column| self.render_column(column, cx))),
            )
            .children(self.render_stack_rail(cx))
            .child(self.render_detail(cx))
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .bg(theme::bg_dark())
                    .border_t_1()
                    .border_color(theme::border())
                    .text_size(sz(11.))
                    .text_color(theme::muted())
                    .child(
                        "h j k l  select    ↵  open    p  prepare tour    ⇧P  prepare all    [ / ]  down / up a stack    ⇧H / ⇧L or drag  move    s  snooze    u  back to automatic    b  GitHub    r  refresh    ⌘+ / ⌘−  zoom",
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::triage::tests::{card, reviewed};
    use gpui::{px, Entity, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, TestAppContext, VisualTestContext};

    fn open(cx: &mut TestAppContext, cards: Vec<Card>) -> (Entity<Board>, &mut VisualTestContext) {
        let dir = std::env::temp_dir().join(format!("pr-tour-board-test-{}", std::process::id()));
        unsafe {
            std::env::set_var("XDG_STATE_HOME", &dir);
            std::env::set_var("XDG_CACHE_HOME", &dir);
        }
        let (board, cx) = cx.add_window_view(|window, cx| {
            let mut board = Board::new(false, window, cx);
            board.load_for_test(cards, cx);
            board
        });
        cx.run_until_parked();
        (board, cx)
    }

    fn queue() -> Vec<Card> {
        vec![
            Card { created: 200, ..card(1) },                       // Inbox
            Card { created: 100, ..card(2) },                       // Inbox, older
            reviewed(3, "CHANGES_REQUESTED", "aaa"),                // Waiting
            reviewed(4, "COMMENTED", "old"),                        // Re-review (new commits)
            reviewed(5, "APPROVED", "aaa"),                         // Done
        ]
    }

    fn column_of(board: &Board, number: u64) -> Column {
        board.placements[&format!("acme/api#{number}")].column
    }

    #[gpui::test]
    fn lays_out_the_queue_and_selects_what_needs_me_first(cx: &mut TestAppContext) {
        let (board, cx) = open(cx, queue());
        board.read_with(cx, |b, _| {
            let numbers = |c: Column| -> Vec<u64> {
                b.columns[c.index()].iter().map(|&i| b.cards[i].pr.number).collect()
            };
            assert_eq!(numbers(Column::Inbox), vec![2, 1], "oldest request first");
            assert_eq!(numbers(Column::InReview), Vec::<u64>::new());
            assert_eq!(numbers(Column::Waiting), vec![3]);
            assert_eq!(numbers(Column::ReReview), vec![4]);
            assert_eq!(numbers(Column::Done), vec![5]);
            assert_eq!(b.selected.as_deref(), Some("acme/api#4"), "re-reviews come first");
        });
        for n in 1..=5 {
            assert!(cx.debug_bounds(Box::leak(format!("card-{n}").into_boxed_str())).is_some());
        }
    }

    #[gpui::test]
    fn keyboard_selects_and_moves_cards(cx: &mut TestAppContext) {
        let (board, cx) = open(cx, queue());
        // From Re-review, left skips the empty In review column… to Waiting.
        cx.simulate_keystrokes("h");
        board.read_with(cx, |b, _| assert_eq!(b.selected.as_deref(), Some("acme/api#3")));
        cx.simulate_keystrokes("h");
        board.read_with(cx, |b, _| assert_eq!(b.selected.as_deref(), Some("acme/api#2")));
        cx.simulate_keystrokes("j");
        board.read_with(cx, |b, _| assert_eq!(b.selected.as_deref(), Some("acme/api#1")));

        // Shift-L moves the card one column right and keeps it selected.
        cx.simulate_keystrokes("shift-l");
        board.read_with(cx, |b, _| {
            assert_eq!(column_of(b, 1), Column::InReview);
            assert!(b.placements["acme/api#1"].manual);
            assert_eq!(b.selected.as_deref(), Some("acme/api#1"));
        });
        // `u` hands it back to automation.
        cx.simulate_keystrokes("u");
        board.read_with(cx, |b, _| {
            assert_eq!(column_of(b, 1), Column::Inbox);
            assert!(!b.placements["acme/api#1"].manual);
        });
        cx.simulate_keystrokes("s");
        board.read_with(cx, |b, _| assert!(b.placements["acme/api#1"].snoozed));
    }

    #[gpui::test]
    fn dragging_a_card_onto_a_column_moves_it(cx: &mut TestAppContext) {
        let (board, cx) = open(cx, queue());
        let from = cx.debug_bounds("card-2").unwrap().center();
        let to = cx.debug_bounds(format!("column-{}", Column::Waiting.index()).leak()).unwrap().center();
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position: from,
            modifiers: Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        });
        for position in [from + gpui::point(px(12.), px(12.)), to] {
            cx.simulate_event(MouseMoveEvent {
                position,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            });
        }
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position: to,
            modifiers: Modifiers::default(),
            click_count: 1,
        });
        cx.run_until_parked();
        board.read_with(cx, |b, _| {
            assert_eq!(column_of(b, 2), Column::Waiting);
            assert!(b.placements["acme/api#2"].manual);
        });
    }

    #[gpui::test]
    fn a_refresh_moves_cards_automatically_and_overrides_stale_manual_moves(cx: &mut TestAppContext) {
        let (board, cx) = open(cx, queue());
        // I park #1 in Waiting by hand.
        board.update(cx, |b, cx| b.move_card("acme/api#1", Column::Waiting, cx));

        // Next poll: #3's author pushed, I approved #4, and #1 got a new commit.
        let mut next = queue();
        next[0].head = "bbb".into();
        next[2].head = "bbb".into();
        next[3] = reviewed(4, "APPROVED", "old");
        board.update(cx, |b, cx| b.on_fetched(Ok(("me".into(), next)), cx));
        cx.run_until_parked();

        board.read_with(cx, |b, _| {
            assert_eq!(column_of(b, 3), Column::ReReview);
            let notice = b.store.entries["acme/api#3"].notice.clone().unwrap();
            assert!(notice.back && notice.text.contains("New commits since your review"));

            assert_eq!(column_of(b, 4), Column::Done);
            assert!(!b.store.entries["acme/api#4"].notice.as_ref().unwrap().back);

            assert_eq!(column_of(b, 1), Column::Inbox, "the push overrides my manual placement");
            assert!(!b.placements["acme/api#1"].manual);
        });

        // A failed refresh keeps the board as it was.
        board.update(cx, |b, cx| b.on_fetched(Err(anyhow::anyhow!("offline")), cx));
        board.read_with(cx, |b, _| {
            assert!(matches!(b.status, Status::Failed(_)));
            assert_eq!(b.cards.len(), 5);
        });
    }

    fn stacked_queue() -> (Vec<Card>, Vec<Stack>) {
        use crate::stack::tests::member;
        // A four-PR stack, 10 <- 11 <- 12 <- 13. I am asked to review 10, 11
        // and 13; nobody asked me about 12. #20 is an unrelated, older PR.
        let cards = vec![
            Card { created: 500, ..card(13) },
            Card { created: 300, ..card(11) },
            Card { created: 50, ..card(20) },
            Card { created: 400, ..card(10) },
        ];
        let mut members = vec![
            member(10, "part-1", "main"),
            member(11, "part-2", "part-1"),
            member(12, "part-3", "part-2"),
            member(13, "part-4", "part-3"),
        ];
        for i in [0, 1, 3] {
            members[i].requested = true;
        }
        (cards, crate::stack::build(members, "main"))
    }

    #[gpui::test]
    fn groups_a_stack_bottom_first_and_explains_dependencies(cx: &mut TestAppContext) {
        let (cards, stacks) = stacked_queue();
        let (board, cx) = open(cx, cards);
        board.update(cx, |b, cx| {
            b.set_stacks_for_test(stacks);
            cx.notify();
        });
        cx.run_until_parked();
        board.read_with(cx, |b, _| {
            let inbox: Vec<u64> = b.columns[Column::Inbox.index()].iter().map(|&i| b.cards[i].pr.number).collect();
            assert_eq!(inbox, vec![20, 10, 11, 13], "the stack stays together, in review order");
            assert_eq!(b.stack_at("acme/api#13").map(|(_, s, pos)| (s.len(), pos)), Some((4, 3)));
            assert!(b.stack_at("acme/api#20").is_none());

            assert_eq!(b.review_turn("acme/api#10"), Some((1, 3)), "the bottom of the stack is reviewed first");
            assert_eq!(b.review_turn("acme/api#11"), Some((2, 3)));
            assert_eq!(b.review_turn("acme/api#13"), Some((3, 3)), "#12 is not mine, so it takes no turn");
            assert_eq!(b.review_turn("acme/api#20"), None);
            assert_eq!(b.stack_hint("acme/api#10"), None, "the bottom of the stack has nothing below it");
            assert_eq!(b.stack_hint("acme/api#11").unwrap(), "Review #10 first: this builds on it");
            assert_eq!(
                b.stack_hint("acme/api#13").unwrap(),
                "Builds on #12, which is not assigned to you"
            );
        });
        // The rail shows all four, including the one that is not mine.
        board.update(cx, |b, cx| {
            b.selected = Some("acme/api#11".into());
            cx.notify();
        });
        cx.run_until_parked();
        for n in [10, 11, 12, 13] {
            assert!(cx.debug_bounds(Box::leak(format!("rail-{n}").into_boxed_str())).is_some());
        }
    }

    #[gpui::test]
    fn moves_through_a_stack_and_opens_unassigned_members_as_context(cx: &mut TestAppContext) {
        let (cards, stacks) = stacked_queue();
        let (board, cx) = open(cx, cards);
        let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let opened = opened.clone();
            cx.subscribe(&board, move |_, event: &BoardEvent, _| {
                if let BoardEvent::Open { pr, .. } = event {
                    opened.borrow_mut().push(pr.number);
                }
            })
            .detach();
        });
        board.update(cx, |b, cx| {
            b.set_stacks_for_test(stacks);
            b.selected = Some("acme/api#11".into());
            cx.notify();
        });
        cx.run_until_parked();

        // `]` goes up the stack, skipping #12 (not on my board); `[` comes back down.
        cx.simulate_keystrokes("]");
        board.read_with(cx, |b, _| assert_eq!(b.selected.as_deref(), Some("acme/api#13")));
        cx.simulate_keystrokes("] [ [");
        board.read_with(cx, |b, _| assert_eq!(b.selected.as_deref(), Some("acme/api#10")));

        // Clicking a card's rail entry selects it; clicking the unassigned
        // one opens its tour without putting it on my board.
        let click = |cx: &mut VisualTestContext, selector: &'static str| {
            let at = cx.debug_bounds(selector).unwrap().center();
            cx.simulate_click(at, Modifiers::default());
            cx.run_until_parked();
        };
        click(cx, "rail-13");
        board.read_with(cx, |b, _| assert_eq!(b.selected.as_deref(), Some("acme/api#13")));
        click(cx, "rail-12");
        assert_eq!(*opened.borrow(), vec![12]);
        board.read_with(cx, |b, _| {
            assert_eq!(b.cards.len(), 4);
            assert!(!b.placements.contains_key("acme/api#12"));
            assert_eq!(column_of(b, 13), Column::Inbox, "nothing of mine moved");
        });

        // Once I have reviewed #10, #11 no longer says to do #10 first.
        let (mut cards, _) = stacked_queue();
        cards[3] = reviewed(10, "APPROVED", "aaa");
        board.update(cx, |b, cx| b.on_fetched(Ok(("me".into(), cards)), cx));
        board.read_with(cx, |b, _| {
            assert_eq!(column_of(b, 10), Column::Done);
            assert_eq!(b.stack_hint("acme/api#11"), None);
            // The order moves up: #11 is now first, #13 second.
            assert_eq!(b.review_turn("acme/api#10"), None);
            assert_eq!(b.review_turn("acme/api#11"), Some((1, 2)));
            assert_eq!(b.review_turn("acme/api#13"), Some((2, 2)));
        });
        // From a later card, one click goes to the one to review first.
        board.update(cx, |b, cx| {
            b.selected = Some("acme/api#13".into());
            cx.notify();
        });
        cx.run_until_parked();
        click(cx, "go-first");
        board.read_with(cx, |b, _| assert_eq!(b.selected.as_deref(), Some("acme/api#11")));

        // With a single card left to review there is no order to show.
        let (mut cards, _) = stacked_queue();
        cards[3] = reviewed(10, "APPROVED", "aaa");
        cards[1] = reviewed(11, "APPROVED", "aaa");
        board.update(cx, |b, cx| b.on_fetched(Ok(("me".into(), cards)), cx));
        board.read_with(cx, |b, _| {
            assert_eq!(b.review_turn("acme/api#13"), None);
            assert_eq!(Board::ordinal(1), "1st");
            assert_eq!(Board::ordinal(2), "2nd");
            assert_eq!(Board::ordinal(3), "3rd");
            assert_eq!(Board::ordinal(11), "11th");
            assert_eq!(Board::ordinal(22), "22nd");
        });
    }

    #[gpui::test]
    fn a_push_regenerates_the_tour_once(cx: &mut TestAppContext) {
        let (board, cx) = open(cx, queue());
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
        cx.update(|_, cx| {
            let events = events.clone();
            cx.subscribe(&board, move |_, event: &BoardEvent, _| {
                events.borrow_mut().push(match event {
                    BoardEvent::Prepare { pr, head } => format!("prepare #{}@{head}", pr.number),
                    BoardEvent::Pushed { pr, head } => format!("pushed #{}@{head}", pr.number),
                    BoardEvent::Open { pr, .. } => format!("open #{}", pr.number),
                });
            })
            .detach();
        });
        // #1 (Inbox), #3 (Waiting) and #5 (Done, approved) have tours for
        // their current commit; #2 never had one.
        board.update(cx, |b, cx| {
            for n in [1, 3, 5] {
                b.set_prep(&format!("acme/api#{n}"), Prep::Ready, cx);
            }
        });
        cx.run_until_parked();
        board.read_with(cx, |b, _| {
            assert_eq!(b.store.entries["acme/api#1"].toured_sha.as_deref(), Some("aaa"));
        });
        assert!(events.borrow().is_empty(), "nothing to regenerate yet");

        // All four get new commits.
        let pushed = || {
            let mut next = queue();
            for i in [0, 1, 2, 4] {
                next[i].head = "bbb".into();
            }
            next
        };
        board.update(cx, |b, cx| b.on_fetched(Ok(("me".into(), pushed())), cx));
        cx.run_until_parked();
        let mut seen = events.borrow().clone();
        seen.sort();
        assert_eq!(
            seen,
            vec![
                "prepare #1@bbb", // had a tour, still mine to review
                "prepare #3@bbb", // had a tour; the push also moved it to Re-review
                "pushed #1@bbb",
                "pushed #2@bbb", // never toured: noted, but nothing to regenerate
                "pushed #3@bbb",
                "pushed #5@bbb", // approved: left alone
            ]
        );
        board.read_with(cx, |b, _| {
            assert_eq!(column_of(b, 3), Column::ReReview);
            assert!(b.prep("acme/api#1").is_none(), "the old commit's status is gone");
        });

        // The build fails. Later polls must not keep retrying it.
        events.borrow_mut().clear();
        board.update(cx, |b, cx| {
            b.set_prep("acme/api#1", Prep::Failed, cx);
            b.on_fetched(Ok(("me".into(), pushed())), cx);
            b.on_fetched(Ok(("me".into(), pushed())), cx);
        });
        cx.run_until_parked();
        assert!(events.borrow().is_empty(), "no pushes, no retries: {:?}", events.borrow());
    }

    #[gpui::test]
    fn a_push_made_while_the_app_was_closed_is_caught_on_startup(cx: &mut TestAppContext) {
        let (board, cx) = open(cx, vec![]);
        let prepared = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let prepared = prepared.clone();
            cx.subscribe(&board, move |_, event: &BoardEvent, _| {
                if let BoardEvent::Prepare { pr, head } = event {
                    prepared.borrow_mut().push((pr.number, head.clone()));
                }
            })
            .detach();
        });
        // Saved state says #1 had a tour for commit "old"; GitHub now says "aaa".
        board.update(cx, |b, cx| {
            b.store.entry("acme/api#1").toured_sha = Some("old".into());
            b.store.entry("acme/api#2").toured_sha = Some("aaa".into());
            b.on_fetched(Ok(("me".into(), vec![card(1), card(2)])), cx);
        });
        cx.run_until_parked();
        assert_eq!(*prepared.borrow(), vec![(1, "aaa".to_string())]);
    }

    #[gpui::test]
    fn announces_new_review_requests_and_re_requests(cx: &mut TestAppContext) {
        // First load with two PRs already in the queue.
        let (board, cx) = open(cx, vec![card(1), reviewed(3, "CHANGES_REQUESTED", "aaa")]);
        let announced = |cx: &mut VisualTestContext| board.read_with(cx, |b, _| b.announced.clone());
        let fetch = |cx: &mut VisualTestContext, cards: Vec<Card>| {
            board.update(cx, |b, cx| b.on_fetched(Ok(("me".into(), cards)), cx));
        };
        assert_eq!(announced(cx).len(), 1, "the inbox PR is new to this install");
        assert_eq!(announced(cx)[0].title, "Review requested");

        // Nothing changed: nothing to say.
        fetch(cx, vec![card(1), reviewed(3, "CHANGES_REQUESTED", "aaa")]);
        assert!(announced(cx).is_empty());

        // A new request arrives, and #3's author pushes a fix.
        fetch(cx, vec![card(1), card(2), reviewed(3, "CHANGES_REQUESTED", "old")]);
        let got = announced(cx);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].title, "Back for re-review");
        assert_eq!(got[0].subtitle, "api#3 · octo");
        assert!(got[0].body.contains("New commits since your review"));
        assert_eq!(got[1], Notification {
            title: "Review requested".into(),
            subtitle: "api#2 · octo".into(),
            body: "PR 2".into(),
        });

        // Still waiting on the next poll: not announced twice.
        fetch(cx, vec![card(1), card(2), reviewed(3, "CHANGES_REQUESTED", "old")]);
        assert!(announced(cx).is_empty());

        // Moving a card into Inbox by hand is not a request.
        board.update(cx, |b, cx| b.move_card("acme/api#3", Column::Waiting, cx));
        fetch(cx, vec![card(1), card(2), reviewed(3, "CHANGES_REQUESTED", "old")]);
        assert!(announced(cx).is_empty());

        // A burst collapses into one notification.
        fetch(cx, (1..=8).map(card).collect());
        let got = announced(cx);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].title, "5 pull requests need your review");
        assert_eq!(got[0].subtitle, "New review requests");
    }

    #[gpui::test]
    fn drafts_sit_apart_and_announce_only_when_marked_ready(cx: &mut TestAppContext) {
        let draft = Card { draft: true, ..card(2) };
        let (board, cx) = open(cx, vec![card(1), draft.clone()]);
        board.read_with(cx, |b, _| {
            assert_eq!(column_of(b, 2), Column::Draft);
            assert_eq!(b.column_len(Column::Inbox), 1);
            let titles: Vec<_> = b.announced.iter().map(|n| n.title.as_str()).collect();
            assert_eq!(titles, ["Review requested", "Draft opened"]);
            assert_eq!(b.unprepared(), vec!["acme/api#1".to_string()], "no tours for drafts");
            assert_eq!(b.selected_key().as_deref(), Some("acme/api#1"), "starts on real work");
        });
        // The drafts column is drawn, and reachable from the keyboard.
        assert!(cx.debug_bounds("column-0").is_some() && cx.debug_bounds("column-5").is_some());
        cx.simulate_keystrokes("h");
        board.read_with(cx, |b, _| assert_eq!(b.selected_key().as_deref(), Some("acme/api#2")));

        // Marked ready: it moves to the Inbox and is announced as a request.
        board.update(cx, |b, cx| b.refresh_for_test(vec![card(1), card(2)], cx));
        board.read_with(cx, |b, _| {
            assert_eq!(column_of(b, 2), Column::Inbox);
            assert_eq!(b.announced.len(), 1);
            assert_eq!(b.announced[0].title, "Ready for review");
            assert_eq!(b.announced[0].subtitle, "api#2 · octo");
        });
    }

    #[gpui::test]
    fn announces_every_change_that_is_not_my_own_doing(cx: &mut TestAppContext) {
        // History already in Done on first load is not news.
        let merged = |n| Card { state: "MERGED".into(), ..reviewed(n, "APPROVED", "aaa") };
        let (board, cx) = open(cx, vec![card(1), card(2), reviewed(3, "APPROVED", "aaa"), merged(9)]);
        let fetch = |cx: &mut VisualTestContext, cards: Vec<Card>| {
            board.update(cx, |b, cx| b.on_fetched(Ok(("me".into(), cards)), cx));
            board.read_with(cx, |b, _| {
                b.announced.iter().map(|n| format!("{}: {}", n.title, n.subtitle)).collect::<Vec<_>>()
            })
        };
        board.read_with(cx, |b, _| assert_eq!(b.announced.len(), 2, "just the two requests"));

        // I review #1 (my doing: silent); #2 goes back to draft; #3, which I
        // had approved, merges.
        let got = fetch(cx, vec![
            reviewed(1, "COMMENTED", "aaa"),
            Card { draft: true, ..card(2) },
            merged(3),
            merged(9),
        ]);
        assert_eq!(got, ["Moved back to draft: api#2 · octo", "Merged: api#3 · octo"]);

        // #1 is closed unmerged while waiting on its author.
        let closed = Card { state: "CLOSED".into(), ..reviewed(1, "COMMENTED", "aaa") };
        let got = fetch(cx, vec![closed.clone(), Card { draft: true, ..card(2) }, merged(3), merged(9)]);
        assert_eq!(got, ["Closed without merging: api#1 · octo"]);

        // Nothing is repeated on the next poll.
        let got = fetch(cx, vec![closed.clone(), Card { draft: true, ..card(2) }, merged(3), merged(9)]);
        assert!(got.is_empty(), "{got:?}");

        // A mixed burst is one summary that says what is in it.
        let mut cards = vec![closed, card(2), merged(3), merged(9)];
        cards.extend((20..=21).map(card));
        cards.push(Card { draft: true, ..card(22) });
        board.update(cx, |b, cx| b.on_fetched(Ok(("me".into(), cards)), cx));
        board.read_with(cx, |b, _| {
            assert_eq!(b.announced.len(), 1);
            assert_eq!(b.announced[0].title, "4 pull request updates");
            assert_eq!(b.announced[0].subtitle, "1 ready for review, 2 new, 1 in draft");
        });
    }

    #[gpui::test]
    fn my_own_prs_are_marked_and_stay_quiet(cx: &mut TestAppContext) {
        let mine = Card { mine: true, requested: false, author: "me".into(), ..card(7) };
        let (board, cx) = open(cx, vec![card(1), mine.clone()]);
        board.read_with(cx, |b, _| {
            assert_eq!(column_of(b, 7), Column::Inbox);
            let inbox: Vec<u64> = b.columns[Column::Inbox.index()].iter().map(|&i| b.cards[i].pr.number).collect();
            assert_eq!(inbox, vec![1, 7], "after other people's requests");
            assert_eq!(b.needs_me(), 1, "self-review is not counted as waiting on me");
            assert_eq!(b.announced.len(), 1, "nobody asked me to review my own PR");
            assert_eq!(b.unprepared(), vec!["acme/api#1".to_string()], "no tour unless I ask for one");
            assert_eq!(b.selected_key().as_deref(), Some("acme/api#1"));
        });
        assert!(cx.debug_bounds("card-7").is_some());
        // Opening it for self-review moves it on like any other card.
        board.update(cx, |b, cx| b.open_tour("acme/api#7", cx));
        board.read_with(cx, |b, _| assert_eq!(column_of(b, 7), Column::InReview));
        // A push to it is not announced either.
        board.update(cx, |b, cx| b.refresh_for_test(vec![card(1), Card { head: "bbb".into(), ..mine }], cx));
        board.read_with(cx, |b, _| assert!(b.announced.is_empty()));
    }

    #[gpui::test]
    fn fetches_media_once_per_commit_for_prs_still_in_play(cx: &mut TestAppContext) {
        let (board, cx) = open(cx, queue());
        let numbers = |wanted: Vec<(String, PrRef)>| {
            let mut n: Vec<u64> = wanted.into_iter().map(|(_, pr)| pr.number).collect();
            n.sort();
            n
        };
        // The first load already asked for the four active PRs (#5 is approved).
        board.update(cx, |b, cx| {
            assert_eq!(b.media_fetched.len(), 4);
            assert!(!b.media_fetched.iter().any(|k| k.starts_with("acme/api#5@")));
            assert!(b.media_wanted().is_empty(), "not asked for again on the next poll");

            // A push means the description may have new screenshots.
            let mut next = queue();
            next[0].head = "bbb".into();
            b.cards = next;
            assert_eq!(numbers(b.media_wanted()), vec![1]);

            b.set_media_count("acme/api#1", (2, 1), cx);
            b.set_media_count("acme/api#2", (0, 0), cx);
        });
        cx.run_until_parked();
        board.read_with(cx, |b, _| assert_eq!(b.media_counts["acme/api#1"], (2, 1)));
    }
}
