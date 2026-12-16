//! The tour window: stops on the left, the current stop's narrative and
//! diff in the middle, ticket/docs/Slack context on the right. Questions,
//! suggested comments and drafts all render inline under the line they are
//! about.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::Arc,
};

use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Context, Div, ElementId, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    KeyDownEvent, Pixels, Rgba, ScrollHandle, SharedString, Stateful, Task, Window, canvas, div, img,
    point, prelude::*, px, size,
};
use smol::channel;

use crate::theme::sz;
use crate::{
    claude::{self, Event, Request, Session},
    diff::{Diff, DiffLine, LineKind, Side},
    discussion::{self, Discussion},
    explain::{self, Explainer},
    github::{self, Pr, PrRef, ReviewComment, Verdict},
    highlight::{self, Span},
    input::{InputEvent, TextInput},
    md,
    media::{self, Kind, Media},
    stack::Stack,
    stackcheck,
    theme,
    tour::{self, QuestionContext, Stop, Suggestion, Tour},
};

pub struct Args {
    pub pr: PrRef,
    pub repo: Option<PathBuf>,
    pub model: Option<String>,
    pub refresh: bool,
    pub no_ai: bool,
}

enum Phase {
    LoadingPr,
    PrFailed(String),
    Building,
    Ready,
    /// The diff is shown in file order; the tour could not be built.
    TourFailed(String),
}

/// What a question, suggestion or draft is attached to.
#[derive(Clone, Debug, PartialEq)]
enum Anchor {
    Overview,
    Stop(usize),
    Line { path: String, side: Side, line: u32 },
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Ask,
    Comment,
}

struct Composer {
    anchor: Anchor,
    mode: Mode,
    /// Set when this is a follow-up in an existing thread.
    thread: Option<usize>,
    /// Set when the editor is changing an existing comment rather than
    /// writing a new one. It then renders inside that comment's card.
    edit: Option<EditTarget>,
    /// Set when this is a reply in a GitHub review thread (by thread id).
    /// Sending it posts to GitHub straight away.
    reply: Option<String>,
    /// Set when a question to Claude is about a GitHub thread (by thread id).
    about: Option<String>,
}

#[derive(Clone, PartialEq)]
enum EditTarget {
    /// One of Claude's suggestions, by key. Saving adds it to the review.
    Suggestion(String),
    /// A pending comment, by index into `drafts`.
    Draft(usize),
    /// The review's own comment, sent with the verdict.
    Summary,
}

struct Turn {
    question: String,
    answer: String,
}

struct Thread {
    anchor: Anchor,
    turns: Vec<Turn>,
    session: Option<String>,
    busy: bool,
    activity: Option<String>,
    _task: Option<Task<()>>,
}

struct Draft {
    anchor: Anchor,
    body: String,
    /// Key of the suggestion this came from, if any.
    suggestion: Option<String>,
}

enum Explain {
    None,
    /// Claude is writing it; the latest thing it said it was doing.
    Building(String),
    /// The explainer and, per section, its rendered diagram (path, width, height in points).
    Ready(Rc<Explainer>, Vec<Option<(PathBuf, f32, f32)>>),
    Failed(String),
}

/// Something sent to GitHub about one review thread.
#[derive(Clone, Debug, PartialEq)]
enum Outgoing {
    Reply { thread: String, body: String },
    Resolve { thread: String, resolved: bool },
}

enum Submit {
    Idle,
    Confirm,
    Posting,
    Posted(String),
    Failed(String),
}

pub struct TourApp {
    pr_ref: PrRef,
    cwd: PathBuf,
    has_checkout: bool,
    model: Option<String>,
    refresh: bool,
    no_ai: bool,

    pr: Option<Pr>,
    /// The stack this PR belongs to, if any.
    stack: Option<Stack>,
    /// The PR is my own: this is a self-review, and GitHub only lets me comment.
    own: bool,
    /// Screenshots and videos from the PR description, ticket and docs.
    media: Vec<Media>,
    /// Index into `media` of the image shown full-size, if any.
    lightbox: Option<usize>,
    /// Set when the author has pushed since this tour was built: the new
    /// head commit.
    superseded: Option<String>,
    /// Whether the tour on screen was built with the stack as context.
    stack_aware: bool,
    diff: Arc<Diff>,
    tour: Tour,
    phase: Phase,
    activity: Vec<String>,
    session: Option<String>,

    /// 0 is the overview; `n` is `tour.stops[n - 1]`.
    current: usize,
    visited: HashSet<usize>,
    threads: Vec<Thread>,
    /// The PR's discussion on GitHub: review threads and the conversation.
    discussion: Discussion,
    /// Where each GitHub thread is shown; parallel to `discussion.threads`.
    thread_homes: Vec<Anchor>,
    discussion_error: Option<String>,
    /// Resolved threads I have opened up to read.
    unfolded: HashSet<String>,
    /// Threads with a reply or a resolve on its way to GitHub.
    sending: HashSet<String>,
    thread_errors: HashMap<String, String>,
    /// What would have been sent to GitHub, in tests.
    #[cfg(test)]
    outbox: Vec<Outgoing>,
    drafts: Vec<Draft>,
    /// The review's overall comment, as in GitHub's submit box.
    summary: String,
    /// The product explainer (experimental), built when asked for.
    explain: Explain,
    show_explainer: bool,
    explain_task: Option<Task<()>>,
    dismissed: HashSet<String>,
    composer: Option<Composer>,
    submit: Submit,
    /// What the review will say overall when submitted.
    verdict: Verdict,

    input: Entity<TextInput>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    /// Where each hunk on screen was laid out this frame (path, header,
    /// bounds), so the file being scrolled through can stay pinned on top.
    hunk_bounds: Rc<std::cell::RefCell<Vec<(String, String, Bounds<Pixels>)>>>,
    /// The file currently pinned at the top of the diff, if any.
    pinned_file: Rc<std::cell::RefCell<Option<String>>>,
    spans: HashMap<String, Rc<Vec<Vec<Span>>>>,
    /// Extra lines of the file shown (above, below) each hunk, by hunk id.
    expanded: HashMap<String, (u32, u32)>,
    /// Whole files as of the head commit, loaded when a hunk is expanded.
    sources: HashMap<String, Source>,
    tour_task: Option<Task<()>>,
}

/// How many more lines each click on an expand bar shows.
const EXPAND_STEP: u32 = 20;

enum Source {
    Loading,
    Ready(Rc<SourceFile>),
    Failed(String),
}

struct SourceFile {
    lines: Vec<String>,
    spans: Vec<Vec<Span>>,
}

impl SourceFile {
    fn new(path: &str, text: &str) -> SourceFile {
        SourceFile {
            lines: text.lines().map(|l| l.trim_end_matches('\r').to_string()).collect(),
            spans: highlight::language_for(path)
                .map(|lang| highlight::highlight_text(lang, text))
                .unwrap_or_default(),
        }
    }
}

fn suggestion_key(s: &Suggestion) -> String {
    format!("{}|{}|{}|{}", s.path, s.side, s.line, s.body.len())
}

fn severity_color(severity: &str) -> Rgba {
    match severity {
        "blocking" => theme::red(),
        "question" => theme::accent(),
        "nit" => theme::muted(),
        _ => theme::yellow(),
    }
}

fn status_color(status: &str) -> Rgba {
    match status {
        "met" => theme::green(),
        "partial" => theme::yellow(),
        "missing" => theme::red(),
        _ => theme::muted(),
    }
}

pub(crate) fn pill(label: impl Into<SharedString>, color: Rgba) -> Div {
    div()
        .flex_none()
        .px_1p5()
        .rounded_sm()
        .border_1()
        .border_color(color)
        .text_color(color)
        .text_size(sz(10.5))
        .child(label.into())
}

pub(crate) fn button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .px_2()
        .py_0p5()
        .rounded_md()
        .border_1()
        .border_color(theme::border())
        .bg(theme::bg_raised())
        .text_size(sz(11.5))
        .text_color(theme::fg_dim())
        .cursor_pointer()
        .hover(|s| s.bg(theme::bg_hover()).text_color(theme::fg()))
        .child(label.into())
}

fn section_label(label: &'static str) -> Div {
    div()
        .text_size(sz(10.5))
        .font_weight(FontWeight::BOLD)
        .text_color(theme::muted())
        .child(label)
}

fn card(accent: Rgba) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1p5()
        .p_2()
        .rounded_md()
        .bg(theme::bg_raised())
        .border_1()
        .border_color(theme::border())
        .border_l_2()
        .border_color(accent)
}

/// Things the review board wants to hear about from a tour window.
pub enum TourEvent {
    /// Leave the tour and show the board.
    Back,
    ReviewPosted,
    /// Show another PR's tour (a neighbour in the stack).
    OpenPr { pr: PrRef, head: String },
    /// What Claude is doing while the tour is being built.
    Progress(String),
    /// The tour finished building (or loaded from cache), or gave up.
    Settled { ok: bool },
}

impl EventEmitter<TourEvent> for TourApp {}

/// Where Claude runs for this PR, and whether that is a checkout of the repo.
/// Claude Code sessions are keyed by working directory, so every run for a
/// PR must use the same one for fork/resume to work.
pub fn working_dir(pr: &PrRef, repo: Option<PathBuf>) -> (PathBuf, bool) {
    let here = std::env::current_dir().unwrap_or_default();
    match repo
        .or_else(|| github::checkout_for(pr, &here))
        .or_else(|| github::configured_checkout(pr))
    {
        Some(checkout) => (checkout, true),
        None => (
            tour::cache_dir().join("work").join(format!("{}-{}", pr.owner, pr.repo)),
            false,
        ),
    }
}

impl TourApp {
    pub fn new(args: Args, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (cwd, has_checkout) = working_dir(&args.pr, args.repo.clone());

        // Stack-wide reports are shared state; redraw when one changes.
        cx.default_global::<stackcheck::Checks>();
        cx.observe_global::<stackcheck::Checks>(|_, cx| cx.notify()).detach();
        let input = cx.new(TextInput::new);
        cx.subscribe_in(&input, window, Self::on_input).detach();
        // Not focused here: a tour can be built in the background while the
        // board is on screen. Whoever shows it gives it focus.
        let focus = cx.focus_handle();

        TourApp {
            pr_ref: args.pr,
            cwd,
            has_checkout,
            model: args.model,
            refresh: args.refresh,
            no_ai: args.no_ai,
            pr: None,
            stack: None,
            own: false,
            stack_aware: false,
            superseded: None,
            media: Vec::new(),
            lightbox: None,
            diff: Arc::new(Diff::default()),
            tour: Tour::default(),
            phase: Phase::LoadingPr,
            activity: Vec::new(),
            session: None,
            current: 0,
            visited: HashSet::new(),
            threads: Vec::new(),
            discussion: Discussion::default(),
            thread_homes: Vec::new(),
            discussion_error: None,
            unfolded: HashSet::new(),
            sending: HashSet::new(),
            thread_errors: HashMap::new(),
            #[cfg(test)]
            outbox: Vec::new(),
            drafts: Vec::new(),
            summary: String::new(),
            explain: Explain::None,
            show_explainer: false,
            explain_task: None,
            dismissed: HashSet::new(),
            composer: None,
            submit: Submit::Idle,
            verdict: Verdict::Comment,
            input,
            focus,
            scroll: ScrollHandle::new(),
            hunk_bounds: Default::default(),
            pinned_file: Default::default(),
            spans: HashMap::new(),
            expanded: HashMap::new(),
            sources: HashMap::new(),
            tour_task: None,
        }
    }

    // ── Loading and building ────────────────────────────────────────────────

    pub fn load(&mut self, cx: &mut Context<Self>) {
        let pr_ref = self.pr_ref.clone();
        let checkout = self.has_checkout.then(|| self.cwd.clone());
        let fetch = cx.background_executor().spawn(async move {
            let loaded = github::fetch_pr(&pr_ref);
            if let (Ok(_), Some(checkout)) = (&loaded, &checkout) {
                github::fetch_head(checkout, &pr_ref);
            }
            // Known before the tour is built, so Claude can be told about it.
            let stack = loaded.is_ok().then(|| crate::stack::stack_for(&pr_ref)).flatten();
            let own = match &loaded {
                Ok((pr, _)) => github::viewer().is_some_and(|me| me == pr.author.login),
                Err(_) => false,
            };
            let discussion = loaded.is_ok().then(|| discussion::fetch(&pr_ref));
            (loaded, stack, own, discussion)
        });
        // Screenshots and videos load on their own, so they never hold up the diff.
        let pr_ref = self.pr_ref.clone();
        let fetch_media = cx
            .background_executor()
            .spawn(async move { media::fetch_pr_media(&pr_ref) });
        cx.spawn(async move |this, cx| {
            let found = fetch_media.await;
            this.update(cx, |this, cx| this.add_media(found, cx)).ok();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let (result, stack, own, discussion) = fetch.await;
            this.update(cx, |this, cx| {
                this.stack = stack;
                this.own = own;
                if let Some(discussion) = discussion {
                    this.set_discussion(discussion, cx);
                }
                this.on_pr_loaded(result, cx)
            })
            .ok();
        })
        .detach();
    }

    pub(crate) fn on_pr_loaded(&mut self, result: anyhow::Result<(Pr, String)>, cx: &mut Context<Self>) {
        let (pr, diff_text) = match result {
            Ok(v) => v,
            Err(err) => {
                self.phase = Phase::PrFailed(format!("{err:#}"));
                cx.emit(TourEvent::Settled { ok: false });
                cx.notify();
                return;
            }
        };
        self.diff = Arc::new(crate::diff::parse(&diff_text));
        self.tour = Tour::fallback(&self.diff);
        self.place_threads();

        let cached = (!self.refresh)
            .then(|| tour::load_cached(&self.pr_ref, &pr.head_ref_oid, &self.diff))
            .flatten();
        self.pr = Some(pr);
        self.load_cached_explainer(cx);
        if let Some(cached) = cached {
            self.tour = cached.tour.reconcile(&self.diff);
            self.place_threads();
            self.fetch_context_media(cx);
            self.session = Some(cached.session_id).filter(|s| !s.is_empty());
            self.stack_aware = cached.stack_aware;
            // Questions fork that session, so they must run where it lives.
            if let Some(cwd) = cached.cwd.filter(|dir| dir.is_dir()) {
                self.cwd = cwd;
            }
            self.phase = Phase::Ready;
            cx.emit(TourEvent::Settled { ok: true });
        } else if self.no_ai {
            self.phase = Phase::TourFailed("AI disabled (--no-ai); showing files in order.".into());
            cx.emit(TourEvent::Settled { ok: false });
        } else {
            self.start_tour(cx);
        }
        cx.notify();
    }

    fn start_tour(&mut self, cx: &mut Context<Self>) {
        let Some(pr) = &self.pr else { return };
        self.phase = Phase::Building;
        self.activity.clear();
        let request = Request {
            prompt: tour::build_prompt(
                &self.pr_ref,
                pr,
                &self.diff,
                self.has_checkout,
                self.stack.as_ref().and_then(|s| s.describe(&self.pr_ref)).as_deref(),
            ) + &self.discussion.prompt_section(),
            cwd: self.cwd.clone(),
            model: self.model.clone(),
            session: Session::New,
            schema: Some(tour::schema()),
        };
        let (tx, rx) = channel::unbounded();
        let run = cx.background_executor().spawn(claude::run(request, tx));
        self.tour_task = Some(cx.spawn(async move |this, cx| {
            let _run = run; // dropping the task kills the claude process
            while let Ok(event) = rx.recv().await {
                if this.update(cx, |this, cx| this.on_tour_event(event, cx)).is_err() {
                    break;
                }
            }
        }));
    }

    fn on_tour_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Started | Event::Text(_) => {}
            Event::Activity(note) => {
                cx.emit(TourEvent::Progress(note.clone()));
                self.activity.push(note);
            }
            Event::Done { text, structured, session_id } => {
                let parsed = structured
                    .map(serde_json::from_value::<Tour>)
                    .unwrap_or_else(|| serde_json::from_str::<Tour>(&text));
                match parsed {
                    Ok(tour) => {
                        let tour = tour.reconcile(&self.diff);
                        if let Some(pr) = &self.pr {
                            tour::save_cached(
                                &self.pr_ref,
                                &pr.head_ref_oid,
                                &tour::Cached {
                                    tour: tour.clone(),
                                    session_id: session_id.clone(),
                                    cwd: Some(self.cwd.clone()),
                                    stack_aware: self.stack_position().is_some(),
                                    diff: Some(self.diff.fingerprint.clone()),
                                },
                            );
                        }
                        self.install_tour(tour);
                        self.fetch_context_media(cx);
                        self.stack_aware = self.stack_position().is_some();
                        self.session = Some(session_id);
                        self.phase = Phase::Ready;
                    }
                    Err(err) => {
                        self.phase = Phase::TourFailed(format!("Claude's tour was not valid: {err}"));
                    }
                }
            }
            Event::Failed(err) => self.phase = Phase::TourFailed(err),
        }
        match self.phase {
            Phase::Ready => cx.emit(TourEvent::Settled { ok: true }),
            Phase::TourFailed(_) => cx.emit(TourEvent::Settled { ok: false }),
            _ => {}
        }
        cx.notify();
    }

    /// Swap the file-order placeholder for the real tour. Stop indices change,
    /// so anything attached to a placeholder stop moves to the overview; line
    /// anchors are positions in the diff and stay valid.
    fn install_tour(&mut self, tour: Tour) {
        let rehome = |a: &mut Anchor| {
            if matches!(a, Anchor::Stop(_)) {
                *a = Anchor::Overview;
            }
        };
        self.threads.iter_mut().for_each(|t| rehome(&mut t.anchor));
        self.drafts.iter_mut().for_each(|d| rehome(&mut d.anchor));
        if let Some(c) = &mut self.composer {
            rehome(&mut c.anchor);
        }
        self.tour = tour;
        self.place_threads();
        self.current = 0;
        self.visited.clear();
        self.scroll.set_offset(point(px(0.), px(0.)));
    }

    // ── Navigation ──────────────────────────────────────────────────────────

    fn go(&mut self, to: usize, cx: &mut Context<Self>) {
        if self.show_explainer && to == self.current {
            // Leaving the explainer for the page it was opened from.
            self.show_explainer = false;
            self.scroll.set_offset(point(px(0.), px(0.)));
            cx.notify();
            return;
        }
        if to > self.tour.stops.len() || to == self.current {
            return;
        }
        self.visited.insert(self.current);
        self.show_explainer = false;
        self.current = to;
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn set_stack(&mut self, stack: Option<Stack>) {
        self.stack = stack;
    }

    /// Add downloaded media to the panel, skipping anything already there.
    pub(crate) fn add_media(&mut self, found: Vec<Media>, cx: &mut Context<Self>) {
        for item in found {
            let same = |m: &Media| m.url.split('?').next() == item.url.split('?').next();
            if !self.media.iter().any(same) {
                self.media.push(item);
            }
        }
        cx.notify();
    }

    /// Download what Claude found attached to the ticket and docs. Signed
    /// links can expire quickly, so this runs as soon as the tour lands.
    fn fetch_context_media(&mut self, cx: &mut Context<Self>) {
        let wanted: Vec<(Kind, String, String, String)> = self
            .tour
            .context
            .media
            .iter()
            .filter(|m| m.url.starts_with("http"))
            .map(|m| {
                let kind = if m.kind == "video" { Kind::Video } else { Kind::Image };
                (kind, m.url.clone(), m.caption.clone(), m.source.clone())
            })
            .collect();
        if wanted.is_empty() {
            return;
        }
        let fetch = cx.background_executor().spawn(async move {
            wanted
                .into_iter()
                .map(|(kind, url, caption, source)| media::resolve(kind, url, caption, source))
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let found = fetch.await;
            this.update(cx, |this, cx| this.add_media(found, cx)).ok();
        })
        .detach();
    }

    /// Images that can be shown full-size, as indices into `media`.
    fn viewable(&self) -> Vec<usize> {
        (0..self.media.len())
            .filter(|&i| self.media[i].kind == Kind::Image && self.media[i].file.is_some())
            .collect()
    }

    /// Step the full-size view to the next or previous image.
    fn step_lightbox(&mut self, step: isize, cx: &mut Context<Self>) {
        let images = self.viewable();
        let Some(at) = self.lightbox.and_then(|i| images.iter().position(|&v| v == i)) else { return };
        let next = (at as isize + step).rem_euclid(images.len() as isize) as usize;
        self.lightbox = Some(images[next]);
        cx.notify();
    }

    fn render_media(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.media.is_empty() {
            return None;
        }
        let mut section = div().flex().flex_col().gap_2().child(section_label("SCREENSHOTS AND VIDEO"));
        for (i, item) in self.media.iter().enumerate() {
            let caption = if item.caption.is_empty() {
                match item.kind {
                    Kind::Image => "Screenshot".to_string(),
                    Kind::Video => "Video".to_string(),
                }
            } else {
                item.caption.clone()
            };
            let shown = match item.kind {
                Kind::Image => item.file.clone(),
                Kind::Video => item.poster.clone(),
            };
            let frame = div()
                .id(("media", i))
                .debug_selector(move || format!("media-{i}"))
                .flex()
                .flex_col()
                .gap_1()
                .p_1p5()
                .rounded_md()
                .bg(theme::bg_raised())
                .border_1()
                .border_color(theme::border())
                .cursor_pointer()
                .hover(|s| s.border_color(theme::accent()));
            let frame = match (item.kind, &item.file) {
                // An image opens full-size inside the app.
                (Kind::Image, Some(_)) => frame.on_click(cx.listener(move |this, _, _, cx| {
                    this.lightbox = Some(i);
                    cx.notify();
                })),
                // gpui cannot play video; hand it to the system player.
                (Kind::Video, Some(file)) => {
                    let file = file.to_string_lossy().into_owned();
                    frame.on_click(move |_, _, _| media::open_externally(&file))
                }
                // Not downloadable (needs a sign-in): open it where it lives.
                (_, None) => {
                    let url = item.url.clone();
                    frame.on_click(move |_, _, cx| cx.open_url(&url))
                }
            };
            section = section.child(
                frame
                    .children(shown.map(|path| {
                        // An absolute width, so gpui derives the height from
                        // the picture's own proportions.
                        img(path).w(sz(298.)).rounded_sm()
                    }))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_1p5()
                            .child(div().flex_none().text_color(theme::accent()).child(match (item.kind, &item.file) {
                                (Kind::Video, Some(_)) => "▶ play",
                                (Kind::Video, None) => "▶ open",
                                (Kind::Image, Some(_)) => "⤢",
                                (Kind::Image, None) => "↗ open",
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().text_color(theme::fg()).child(caption))
                                    .child(div().text_size(sz(10.5)).text_color(theme::muted()).child(
                                        if item.file.is_some() {
                                            item.source.clone()
                                        } else {
                                            format!("{} · could not be downloaded; opens in the browser", item.source)
                                        },
                                    )),
                            ),
                    ),
            );
        }
        Some(section)
    }

    /// The image being looked at, over the whole window.
    fn render_lightbox(&self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let item = self.media.get(self.lightbox?)?;
        let path = item.file.clone()?;
        let images = self.viewable();
        let at = images.iter().position(|&v| Some(v) == self.lightbox).unwrap_or(0);
        Some(
            div()
                .id("lightbox")
                .debug_selector(|| "lightbox".into())
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .flex_col()
                .gap_2()
                .p_6()
                .bg(gpui::rgba(0x000000e6))
                // Nothing underneath should react while it is open.
                .occlude()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.lightbox = None;
                    cx.notify();
                }))
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::BOLD).child(
                            if item.caption.is_empty() { "Screenshot".to_string() } else { item.caption.clone() },
                        ))
                        .child(div().flex_none().text_color(theme::muted()).child(item.source.clone()))
                        .child(div().flex_none().text_size(sz(11.5)).text_color(theme::muted()).child(format!(
                            "{} of {}   ← →  previous / next   esc  close",
                            at + 1,
                            images.len()
                        ))),
                )
                .child(
                    div().flex_1().min_h_0().child(
                        img(path).size_full().object_fit(gpui::ObjectFit::Contain),
                    ),
                ),
        )
    }

    /// The author pushed; this tour describes code that has been replaced.
    pub fn set_superseded(&mut self, head: String, cx: &mut Context<Self>) {
        if self.pr.as_ref().is_some_and(|pr| pr.head_ref_oid == head) {
            return;
        }
        self.superseded = Some(head);
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn superseded(&self) -> Option<&str> {
        self.superseded.as_deref()
    }

    fn render_superseded(&self, cx: &mut Context<Self>) -> Option<Div> {
        let head = self.superseded.clone()?;
        let pr = self.pr_ref.clone();
        let pending = self.drafts.len();
        Some(
            card(theme::orange())
                .child(div().text_color(theme::orange()).font_weight(FontWeight::BOLD).child(
                    "The author pushed new commits. This tour is for the previous version of the code.",
                ))
                .child(div().text_color(theme::fg_dim()).child(if pending > 0 {
                    format!(
                        "A tour of the new code is being prepared. Your {pending} pending comment{} stay here: \
                         submit them from this tour, or re-check them against the new code first.",
                        if pending == 1 { "" } else { "s" }
                    )
                } else {
                    "A tour of the new code is being prepared.".to_string()
                }))
                .child(div().flex().child(
                    button("open-updated", "Open the updated tour →")
                        .debug_selector(|| "open-updated".into())
                        .border_color(theme::orange())
                        .text_color(theme::orange())
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.emit(TourEvent::OpenPr { pr: pr.clone(), head: head.clone() })
                        })),
                )),
        )
    }

    /// Requirements judged over every PR in the stack, with the PRs that
    /// deliver each one. Produced on request by one Claude run.
    fn render_stack_requirements(&self, cx: &mut Context<Self>) -> Option<Div> {
        let (stack, _) = self.stack_position()?;
        let stack = stack.clone();
        let total = stack.len();
        let label = section_label("REQUIREMENTS ACROSS THE WHOLE STACK");
        let run_button = |id: &'static str, text: String, cx: &mut Context<Self>| {
            let stack = stack.clone();
            button(id, text)
                .debug_selector(move || id.into())
                .on_click(cx.listener(move |_, _, _, cx| stackcheck::run(&stack, cx)))
        };
        let section = div().flex().flex_col().gap_1p5();
        Some(match stackcheck::state(&stack, cx) {
            None => section.child(label).child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(run_button("stack-check", format!("Check requirements across all {total} PRs"), cx))
                    .child(div().flex_1().min_w_0().text_size(sz(11.5)).text_color(theme::muted()).child(
                        "One Claude run over every PR in the stack, including ones not assigned to you. \
                         It shows which PR delivers each requirement and what no PR delivers.",
                    )),
            ),
            Some(stackcheck::State::Running(activity)) => section.child(label).child(
                card(theme::yellow())
                    .child(div().text_color(theme::yellow()).child(format!(
                        "Checking requirements across all {total} PRs…"
                    )))
                    .child(div().truncate().font_family(theme::MONO_FONT).text_size(sz(11.5)).text_color(theme::muted()).child(activity)),
            ),
            Some(stackcheck::State::Failed(err)) => section.child(label).child(
                card(theme::red())
                    .child(div().text_color(theme::red()).child(format!("The stack check failed: {err}")))
                    .child(div().flex().child(run_button("stack-check", "Try again".into(), cx))),
            ),
            Some(stackcheck::State::Ready(report)) => {
                let (met, partial, missing, unclear) = report.counts();
                let mut section = section
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(label)
                            .child(pill(format!("{met} met"), theme::green()))
                            .when(partial > 0, |d| d.child(pill(format!("{partial} partial"), theme::yellow())))
                            .when(missing > 0, |d| d.child(pill(format!("{missing} missing"), theme::red())))
                            .when(unclear > 0, |d| d.child(pill(format!("{unclear} unclear"), theme::muted())))
                            .child(div().flex_1())
                            .child(run_button("stack-recheck", "Check again".into(), cx)),
                    )
                    .when(!report.summary.trim().is_empty(), |d| {
                        d.child(md::render(&report.summary).text_color(theme::fg_dim()))
                    });
                for (row, requirement) in report.requirements.iter().enumerate() {
                    let note = [requirement.source.as_str(), requirement.evidence.as_str()]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ");
                    // Each PR that delivers the requirement, as a link to its tour.
                    let chips: Vec<Stateful<Div>> = requirement
                        .prs
                        .iter()
                        .filter_map(|n| stack.members.iter().position(|m| m.pr.number == *n))
                        .map(|at| {
                            let member = stack.members[at].clone();
                            let here = member.pr == self.pr_ref;
                            let (pr, head) = (member.pr.clone(), member.head.clone());
                            let number = member.pr.number;
                            div()
                                .id(("req-pr", row * 100 + at))
                                .debug_selector(move || format!("req-{row}-pr-{number}"))
                                .flex_none()
                                .px_1p5()
                                .rounded_sm()
                                .border_1()
                                .text_size(sz(10.5))
                                .border_color(if here { theme::violet() } else { theme::border() })
                                .text_color(if here {
                                    theme::violet()
                                } else if member.mine() {
                                    theme::fg_dim()
                                } else {
                                    theme::faint()
                                })
                                .child(format!(
                                    "{}/{total} #{number}{}",
                                    at + 1,
                                    if here { " this PR" } else if member.mine() { "" } else { " not yours" }
                                ))
                                .when(!here, |d| {
                                    d.cursor_pointer()
                                        .hover(|s| s.bg(theme::bg_hover()))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            cx.emit(TourEvent::OpenPr { pr: pr.clone(), head: head.clone() })
                                        }))
                                })
                        })
                        .collect();
                    section = section.child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(div().w(sz(58.)).flex_none().child(pill(requirement.status.clone(), status_color(&requirement.status))))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .child(md::text(&requirement.text))
                                    .when(!note.is_empty(), |d| {
                                        d.child(div().text_size(sz(11.5)).text_color(theme::muted()).child(md::text(&note)))
                                    })
                                    .child(div().flex().flex_wrap().gap_1().children(chips).when(
                                        requirement.prs.is_empty(),
                                        |d| d.child(div().text_size(sz(10.5)).text_color(theme::red()).child("in no PR in the stack")),
                                    )),
                            ),
                    );
                }
                section.children(report.gaps.iter().map(|gap| {
                    div().text_size(sz(11.5)).text_color(theme::muted()).child(md::text(gap))
                }))
            }
        })
    }

    /// This PR's index in its stack.
    fn stack_position(&self) -> Option<(&Stack, usize)> {
        let stack = self.stack.as_ref()?;
        Some((stack, stack.position(&self.pr_ref)?))
    }

    /// Go to the PR below (`-1`) or above (`1`) this one in the stack.
    fn open_in_stack(&mut self, step: isize, cx: &mut Context<Self>) {
        let Some((stack, at)) = self.stack_position() else { return };
        let Some(member) = at.checked_add_signed(step).and_then(|i| stack.members.get(i)) else { return };
        cx.emit(TourEvent::OpenPr { pr: member.pr.clone(), head: member.head.clone() });
    }

    fn current_stop(&self) -> Option<&Stop> {
        self.current.checked_sub(1).and_then(|i| self.tour.stops.get(i))
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.input.focus_handle(cx).is_focused(window) {
            return;
        }
        let m = &event.keystroke.modifiers;
        if m.platform || m.control || m.alt {
            return;
        }
        // While a screenshot is open, keys belong to it.
        if self.lightbox.is_some() {
            match event.keystroke.key.as_str() {
                "escape" | "q" | "enter" | "space" => {
                    self.lightbox = None;
                    cx.notify();
                }
                "right" | "l" | "j" => self.step_lightbox(1, cx),
                "left" | "h" | "k" => self.step_lightbox(-1, cx),
                _ => {}
            }
            cx.stop_propagation();
            return;
        }
        match event.keystroke.key.as_str() {
            "j" | "n" | "right" => self.go(self.current + 1, cx),
            "k" | "p" | "left" => self.go(self.current.saturating_sub(1), cx),
            "o" => self.go(0, cx),
            "r" => self.refresh_discussion(cx),
            "e" => self.toggle_explainer(cx),
            "q" | "escape" => cx.emit(TourEvent::Back),
            "[" => self.open_in_stack(-1, cx),
            "]" => self.open_in_stack(1, cx),
            // Nothing to ask about until the PR is on screen.
            "a" if self.pr.is_none() => return,
            "a" => {
                let anchor = match self.current {
                    0 => Anchor::Overview,
                    n => Anchor::Stop(n - 1),
                };
                self.open_composer(anchor, Mode::Ask, None, window, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    // ── Asking and commenting ───────────────────────────────────────────────

    fn placeholder(mode: Mode, follow_up: bool) -> &'static str {
        match (mode, follow_up) {
            (Mode::Ask, false) => "Ask Claude about this…  (tab: write a comment instead)",
            (Mode::Ask, true) => "Follow up…",
            (Mode::Comment, _) => "Write a review comment…  (tab: ask Claude instead)",
        }
    }

    fn open_composer(
        &mut self,
        anchor: Anchor,
        mode: Mode,
        thread: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composer = Some(Composer { anchor, mode, thread, edit: None, reply: None, about: None });
        self.input.update(cx, |input, cx| {
            input.placeholder = Self::placeholder(mode, thread.is_some()).into();
            input.set_text("", cx);
        });
        window.focus(&self.input.focus_handle(cx));
        cx.notify();
    }

    /// Open the editor on an existing comment, prefilled with its text.
    fn open_editor(
        &mut self,
        target: EditTarget,
        anchor: Anchor,
        body: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.composer = Some(Composer {
            anchor,
            mode: Mode::Comment,
            thread: None,
            edit: Some(target),
            reply: None,
            about: None,
        });
        self.input.update(cx, |input, cx| {
            input.placeholder = "Edit the comment…".into();
            input.set_text(body, cx);
        });
        window.focus(&self.input.focus_handle(cx));
        cx.notify();
    }

    fn editing(&self, target: &EditTarget) -> bool {
        self.composer.as_ref().is_some_and(|c| c.edit.as_ref() == Some(target))
    }

    fn remove_draft(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if ix < self.drafts.len() {
            self.drafts.remove(ix);
            // Draft indices shift, so an open draft editor no longer points
            // at the right comment.
            if self.composer.as_ref().is_some_and(|c| matches!(c.edit, Some(EditTarget::Draft(_)))) {
                self.close_composer(window, cx);
            }
        }
        cx.notify();
    }

    fn close_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.composer = None;
        window.focus(&self.focus);
        cx.notify();
    }

    fn on_input(
        &mut self,
        _: &Entity<TextInput>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Cancel => self.close_composer(window, cx),
            InputEvent::ToggleMode => {
                if let Some(c) = &mut self.composer {
                    if c.thread.is_none() && c.edit.is_none() && c.reply.is_none() {
                        c.mode = if c.mode == Mode::Ask { Mode::Comment } else { Mode::Ask };
                        let placeholder = Self::placeholder(c.mode, false);
                        self.input.update(cx, |i, cx| {
                            i.placeholder = placeholder.into();
                            cx.notify();
                        });
                        cx.notify();
                    }
                }
            }
            InputEvent::Submit(text) => {
                let Some(composer) = self.composer.take() else { return };
                if let Some(thread) = composer.reply {
                    self.send(Outgoing::Reply { thread, body: text.clone() }, cx);
                    self.close_composer(window, cx);
                    return;
                }
                match (composer.edit, composer.mode) {
                    (Some(EditTarget::Summary), _) => self.summary = text.trim().to_string(),
                    (Some(EditTarget::Draft(ix)), _) => {
                        if let Some(draft) = self.drafts.get_mut(ix) {
                            draft.body = text.clone();
                        }
                    }
                    // An edited suggestion goes into the review as edited.
                    (Some(EditTarget::Suggestion(key)), _) => self.drafts.push(Draft {
                        anchor: composer.anchor,
                        body: text.clone(),
                        suggestion: Some(key),
                    }),
                    (None, Mode::Ask) => {
                        self.ask(composer.anchor, composer.thread, text.clone(), composer.about, cx)
                    }
                    (None, Mode::Comment) => self.drafts.push(Draft {
                        anchor: composer.anchor,
                        body: text.clone(),
                        suggestion: None,
                    }),
                }
                self.submit = Submit::Idle;
                self.close_composer(window, cx);
            }
        }
    }

    fn line_text(&self, path: &str, side: Side, line: u32) -> Option<&str> {
        let file = self.diff.file(path)?;
        file.hunks
            .iter()
            .flat_map(|&i| &self.diff.hunks[i].lines)
            .find(|l| l.anchor() == (side, line))
            .map(|l| l.text.as_str())
    }

    fn ask(
        &mut self,
        anchor: Anchor,
        thread: Option<usize>,
        question: String,
        about: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let ix = thread.unwrap_or_else(|| {
            self.threads.push(Thread {
                anchor: anchor.clone(),
                turns: Vec::new(),
                session: None,
                busy: false,
                activity: None,
                _task: None,
            });
            self.threads.len() - 1
        });

        let stop_title = self
            .current_stop()
            .map(|s| s.title.clone())
            .unwrap_or_else(|| "Overview".into());
        let line = match &anchor {
            Anchor::Line { path, side, line } => self.line_text(path, *side, *line).map(|text| {
                (path.as_str(), *line, if *side == Side::Old { "old" } else { "new" }, text)
            }),
            _ => None,
        };
        let mut prompt =
            tour::question_prompt(&QuestionContext { stop_title: &stop_title, line }, &question);
        // Asked from a GitHub thread: Claude needs to see what was said.
        if let Some(thread) = about.and_then(|id| self.discussion.threads.iter().find(|t| t.id == id)) {
            prompt = format!(
                "This question is about a review thread on the PR on GitHub:\n\n{}\n{prompt}",
                thread.transcript()
            );
        }

        // Prefer continuing this thread; otherwise branch off the tour session,
        // which has already read the diff, ticket, docs and Slack.
        let session = match (&self.threads[ix].session, &self.session) {
            (Some(own), _) => Session::Resume(own.clone()),
            (None, Some(tour)) => Session::Fork(tour.clone()),
            (None, None) => {
                // No tour session (still building, or it failed): give the
                // question enough context to stand alone.
                let hunks: String = self
                    .current_stop()
                    .map(|s| s.hunks.clone())
                    .unwrap_or_default()
                    .iter()
                    .filter_map(|id| self.diff.hunk(id))
                    .map(|h| {
                        let body: Vec<String> = h
                            .lines
                            .iter()
                            .map(|l| {
                                let sign = match l.kind {
                                    LineKind::Add => '+',
                                    LineKind::Del => '-',
                                    LineKind::Context => ' ',
                                };
                                format!("{sign}{}", l.text)
                            })
                            .collect();
                        format!("{} {}\n{}\n", h.path, h.header, body.join("\n"))
                    })
                    .collect();
                prompt = format!(
                    "You are helping review the pull request {} (read-only session; use `gh pr view`/`gh pr diff` \
                     for more). The hunks in view:\n```diff\n{hunks}```\n\n{prompt}",
                    self.pr_ref.url()
                );
                Session::New
            }
        };

        let request = Request {
            prompt,
            cwd: self.cwd.clone(),
            model: self.model.clone(),
            session,
            schema: None,
        };
        let (tx, rx) = channel::unbounded();
        let run = cx.background_executor().spawn(claude::run(request, tx));
        let task = cx.spawn(async move |this, cx| {
            let _run = run;
            while let Ok(event) = rx.recv().await {
                if this.update(cx, |this, cx| this.on_thread_event(ix, event, cx)).is_err() {
                    break;
                }
            }
        });

        let thread = &mut self.threads[ix];
        thread.turns.push(Turn { question, answer: String::new() });
        thread.busy = true;
        thread.activity = None;
        thread._task = Some(task);
        cx.notify();
    }

    fn on_thread_event(&mut self, ix: usize, event: Event, cx: &mut Context<Self>) {
        let Some(thread) = self.threads.get_mut(ix) else { return };
        let Some(turn) = thread.turns.last_mut() else { return };
        match event {
            Event::Started => {}
            Event::Activity(note) => thread.activity = Some(note),
            Event::Text(text) => {
                thread.activity = None;
                turn.answer.push_str(&text);
            }
            Event::Done { text, session_id, .. } => {
                // The final text is authoritative: streamed text also includes
                // any narration between tool calls.
                if !text.trim().is_empty() {
                    turn.answer = text;
                }
                thread.session = Some(session_id);
                thread.busy = false;
                thread.activity = None;
            }
            Event::Failed(err) => {
                turn.answer = format!("**Could not get an answer.** {err}");
                thread.busy = false;
                thread.activity = None;
            }
        }
        cx.notify();
    }

    fn submit_review(&mut self, cx: &mut Context<Self>) {
        let Some(pr) = &self.pr else { return };
        let comments: Vec<ReviewComment> = self
            .drafts
            .iter()
            .map(|d| match &d.anchor {
                Anchor::Line { path, side, line } => ReviewComment {
                    path: path.clone(),
                    line: Some((*side, *line)),
                    body: d.body.clone(),
                },
                _ => ReviewComment { path: String::new(), line: None, body: d.body.clone() },
            })
            .collect();
        let verdict = if self.own { Verdict::Comment } else { self.verdict };
        let summary = self.summary.clone();
        if comments.is_empty() && summary.is_empty() && verdict.needs_comments() {
            return;
        }
        self.submit = Submit::Posting;
        let (pr_ref, sha) = (self.pr_ref.clone(), pr.head_ref_oid.clone());
        let post = cx
            .background_executor()
            .spawn(async move { github::submit_review(&pr_ref, &sha, verdict, &summary, &comments) });
        cx.spawn(async move |this, cx| {
            let result = post.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(url) => {
                        this.drafts.clear();
                        this.summary.clear();
                        this.submit = Submit::Posted(url);
                        // My comments are threads on the PR now.
                        this.refresh_discussion(cx);
                        cx.emit(TourEvent::ReviewPosted);
                    }
                    Err(err) => this.submit = Submit::Failed(format!("{err:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    // ── The product explainer ───────────────────────────────────────────────

    fn toggle_explainer(&mut self, cx: &mut Context<Self>) {
        if self.pr.is_none() {
            return;
        }
        self.show_explainer = !self.show_explainer;
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }

    fn load_cached_explainer(&mut self, cx: &mut Context<Self>) {
        let Some(pr) = &self.pr else { return };
        if let Some(found) = explain::load_cached(&self.pr_ref, &pr.head_ref_oid, &self.diff) {
            self.install_explainer(found, cx);
        }
    }

    /// Ask Claude for the explainer. Only ever started by hand: it is a
    /// second piece of work on top of the tour.
    fn start_explainer(&mut self, cx: &mut Context<Self>) {
        let Some(pr) = &self.pr else { return };
        if matches!(self.explain, Explain::Building(_)) {
            return;
        }
        self.explain = Explain::Building("starting Claude".into());
        let request = explain::request(
            &self.pr_ref,
            pr,
            &self.diff,
            self.cwd.clone(),
            self.has_checkout,
            self.session.clone(),
            self.model.clone(),
        );
        let (tx, rx) = channel::unbounded();
        let run = cx.background_executor().spawn(claude::run(request, tx));
        self.explain_task = Some(cx.spawn(async move |this, cx| {
            let _run = run; // dropping the task kills the claude process
            while let Ok(event) = rx.recv().await {
                if this.update(cx, |this, cx| this.on_explain_event(event, cx)).is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn on_explain_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Started | Event::Text(_) => {}
            Event::Activity(note) => self.explain = Explain::Building(note),
            Event::Done { text, structured, .. } => match explain::finish(structured, &text) {
                Ok(found) => {
                    if let Some(pr) = &self.pr {
                        explain::save_cached(&self.pr_ref, &pr.head_ref_oid, &self.diff, &found);
                    }
                    self.install_explainer(found, cx);
                }
                Err(err) => self.explain = Explain::Failed(format!("Claude's answer did not parse: {err}")),
            },
            Event::Failed(err) => self.explain = Explain::Failed(err),
        }
        cx.notify();
    }

    /// Show the explainer now and draw its diagrams in the background.
    fn install_explainer(&mut self, found: Explainer, cx: &mut Context<Self>) {
        let found = Rc::new(found);
        self.explain = Explain::Ready(found.clone(), vec![None; found.sections.len()]);
        cx.notify();
        if cfg!(test) {
            return; // no Quick Look in tests
        }
        let diagrams: Vec<_> = found.sections.iter().map(|s| s.diagram.clone()).collect();
        let draw = cx.background_executor().spawn(async move {
            diagrams
                .iter()
                .map(|diagram| {
                    let diagram = diagram.as_ref()?;
                    let png = crate::diagram::render(diagram, &explain::diagram_dir())?;
                    // Rendered at 2x: show it at the size it was drawn for.
                    let (_, (width, height)) = crate::diagram::svg(diagram);
                    Some((png, width, height))
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let drawn = draw.await;
            this.update(cx, |this, cx| {
                if let Explain::Ready(current, images) = &mut this.explain {
                    if Rc::ptr_eq(current, &found) {
                        *images = drawn;
                        cx.notify();
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn render_explainer(&self, cx: &mut Context<Self>) -> Div {
        let mut page = div().flex().flex_col().gap_4().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(section_label("PRODUCT EXPLAINER"))
                .child(pill("experimental", theme::violet()))
                .child(div().flex_1())
                .when(matches!(self.explain, Explain::Ready(..) | Explain::Failed(_)), |d| {
                    d.child(button("explain-again", "Write it again").on_click(cx.listener(|this, _, _, cx| {
                        this.start_explainer(cx)
                    })))
                }),
        );
        let (found, images) = match &self.explain {
            Explain::Ready(found, images) => (found.clone(), images),
            Explain::Building(note) => {
                return page.child(
                    card(theme::yellow())
                        .child(div().text_color(theme::yellow()).child(
                            "Claude is reading up on the parts of the product this PR touches and writing the explainer. \
                             This takes a minute or two; the tour is still there in the meantime.",
                        ))
                        .child(div().truncate().font_family(theme::MONO_FONT).text_size(sz(11.5)).text_color(theme::muted()).child(note.clone())),
                );
            }
            other => {
                if let Explain::Failed(err) = other {
                    page = page.child(card(theme::red()).child(div().text_color(theme::red()).child(err.clone())));
                }
                return page.child(
                    card(theme::violet())
                        .child(div().child(
                            "A product-level explanation of this PR: the areas of the product it touches, how they \
                             work today, what changes for the people who use them, with diagrams.",
                        ))
                        .child(div().text_size(sz(11.5)).text_color(theme::muted()).child(if self.session.is_some() {
                            "Written by Claude on request, continuing from what it learned building the tour."
                        } else {
                            "Written by Claude on request. There is no tour session to build on yet, so it starts from the diff."
                        }))
                        .child(div().flex().child(
                            button("explain", "Write the explainer")
                                .debug_selector(|| "explain".into())
                                .border_color(theme::violet())
                                .text_color(theme::violet())
                                .on_click(cx.listener(|this, _, _, cx| this.start_explainer(cx))),
                        )),
                );
            }
        };

        page = page.child(div().text_size(sz(17.)).font_weight(FontWeight::BOLD).child(md::text(&found.headline)));
        if !found.glossary.is_empty() {
            page = page.child(
                div().flex().flex_col().gap_1().child(section_label("WORDS YOU'LL SEE")).children(
                    found.glossary.iter().map(|t| {
                        div()
                            .flex()
                            .gap_2()
                            .child(div().flex_none().w(sz(170.)).font_weight(FontWeight::BOLD).text_color(theme::violet()).child(t.term.clone()))
                            .child(div().flex_1().min_w_0().text_color(theme::fg_dim()).child(md::text(&t.meaning)))
                    }),
                ),
            );
        }
        for (ix, section) in found.sections.iter().enumerate() {
            let mut block = div()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_size(sz(15.)).font_weight(FontWeight::BOLD).child(section.title.clone()))
                .child(md::render(&section.body));
            if let Some(diagram) = &section.diagram {
                let mut frame = div()
                    .id(("diagram", ix))
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .p_2()
                    .rounded_md()
                    .bg(theme::bg())
                    .border_1()
                    .border_color(theme::border())
                    .child(div().text_size(sz(11.5)).text_color(theme::muted()).child(diagram.title.clone()));
                frame = match images.get(ix).and_then(Option::as_ref) {
                    Some((path, width, _)) => {
                        let open = path.to_string_lossy().to_string();
                        frame
                            .cursor_pointer()
                            .on_click(move |_, _, _| media::open_externally(&open))
                            // An absolute width; the height follows the picture.
                            .child(img(path.clone()).w(sz(width.min(900.))))
                    }
                    // Still drawing, or it could not be drawn: the diagram in words.
                    None => frame.children(diagram.edges.iter().map(|e| {
                        let name = |id: &str| {
                            diagram.nodes.iter().find(|n| n.id == id).map(|n| n.label.clone()).unwrap_or_else(|| id.to_string())
                        };
                        div().text_size(sz(12.)).text_color(theme::fg_dim()).child(format!(
                            "{} → {}{}",
                            name(&e.from),
                            name(&e.to),
                            if e.label.is_empty() { String::new() } else { format!("  ({})", e.label) }
                        ))
                    })),
                };
                if !diagram.caption.is_empty() {
                    frame = frame.child(div().text_size(sz(12.)).text_color(theme::fg_dim()).child(diagram.caption.clone()));
                }
                block = block.child(frame);
            }
            page = page.child(block);
        }
        if !found.changes.is_empty() {
            let cell = |text: &str, color: Rgba| div().flex_1().min_w_0().text_color(color).child(md::text(text));
            let mut table = div()
                .flex()
                .flex_col()
                .rounded_md()
                .border_1()
                .border_color(theme::border())
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .px_2()
                        .py_1()
                        .bg(theme::bg_raised())
                        .text_size(sz(10.5))
                        .text_color(theme::muted())
                        .child(div().w(sz(190.)).flex_none().child("WHO / WHERE"))
                        .child(div().flex_1().child("BEFORE"))
                        .child(div().flex_1().child("AFTER")),
                );
            for change in &found.changes {
                table = table.child(
                    div()
                        .flex()
                        .gap_3()
                        .px_2()
                        .py_1p5()
                        .border_t_1()
                        .border_color(theme::border())
                        .child(div().w(sz(190.)).flex_none().font_weight(FontWeight::BOLD).child(change.area.clone()))
                        .child(cell(&change.before, theme::fg_dim()))
                        .child(cell(&change.after, theme::fg())),
                );
            }
            page = page.child(div().flex().flex_col().gap_1().child(section_label("BEFORE AND AFTER")).child(table));
        }
        let list = |label: &'static str, mark: &'static str, items: &[String]| {
            (!items.is_empty()).then(|| {
                div().flex().flex_col().gap_1().child(section_label(label)).children(items.iter().map(|item| {
                    div()
                        .flex()
                        .gap_2()
                        .child(div().flex_none().text_color(theme::violet()).child(mark))
                        .child(div().flex_1().min_w_0().child(md::text(item)))
                }))
            })
        };
        page.children(list("TRY IT", "▸", &found.try_it))
            .children(list("OPEN PRODUCT QUESTIONS", "?", &found.open_questions))
    }

    // ── The discussion on GitHub ────────────────────────────────────────────

    pub(crate) fn set_discussion(&mut self, result: anyhow::Result<Discussion>, cx: &mut Context<Self>) {
        match result {
            Ok(discussion) => {
                self.discussion = discussion;
                self.discussion_error = None;
                self.place_threads();
            }
            // Keep showing what we had.
            Err(err) => self.discussion_error = Some(format!("{err:#}")),
        }
        cx.notify();
    }

    fn refresh_discussion(&mut self, cx: &mut Context<Self>) {
        if cfg!(test) || self.pr.is_none() {
            return;
        }
        let pr_ref = self.pr_ref.clone();
        let fetch = cx.background_executor().spawn(async move { discussion::fetch(&pr_ref) });
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            this.update(cx, |this, cx| this.set_discussion(result, cx)).ok();
        })
        .detach();
    }

    /// Decide where each GitHub thread is shown: on its line when that line
    /// is in the diff, otherwise under the first stop that touches its file,
    /// otherwise on the overview.
    fn place_threads(&mut self) {
        self.thread_homes = self
            .discussion
            .threads
            .iter()
            .map(|t| {
                if let Some((side, line)) = t.line {
                    if self.line_text(&t.path, side, line).is_some() {
                        return Anchor::Line { path: t.path.clone(), side, line };
                    }
                }
                let stop = self.tour.stops.iter().position(|s| {
                    s.hunks.iter().any(|id| self.diff.hunk(id).is_some_and(|h| h.path == t.path))
                });
                stop.map(Anchor::Stop).unwrap_or(Anchor::Overview)
            })
            .collect();
    }

    /// Unresolved GitHub threads shown in a stop, for its sidebar badge.
    fn open_threads_in(&self, stop_ix: usize) -> usize {
        let Some(stop) = self.tour.stops.get(stop_ix) else { return 0 };
        self.discussion
            .threads
            .iter()
            .zip(&self.thread_homes)
            .filter(|(t, home)| {
                !t.resolved
                    && match home {
                        Anchor::Stop(ix) => *ix == stop_ix,
                        Anchor::Line { path, side, line } => stop.hunks.iter().any(|id| {
                            self.diff.hunk(id).is_some_and(|h| {
                                h.path == *path && h.lines.iter().any(|l| l.anchor() == (*side, *line))
                            })
                        }),
                        Anchor::Overview => false,
                    }
            })
            .count()
    }

    /// Send a reply or a resolve to GitHub, then re-read the discussion.
    fn send(&mut self, outgoing: Outgoing, cx: &mut Context<Self>) {
        let id = match &outgoing {
            Outgoing::Reply { thread, .. } | Outgoing::Resolve { thread, .. } => thread.clone(),
        };
        self.thread_errors.remove(&id);
        #[cfg(test)]
        {
            self.outbox.push(outgoing);
            cx.notify();
            return;
        }
        #[cfg(not(test))]
        {
            self.sending.insert(id.clone());
            let post = cx.background_executor().spawn(async move {
                match outgoing {
                    Outgoing::Reply { thread, body } => discussion::reply(&thread, &body),
                    Outgoing::Resolve { thread, resolved } => discussion::set_resolved(&thread, resolved),
                }
            });
            cx.spawn(async move |this, cx| {
                let result = post.await;
                this.update(cx, |this, cx| {
                    this.sending.remove(&id);
                    match result {
                        Ok(()) => this.refresh_discussion(cx),
                        Err(err) => {
                            this.thread_errors.insert(id, format!("{err:#}"));
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
            cx.notify();
        }
    }

    fn render_comment(c: &discussion::Comment) -> Div {
        let verdict = match c.verdict.as_deref() {
            Some("APPROVED") => Some(("approved", theme::green())),
            Some("CHANGES_REQUESTED") => Some(("requested changes", theme::red())),
            Some(_) => Some(("reviewed", theme::muted())),
            None => None,
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().font_weight(FontWeight::BOLD).text_color(theme::aqua()).child(c.author.clone()))
                    .children(verdict.map(|(label, color)| pill(label, color)))
                    .child(
                        div()
                            .text_size(sz(11.))
                            .text_color(theme::muted())
                            .child(format!("{} ago", crate::triage::age(crate::triage::now(), c.at))),
                    ),
            )
            .when(!c.body.is_empty(), |d| d.child(md::render(&c.body).text_color(theme::fg_dim())))
    }

    /// One review thread from GitHub, with its replies and what I can do to it.
    fn render_github_thread(&self, ix: usize, located: bool, cx: &mut Context<Self>) -> Div {
        let thread = &self.discussion.threads[ix];
        let id = thread.id.clone();
        let folded = thread.resolved && !self.unfolded.contains(&id);
        let home = self.thread_homes.get(ix).cloned().unwrap_or(Anchor::Overview);
        let replying = self.composer.as_ref().is_some_and(|c| c.reply.as_ref() == Some(&id));
        let sending = self.sending.contains(&id);

        let location = located.then(|| match thread.line {
            Some((_, line)) => format!("{}:{line}", thread.path),
            None => thread.path.clone(),
        });
        let mut header = div()
            .flex()
            .items_center()
            .gap_2()
            .child(pill("thread", if thread.resolved { theme::muted() } else { theme::aqua() }))
            .when(thread.resolved, |d| d.child(pill("resolved", theme::green())))
            .when(thread.outdated, |d| d.child(pill("outdated", theme::muted())))
            .children(location.map(|l| {
                div().font_family(theme::MONO_FONT).text_size(sz(11.5)).text_color(theme::muted()).child(l)
            }))
            .child(div().flex_1());
        if folded {
            let (first, id) = (&thread.comments[0], id.clone());
            let line = first.body.lines().next().unwrap_or("").to_string();
            let more = thread.comments.len() - 1;
            return card(theme::muted()).child(
                header
                    .child(
                        div().flex_1().min_w_0().truncate().text_color(theme::muted()).child(format!(
                            "{}: {line}{}",
                            first.author,
                            if more > 0 { format!("  (+{more})") } else { String::new() }
                        )),
                    )
                    .child(
                        button(("unfold", ix), "Show")
                            .debug_selector(move || format!("unfold-{ix}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.unfolded.insert(id.clone());
                                cx.notify();
                            })),
                    ),
            );
        }
        if !sending {
            if thread.can_reply {
                let (id, home) = (id.clone(), home.clone());
                header = header.child(
                    button(("reply", ix), "Reply")
                        .debug_selector(move || format!("reply-{ix}"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_composer(home.clone(), Mode::Comment, None, window, cx);
                            if let Some(c) = &mut this.composer {
                                c.reply = Some(id.clone());
                            }
                            this.input.update(cx, |input, cx| {
                                input.placeholder = "Reply on GitHub…  (posts as soon as you press enter)".into();
                                cx.notify();
                            });
                        })),
                );
            }
            if thread.can_resolve {
                let (id, resolve) = (id.clone(), !thread.resolved);
                header = header.child(
                    button(("resolve", ix), if resolve { "Resolve" } else { "Unresolve" })
                        .debug_selector(move || format!("resolve-{ix}"))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.send(Outgoing::Resolve { thread: id.clone(), resolved: resolve }, cx)
                        })),
                );
            }
            let (about, home) = (id.clone(), home.clone());
            header = header.child(
                button(("discuss-thread", ix), "Ask Claude")
                    .debug_selector(move || format!("ask-thread-{ix}"))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_composer(home.clone(), Mode::Ask, None, window, cx);
                        if let Some(c) = &mut this.composer {
                            c.about = Some(about.clone());
                        }
                    })),
            );
        }
        let url = thread.url().to_string();
        header = header.child(button(("thread-gh", ix), "GitHub ↗").on_click(move |_, _, cx| cx.open_url(&url)));

        let mut el = card(if thread.resolved { theme::muted() } else { theme::aqua() }).child(header);
        for c in &thread.comments {
            el = el.child(Self::render_comment(c));
        }
        if sending {
            el = el.child(div().text_size(sz(11.5)).text_color(theme::yellow()).child("Sending to GitHub…"));
        }
        if let Some(err) = self.thread_errors.get(&id) {
            el = el.child(
                div().text_size(sz(11.5)).text_color(theme::red()).child(format!("GitHub did not take that: {err}")),
            );
        }
        if replying {
            el = el.child(self.render_composer());
        }
        el
    }

    /// The PR-level conversation: plain comments and review summaries.
    fn render_conversation(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.discussion.conversation.is_empty()
            && self.discussion.threads.is_empty()
            && self.discussion_error.is_none()
        {
            return None;
        }
        let (open, total) = (self.discussion.unresolved(), self.discussion.threads.len());
        let mut section = div().flex().flex_col().gap_2().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(section_label("DISCUSSION ON GITHUB"))
                .child(div().text_size(sz(11.5)).text_color(theme::muted()).child(match total {
                    0 => "no review threads".to_string(),
                    _ => format!("{open} open of {total} review thread{}, shown where they apply", if total == 1 { "" } else { "s" }),
                }))
                .child(div().flex_1())
                .child(button("refresh-discussion", "Refresh  r").on_click(cx.listener(|this, _, _, cx| {
                    this.refresh_discussion(cx)
                }))),
        );
        if let Some(err) = &self.discussion_error {
            section = section.child(
                div().text_size(sz(11.5)).text_color(theme::red()).child(format!("Could not read the discussion: {err}")),
            );
        }
        for c in &self.discussion.conversation {
            let url = c.url.clone();
            let entry = card(theme::border())
                .id(gpui::SharedString::from(format!("conversation-{}", c.url)))
                .cursor_pointer()
                .on_click(move |_, _, cx| cx.open_url(&url));
            // Automation gets one quiet line; long comments are cut short.
            // Either way a click opens the whole thing on GitHub.
            let lines: Vec<&str> = c.body.lines().collect();
            section = section.child(if c.bot {
                entry.child(
                    div().truncate().text_size(sz(11.5)).text_color(theme::muted()).child(format!(
                        "{} (bot): {}",
                        c.author,
                        lines.iter().find(|l| !l.trim().is_empty() && !l.trim_start().starts_with('<')).unwrap_or(&"")
                    )),
                )
            } else if lines.len() > 14 {
                let short = discussion::Comment { body: lines[..12].join("\n"), ..c.clone() };
                entry.child(Self::render_comment(&short)).child(
                    div().text_size(sz(11.5)).text_color(theme::muted()).child(format!(
                        "… {} more lines on GitHub ↗",
                        lines.len() - 12
                    )),
                )
            } else {
                entry.child(Self::render_comment(c))
            });
        }
        Some(section)
    }

    // ── Rendering: chrome ───────────────────────────────────────────────────

    fn open_suggestions(&self, stop: &Stop) -> usize {
        stop.suggestions
            .iter()
            .filter(|s| {
                let key = suggestion_key(s);
                !self.dismissed.contains(&key)
                    && !self.drafts.iter().any(|d| d.suggestion.as_ref() == Some(&key))
            })
            .count()
    }

    fn render_topbar(&self, cx: &mut Context<Self>) -> Div {
        let title = self
            .pr
            .as_ref()
            .map(|p| p.title.clone())
            .unwrap_or_else(|| "Loading pull request…".into());
        let (status, color) = match &self.phase {
            Phase::LoadingPr => ("Fetching PR…".to_string(), theme::muted()),
            Phase::PrFailed(_) => ("Could not load PR".to_string(), theme::red()),
            Phase::Building => (
                format!(
                    "Building tour… {}",
                    self.activity.last().map(String::as_str).unwrap_or("starting Claude")
                ),
                theme::yellow(),
            ),
            Phase::Ready => ("Tour ready".to_string(), theme::green()),
            Phase::TourFailed(_) => ("File order (no tour)".to_string(), theme::orange()),
        };
        let url = self.pr_ref.url();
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
            .child(
                button("back", "← Reviews  q")
                    .debug_selector(|| "back-to-board".into())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(TourEvent::Back))),
            )
            .child(
                div()
                    .id("pr-link")
                    .flex_none()
                    .text_color(theme::accent())
                    .cursor_pointer()
                    .on_click(move |_, _, cx| cx.open_url(&url))
                    .child(format!("{}#{}", self.pr_ref.slug(), self.pr_ref.number)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::BOLD)
                    .child(title),
            )
            .children(self.stack_position().map(|(stack, at)| {
                pill(format!("stack {}/{}  [ ]", at + 1, stack.len()), theme::violet())
            }))
            .children(Some(self.discussion.unresolved()).filter(|n| *n > 0).map(|n| {
                pill(format!("{n} open thread{}", if n == 1 { "" } else { "s" }), theme::aqua())
            }))
            .children(self.pr.as_ref().map(|p| {
                div()
                    .flex_none()
                    .flex()
                    .gap_2()
                    .child(div().text_color(theme::green()).child(format!("+{}", p.additions)))
                    .child(div().text_color(theme::red()).child(format!("−{}", p.deletions)))
            }))
            .child(
                div()
                    .flex_none()
                    .max_w(sz(420.))
                    .truncate()
                    .text_size(sz(11.5))
                    .text_color(color)
                    .child(status),
            )
            .child(
                button("review-btn", format!("Review ({})", self.drafts.len()))
                    .when(!self.drafts.is_empty(), |b| {
                        b.border_color(theme::accent()).text_color(theme::accent())
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.go(0, cx))),
            )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let entry = |ix: usize, label: String, badge: Option<AnyElement>, cx: &mut Context<Self>| {
            let active = self.current == ix;
            let seen = self.visited.contains(&ix);
            div()
                .id(("stop", ix))
                .flex()
                .items_start()
                .gap_2()
                .px_2()
                .py_1p5()
                .rounded_md()
                .cursor_pointer()
                .when(active, |d| d.bg(theme::select_bg()))
                .hover(|s| s.bg(theme::bg_hover()))
                .on_click(cx.listener(move |this, _, _, cx| this.go(ix, cx)))
                .child(
                    div()
                        .flex_none()
                        .w(sz(18.))
                        .text_color(if seen { theme::green() } else { theme::muted() })
                        .child(if ix == 0 {
                            "◆".to_string()
                        } else if seen {
                            "✓".to_string()
                        } else {
                            ix.to_string()
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_color(if active { theme::fg() } else { theme::fg_dim() })
                        .child(label),
                )
                .children(badge)
        };

        let mut list = div()
            .id("sidebar")
            .flex_none()
            .w(sz(260.))
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_0p5()
            .p_2()
            .bg(theme::bg_dark())
            .border_r_1()
            .border_color(theme::border())
            .child(div().px_2().pb_1().child(section_label("TOUR")))
            .child(entry(0, "Overview".into(), None, cx))
            .child(
                div()
                    .id("explainer-entry")
                    .debug_selector(|| "explainer-entry".into())
                    .flex()
                    .items_start()
                    .gap_2()
                    .px_2()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .when(self.show_explainer, |d| d.bg(theme::select_bg()))
                    .hover(|s| s.bg(theme::bg_hover()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.show_explainer {
                            this.toggle_explainer(cx)
                        }
                    }))
                    .child(div().flex_none().w(sz(18.)).text_color(theme::violet()).child("✦"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_color(if self.show_explainer { theme::fg() } else { theme::fg_dim() })
                            .child("Product explainer"),
                    )
                    .children(match &self.explain {
                        Explain::Building(_) => Some(pill("writing…", theme::yellow())),
                        Explain::Ready(..) => None,
                        _ => Some(pill("beta", theme::violet())),
                    }),
            );
        for (i, stop) in self.tour.stops.iter().enumerate() {
            let open = self.open_suggestions(stop);
            let talk = self.open_threads_in(i);
            let badge = (open > 0 || talk > 0).then(|| {
                div()
                    .flex()
                    .gap_1()
                    .when(talk > 0, |d| d.child(pill(format!("💬 {talk}"), theme::aqua())))
                    .when(open > 0, |d| d.child(pill(open.to_string(), theme::yellow())))
                    .into_any_element()
            });
            list = list.child(entry(i + 1, stop.title.clone(), badge, cx));
        }
        list
    }

    fn render_context(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let link = |id: ElementId, title: String, url: String| {
            let has_url = !url.is_empty();
            div()
                .id(id)
                .font_weight(FontWeight::BOLD)
                .text_color(if has_url { theme::accent() } else { theme::fg() })
                .when(has_url, |d| {
                    d.cursor_pointer().on_click(move |_, _, cx| cx.open_url(&url))
                })
                .child(title)
        };
        let ctx = &self.tour.context;
        let mut panel = div()
            .id("context")
            .flex_none()
            .w(sz(330.))
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .bg(theme::bg_dark())
            .border_l_1()
            .border_color(theme::border())
            .text_size(sz(12.))
            .child(section_label("CONTEXT"))
            .children(self.render_media(cx));

        if matches!(self.phase, Phase::Building) {
            let recent = self.activity.iter().rev().take(8).rev();
            panel = panel.child(
                card(theme::yellow())
                    .child(div().text_color(theme::yellow()).child("Claude is gathering the ticket, docs and Slack…"))
                    .children(recent.map(|a| {
                        div().truncate().text_color(theme::muted()).child(a.clone())
                    })),
            );
            return panel;
        }

        if let Some(t) = &ctx.ticket {
            let title = if t.key.is_empty() { t.title.clone() } else { format!("{} · {}", t.key, t.title) };
            panel = panel.child(
                card(theme::violet())
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(section_label("TICKET"))
                            .when(!t.status.is_empty(), |d| d.child(pill(t.status.clone(), theme::violet()))),
                    )
                    .child(link("ticket".into(), title, t.url.clone()))
                    .child(md::render(&t.summary).text_color(theme::fg_dim())),
            );
        }
        for (i, doc) in ctx.docs.iter().enumerate() {
            panel = panel.child(
                card(theme::aqua())
                    .child(section_label("DOC").child(format!(" · {}", doc.kind.to_uppercase())))
                    .child(link(("doc", i).into(), doc.title.clone(), doc.url.clone()))
                    .child(md::render(&doc.summary).text_color(theme::fg_dim()))
                    .children(doc.key_points.iter().map(|p| {
                        div()
                            .flex()
                            .gap_2()
                            .text_color(theme::fg_dim())
                            .child(div().flex_none().text_color(theme::aqua()).child("›"))
                            .child(div().flex_1().min_w_0().child(md::text(p)))
                    })),
            );
        }
        for (i, thread) in ctx.slack.iter().enumerate() {
            let title = if thread.channel.is_empty() {
                "Slack thread".to_string()
            } else {
                format!("#{}", thread.channel.trim_start_matches('#'))
            };
            panel = panel.child(
                card(theme::orange())
                    .child(section_label("SLACK"))
                    .child(link(("slack", i).into(), title, thread.url.clone()))
                    .child(md::render(&thread.summary).text_color(theme::fg_dim())),
            );
        }
        if !ctx.gaps.is_empty() {
            panel = panel.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(section_label("NOT FOUND"))
                    .children(ctx.gaps.iter().map(|g| {
                        div().text_color(theme::muted()).child(md::text(g))
                    })),
            );
        }
        if ctx.ticket.is_none() && ctx.docs.is_empty() && ctx.slack.is_empty() && ctx.gaps.is_empty() && self.media.is_empty() {
            panel = panel.child(
                div()
                    .text_color(theme::muted())
                    .child("No ticket, design doc or Slack context is attached to this tour."),
            );
        }
        panel
    }

    // ── Rendering: inline blocks ────────────────────────────────────────────

    fn render_composer(&self) -> Div {
        let Some(c) = &self.composer else { return div() };
        let (label, color, hint) = match (&c.edit, c.mode) {
            _ if c.reply.is_some() => ("Reply on GitHub", theme::aqua(), "enter: post now   shift-enter: new line   esc: cancel"),
            (None, Mode::Ask) if c.about.is_some() => ("Ask Claude about this thread", theme::accent(), "enter ↵   shift-enter: new line   esc"),
            (Some(EditTarget::Suggestion(_)), _) => ("Edit", theme::green(), "enter: add to review   shift-enter: new line   esc: cancel"),
            (Some(EditTarget::Draft(_)), _) => ("Edit", theme::green(), "enter: save   shift-enter: new line   esc: cancel"),
            (Some(EditTarget::Summary), _) => ("Review summary", theme::green(), "enter: save   shift-enter: new line   esc: cancel"),
            (None, Mode::Ask) => ("Ask Claude", theme::accent(), "enter ↵   shift-enter: new line   esc"),
            (None, Mode::Comment) => ("Comment", theme::green(), "enter ↵   shift-enter: new line   esc"),
        };
        div()
            .flex()
            .items_start()
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded_md()
            .bg(theme::bg_dark())
            .border_1()
            .border_color(color)
            .font_family(theme::UI_FONT)
            .text_size(sz(13.))
            .child(pill(label, color))
            .child(self.input.clone())
            .child(div().flex_none().pt_0p5().text_size(sz(10.5)).text_color(theme::faint()).child(hint))
    }

    fn render_thread(&self, ix: usize, cx: &mut Context<Self>) -> Div {
        let thread = &self.threads[ix];
        let anchor = thread.anchor.clone();
        let mut el = card(theme::accent());
        for turn in &thread.turns {
            el = el.child(
                div()
                    .flex()
                    .gap_2()
                    .child(div().flex_none().text_color(theme::accent()).font_weight(FontWeight::BOLD).child("You"))
                    .child(div().flex_1().min_w_0().child(turn.question.clone())),
            );
            if !turn.answer.is_empty() {
                el = el.child(md::render(&turn.answer).text_color(theme::fg_dim()));
            }
        }
        if thread.busy {
            el = el.child(
                div().text_color(theme::yellow()).text_size(sz(11.5)).child(
                    thread
                        .activity
                        .clone()
                        .map(|a| format!("Claude · {a}"))
                        .unwrap_or_else(|| "Claude is thinking…".into()),
                ),
            );
            return el;
        }

        let following_up = self.composer.as_ref().is_some_and(|c| c.thread == Some(ix));
        if following_up {
            return el.child(self.render_composer());
        }
        let suggested = thread
            .turns
            .last()
            .and_then(|t| t.answer.rsplit_once("Suggested comment:"))
            .map(|(_, c)| c.trim().trim_matches('*').trim().to_string())
            .filter(|c| !c.is_empty());
        let follow_anchor = anchor.clone();
        el.child(
            div()
                .flex()
                .gap_2()
                .child(button(("follow", ix), "Follow up").on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.open_composer(follow_anchor.clone(), Mode::Ask, Some(ix), window, cx)
                    },
                )))
                .children(suggested.map(|body| {
                    button(("draft-from", ix), "Add suggested comment to review").on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.drafts.push(Draft {
                                anchor: anchor.clone(),
                                body: body.clone(),
                                suggestion: None,
                            });
                            this.submit = Submit::Idle;
                            cx.notify();
                        }),
                    )
                })),
        )
    }

    fn render_suggestion(&self, s: &Suggestion, anchor: Anchor, uid: usize, cx: &mut Context<Self>) -> Div {
        let key = suggestion_key(s);
        let color = severity_color(&s.severity);
        let severity = if s.severity.is_empty() { "suggestion" } else { &s.severity };
        let (accept_key, accept_anchor, body) = (key.clone(), anchor.clone(), s.body.clone());
        card(color)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(pill(severity.to_string(), color))
                    .child(div().flex_1().text_size(sz(11.5)).text_color(theme::muted()).child("Suggested comment"))
                    .child(button(("accept", uid), "Add to review").debug_selector(|| format!("accept-{uid}")).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.drafts.push(Draft {
                                anchor: accept_anchor.clone(),
                                body: body.clone(),
                                suggestion: Some(accept_key.clone()),
                            });
                            this.submit = Submit::Idle;
                            cx.notify();
                        },
                    )))
                    .child(button(("edit", uid), "Edit").debug_selector(|| format!("edit-{uid}")).on_click(cx.listener({
                        let (key, anchor, body) = (key.clone(), anchor.clone(), s.body.clone());
                        move |this, _, window, cx| {
                            this.open_editor(EditTarget::Suggestion(key.clone()), anchor.clone(), &body, window, cx)
                        }
                    })))
                    .child(button(("discuss", uid), "Discuss").on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.open_composer(anchor.clone(), Mode::Ask, None, window, cx)
                        },
                    )))
                    .child(button(("dismiss", uid), "Dismiss").debug_selector(|| format!("dismiss-{uid}")).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.dismissed.insert(key.clone());
                            cx.notify();
                        },
                    ))),
            )
            .child(if self.editing(&EditTarget::Suggestion(suggestion_key(s))) {
                self.render_composer()
            } else {
                md::render(&s.body)
            })
    }

    fn render_draft(&self, ix: usize, show_location: bool, cx: &mut Context<Self>) -> Div {
        let draft = &self.drafts[ix];
        let location = match &draft.anchor {
            Anchor::Line { path, line, .. } => format!("{path}:{line}"),
            _ => "General comment (review summary)".to_string(),
        };
        card(theme::green())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(pill("pending", theme::green()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(sz(11.5))
                            .text_color(theme::muted())
                            .child(if show_location { location } else { "Your review comment".into() }),
                    )
                    .child(button(("edit-draft", ix), "Edit").debug_selector(|| format!("edit-draft-{ix}")).on_click(cx.listener({
                        let (anchor, body) = (draft.anchor.clone(), draft.body.clone());
                        move |this, _, window, cx| {
                            this.open_editor(EditTarget::Draft(ix), anchor.clone(), &body, window, cx)
                        }
                    })))
                    .child(button(("remove-draft", ix), "Remove").on_click(cx.listener(
                        move |this, _, window, cx| this.remove_draft(ix, window, cx),
                    ))),
            )
            .child(if self.editing(&EditTarget::Draft(ix)) {
                self.render_composer()
            } else {
                md::render(&draft.body)
            })
    }

    /// Everything attached to `anchor`: suggestions, drafts, threads, composer.
    fn inline_blocks(
        &self,
        anchor: &Anchor,
        suggestions: &[&Suggestion],
        uid: &mut usize,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        for s in suggestions {
            let key = suggestion_key(s);
            if self.dismissed.contains(&key)
                || self.drafts.iter().any(|d| d.suggestion.as_ref() == Some(&key))
            {
                continue;
            }
            *uid += 1;
            out.push(self.render_suggestion(s, anchor.clone(), *uid, cx).into_any_element());
        }
        for ix in 0..self.drafts.len() {
            if &self.drafts[ix].anchor == anchor {
                out.push(self.render_draft(ix, false, cx).into_any_element());
            }
        }
        for ix in 0..self.threads.len() {
            if &self.threads[ix].anchor == anchor {
                out.push(self.render_thread(ix, cx).into_any_element());
            }
        }
        for ix in 0..self.discussion.threads.len() {
            if self.thread_homes.get(ix) == Some(anchor) {
                // On its own line the location is obvious; elsewhere, say it.
                let located = !matches!(anchor, Anchor::Line { .. });
                out.push(self.render_github_thread(ix, located, cx).into_any_element());
            }
        }
        if self
            .composer
            .as_ref()
            .is_some_and(|c| c.thread.is_none() && c.edit.is_none() && c.reply.is_none() && &c.anchor == anchor)
        {
            out.push(self.render_composer().into_any_element());
        }
        out
    }

    // ── Rendering: stop ─────────────────────────────────────────────────────

    fn hunk_spans(&mut self, id: &str) -> Rc<Vec<Vec<Span>>> {
        if let Some(spans) = self.spans.get(id) {
            return spans.clone();
        }
        let spans = Rc::new(
            self.diff
                .hunk(id)
                .map(highlight::highlight_hunk)
                .unwrap_or_default(),
        );
        self.spans.insert(id.to_string(), spans.clone());
        spans
    }

    fn render_row(
        &self,
        uid: usize,
        path: &str,
        line: &DiffLine,
        spans: &[Span],
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let (side, number) = line.anchor();
        let anchor = Anchor::Line { path: path.to_string(), side, line: number };
        let selected = self.composer.as_ref().is_some_and(|c| c.anchor == anchor);
        let (bg, sign, sign_color) = match line.kind {
            LineKind::Add => (Some(theme::add_bg()), "+", theme::add_fg()),
            LineKind::Del => (Some(theme::del_bg()), "−", theme::del_fg()),
            LineKind::Context => (None, " ", theme::muted()),
        };
        let gutter = |n: Option<u32>| {
            div()
                .flex_none()
                .w(sz(44.))
                .pr_2()
                .flex()
                .justify_end()
                .text_color(theme::faint())
                .child(n.map(|n| n.to_string()).unwrap_or_default())
        };
        div()
            .id(("row", uid))
            .debug_selector(|| format!("row-{uid}"))
            .flex()
            .w_full()
            .when_some(bg, |d, bg| d.bg(bg))
            .when(selected, |d| d.bg(theme::select_bg()))
            .hover(|s| s.bg(theme::bg_hover()))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_composer(anchor.clone(), Mode::Ask, None, window, cx)
            }))
            .child(gutter(line.old))
            .child(gutter(line.new))
            .child(div().flex_none().w(sz(16.)).text_color(sign_color).child(sign))
            .child(div().flex_1().min_w_0().child(md::code_line(&line.text, spans)))
    }

    // ── Expanding a hunk into the rest of its file ──────────────────────────

    /// How many more lines could be shown above (or below) `hunk` before
    /// reaching the start or end of the file, or the neighbouring hunk and
    /// whatever it has already expanded. `None` when the file cannot be
    /// expanded at all (added, deleted or binary).
    fn expansion_left(&self, hunk: &crate::diff::Hunk, up: bool) -> Option<u32> {
        let edges = hunk.edges()?;
        let file = self.diff.file(&hunk.path)?;
        if file.binary || matches!(file.status, "added" | "deleted") {
            return None;
        }
        let at = self.diff.hunks.iter().position(|h| h.id == hunk.id)?;
        let pos = file.hunks.iter().position(|&i| i == at)?;
        let shown = |id: &str| self.expanded.get(id).copied().unwrap_or_default();
        let (above, below) = shown(&hunk.id);
        if up {
            let floor = match pos.checked_sub(1) {
                Some(p) => {
                    let prev = &self.diff.hunks[file.hunks[p]];
                    prev.edges()?.below + shown(&prev.id).1
                }
                None => 1,
            };
            Some((edges.above + 1).saturating_sub(floor).saturating_sub(above))
        } else {
            let ceiling = match file.hunks.get(pos + 1) {
                Some(&n) => {
                    let next = &self.diff.hunks[n];
                    next.edges()?.above.saturating_sub(shown(&next.id).0)
                }
                // Not known until the file is loaded.
                None => match self.sources.get(&hunk.path) {
                    Some(Source::Ready(file)) => file.lines.len() as u32,
                    _ => u32::MAX - 1,
                },
            };
            Some((ceiling + 1).saturating_sub(edges.below).saturating_sub(below))
        }
    }

    fn expand(&mut self, id: &str, up: bool, cx: &mut Context<Self>) {
        let Some(hunk) = self.diff.hunk(id).cloned() else { return };
        let more = self.expansion_left(&hunk, up).unwrap_or(0).min(EXPAND_STEP);
        if more == 0 {
            return;
        }
        let shown = self.expanded.entry(hunk.id.clone()).or_default();
        if up {
            shown.0 += more;
        } else {
            shown.1 += more;
        }
        self.load_source(&hunk.path, cx);
        cx.notify();
    }

    /// Fetch the file as of the PR's head commit, once.
    fn load_source(&mut self, path: &str, cx: &mut Context<Self>) {
        let Some(pr) = &self.pr else { return };
        if self.sources.contains_key(path) {
            return;
        }
        self.sources.insert(path.to_string(), Source::Loading);
        let (pr_ref, sha, file) = (self.pr_ref.clone(), pr.head_ref_oid.clone(), path.to_string());
        let checkout = self.has_checkout.then(|| self.cwd.clone());
        let fetch = cx.background_executor().spawn(async move {
            github::fetch_file(&pr_ref, &sha, &file, checkout.as_deref())
                .map(|text| SourceFile::new(&file, &text))
                .map_err(|err| format!("{err:#}"))
        });
        let path = path.to_string();
        cx.spawn(async move |this, cx| {
            let loaded = fetch.await;
            this.update(cx, |this, cx| {
                let source = match loaded {
                    Ok(file) => Source::Ready(Rc::new(file)),
                    Err(err) => Source::Failed(err),
                };
                this.sources.insert(path, source);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    #[cfg(test)]
    fn set_source_for_test(&mut self, path: &str, text: &str) {
        self.sources.insert(path.to_string(), Source::Ready(Rc::new(SourceFile::new(path, text))));
    }

    /// The (new line number, old line number) of each extra row shown above
    /// (or below) `hunk`, once its file is loaded.
    fn expansion_rows(&self, hunk: &crate::diff::Hunk, up: bool) -> Vec<(u32, u32)> {
        let (Some(edges), Some(Source::Ready(file))) = (hunk.edges(), self.sources.get(&hunk.path)) else {
            return Vec::new();
        };
        let (above, below) = self.expanded.get(&hunk.id).copied().unwrap_or_default();
        let (range, shift) = if up {
            ((edges.above + 1).saturating_sub(above).max(1)..edges.above + 1, edges.shift_above)
        } else {
            (edges.below..(edges.below + below).min(file.lines.len() as u32 + 1), edges.shift_below)
        };
        range.map(|n| (n, (n as i64 - shift).max(0) as u32)).collect()
    }

    /// The expand bar and the extra rows for one edge of a hunk.
    fn render_expansion(&self, hunk: &crate::diff::Hunk, up: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(left) = self.expansion_left(hunk, up) else { return Vec::new() };
        let (above, below) = self.expanded.get(&hunk.id).copied().unwrap_or_default();
        let shown = if up { above } else { below };
        let note = |text: String, color| {
            div()
                .px_2()
                .py_1()
                .font_family(theme::MONO_FONT)
                .text_size(sz(11.5))
                .text_color(color)
                .child(text)
                .into_any_element()
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut failed = false;
        if shown > 0 {
            match self.sources.get(&hunk.path) {
                Some(Source::Ready(file)) => {
                    for (new, old) in self.expansion_rows(hunk, up) {
                        let ix = new as usize - 1;
                        let Some(text) = file.lines.get(ix) else { break };
                        let spans = file.spans.get(ix).map(Vec::as_slice).unwrap_or(&[]);
                        let gutter = |n: u32| {
                            div()
                                .flex_none()
                                .w(sz(44.))
                                .pr_2()
                                .flex()
                                .justify_end()
                                .text_color(theme::faint())
                                .child(n.to_string())
                        };
                        rows.push(
                            div()
                                .flex()
                                .w_full()
                                .bg(theme::bg_dark())
                                .font_family(theme::MONO_FONT)
                                .text_size(sz(12.))
                                .line_height(sz(18.))
                                .child(gutter(old))
                                .child(gutter(new))
                                .child(div().flex_none().w(sz(16.)))
                                .child(div().flex_1().min_w_0().child(md::code_line(text, spans)))
                                .into_any_element(),
                        );
                    }
                }
                Some(Source::Failed(err)) => {
                    failed = true;
                    rows.push(note(format!("Could not load the file: {err}"), theme::red()));
                }
                _ => rows.push(note("Loading the file…".into(), theme::muted())),
            }
        }
        let bar = (left > 0 && !failed).then(|| {
            let id = hunk.id.clone();
            let selector = format!("expand-{}-{}", if up { "up" } else { "down" }, hunk.id);
            let n = left.min(EXPAND_STEP);
            // Until the file is loaded, how much is left below the last hunk is a guess.
            let label = match (up, left >= u32::MAX - 1_000_000) {
                (true, _) => format!("↑  Show {n} more line{} above", if n == 1 { "" } else { "s" }),
                (false, true) => "↓  Show more lines below".to_string(),
                (false, false) => format!("↓  Show {n} more line{} below", if n == 1 { "" } else { "s" }),
            };
            div()
                .id(gpui::SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .px_2()
                .py_0p5()
                .bg(theme::bg_raised())
                .text_size(sz(11.))
                .text_color(theme::muted())
                .cursor_pointer()
                .hover(|s| s.text_color(theme::accent()))
                .on_click(cx.listener(move |this, _, _, cx| this.expand(&id, up, cx)))
                .child(label)
                .into_any_element()
        });
        if up {
            bar.into_iter().chain(rows).collect()
        } else {
            rows.into_iter().chain(bar).collect()
        }
    }

    fn render_stop(&mut self, stop_ix: usize, cx: &mut Context<Self>) -> Div {
        let stop = self.tour.stops[stop_ix].clone();
        let diff = self.diff.clone();
        let total = self.tour.stops.len();
        let hunks: Vec<_> = stop.hunks.iter().filter_map(|id| diff.hunk(id)).collect();
        let spans: Vec<_> = hunks.iter().map(|h| self.hunk_spans(&h.id)).collect();

        // Suggestions whose line is not in this stop's hunks cannot be shown
        // inline; they are listed under the narrative instead.
        let in_view = |s: &Suggestion| {
            let side = Side::parse(&s.side);
            hunks
                .iter()
                .any(|h| h.path == s.path && h.lines.iter().any(|l| l.anchor() == (side, s.line)))
        };
        let (anchored, loose): (Vec<&Suggestion>, Vec<&Suggestion>) =
            stop.suggestions.iter().partition(|s| in_view(s));

        let mut uid = 0usize;
        let stop_anchor = Anchor::Stop(stop_ix);
        let ask_anchor = stop_anchor.clone();
        let mut page = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(section_label("STOP").child(format!(" {} OF {}", stop_ix + 1, total)))
                    .child(div().flex_1())
                    .child(button("ask-stop", "Ask about this stop  (a)").on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.open_composer(ask_anchor.clone(), Mode::Ask, None, window, cx)
                        },
                    ))),
            )
            .child(div().text_size(sz(19.)).font_weight(FontWeight::BOLD).child(stop.title.clone()));
        if !stop.narrative.trim().is_empty() {
            page = page.child(md::render(&stop.narrative).text_size(sz(13.5)).line_height(sz(21.)));
        }
        if !stop.look_for.is_empty() {
            page = page.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .bg(theme::bg_dark())
                    .child(section_label("WHAT TO LOOK FOR"))
                    .children(stop.look_for.iter().map(|item| {
                        div()
                            .flex()
                            .gap_2()
                            .child(div().flex_none().text_color(theme::yellow()).child("☐"))
                            .child(div().flex_1().min_w_0().child(md::text(item)))
                    })),
            );
        }
        let stop_blocks = self.inline_blocks(&stop_anchor, &loose, &mut uid, cx);
        page = page.children(stop_blocks);

        let mut row_uid = 0usize;
        let mut last_path = "";
        for (hunk, spans) in hunks.iter().zip(&spans) {
            let mut block = div()
                .relative()
                .flex()
                .flex_col()
                .rounded_md()
                .border_1()
                .border_color(theme::border())
                .overflow_hidden()
                // Paints nothing; records where this hunk ended up on screen.
                .child(
                    canvas(
                        {
                            let seen = self.hunk_bounds.clone();
                            let (path, header) = (hunk.path.clone(), hunk.header.clone());
                            move |bounds, _, _| seen.borrow_mut().push((path, header, bounds))
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
                .child(
                    div()
                        .flex()
                        .gap_3()
                        .px_2()
                        .py_1()
                        .bg(theme::bg_raised())
                        .font_family(theme::MONO_FONT)
                        .text_size(sz(11.5))
                        .child(div().flex_none().text_color(theme::fg()).child(
                            if hunk.path == last_path { "⋮".to_string() } else { hunk.path.clone() },
                        ))
                        .child(div().flex_1().min_w_0().truncate().text_color(theme::muted()).child(hunk.header.clone())),
                );
            last_path = &hunk.path;
            block = block.children(self.render_expansion(hunk, true, cx));
            for (i, line) in hunk.lines.iter().enumerate() {
                row_uid += 1;
                let (side, number) = line.anchor();
                let anchor = Anchor::Line { path: hunk.path.clone(), side, line: number };
                let here: Vec<&Suggestion> = anchored
                    .iter()
                    .copied()
                    .filter(|s| s.path == hunk.path && Side::parse(&s.side) == side && s.line == number)
                    .collect();
                block = block.child(
                    self.render_row(row_uid, &hunk.path, line, &spans[i], cx)
                        .font_family(theme::MONO_FONT)
                        .text_size(sz(12.))
                        .line_height(sz(18.)),
                );
                let blocks = self.inline_blocks(&anchor, &here, &mut uid, cx);
                if !blocks.is_empty() {
                    block = block.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .pl(sz(104.))
                            .pr_3()
                            .py_2()
                            .bg(theme::bg())
                            .border_t_1()
                            .border_b_1()
                            .border_color(theme::border())
                            .children(blocks),
                    );
                }
            }
            block = block.children(self.render_expansion(hunk, false, cx));
            page = page.child(block);
        }

        let next = stop_ix + 2;
        page.child(
            div()
                .flex()
                .gap_2()
                .pt_2()
                .child(button("prev", "← Previous  (k)").on_click(cx.listener(move |this, _, _, cx| {
                    this.go(this.current.saturating_sub(1), cx)
                })))
                .when(next <= total, |d| {
                    d.child(button("next", "Next stop  (j) →").on_click(cx.listener(
                        move |this, _, _, cx| this.go(next, cx),
                    )))
                })
                .when(next > total, |d| {
                    d.child(button("finish", "Finish: review summary →").on_click(cx.listener(
                        |this, _, _, cx| this.go(0, cx),
                    )))
                }),
        )
    }

    // ── Rendering: overview ─────────────────────────────────────────────────

    fn render_review_box(&self, cx: &mut Context<Self>) -> Div {
        let mut section = div().flex().flex_col().gap_2().child(section_label("YOUR REVIEW"));
        if let Submit::Posted(url) = &self.submit {
            let url = url.clone();
            return section.child(
                card(theme::green()).child(
                    div()
                        .id("posted")
                        .text_color(theme::green())
                        .cursor_pointer()
                        .on_click(move |_, _, cx| cx.open_url(&url))
                        .child("Review posted to GitHub. Open it →"),
                ),
            );
        }
        if self.drafts.is_empty() {
            section = section.child(div().text_color(theme::muted()).child(
                "No pending comments. Accept a suggestion or click a diff line and press tab to write one.",
            ));
        }
        for ix in 0..self.drafts.len() {
            section = section.child(self.render_draft(ix, true, cx));
        }
        if self.pr.is_none() {
            return section;
        }

        // The review's own comment, like the box above GitHub's submit button.
        section = section.child(if self.editing(&EditTarget::Summary) {
            self.render_composer()
        } else if self.summary.is_empty() {
            div().flex().child(
                button("add-summary", "Add a summary comment")
                    .debug_selector(|| "add-summary".into())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_editor(EditTarget::Summary, Anchor::Overview, "", window, cx);
                        this.input.update(cx, |input, cx| {
                            input.placeholder = "Overall comment for the review…".into();
                            cx.notify();
                        });
                    })),
            )
        } else {
            card(theme::green())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(pill("summary", theme::green()))
                        .child(div().text_size(sz(11.5)).text_color(theme::muted()).child("posted as the review's comment"))
                        .child(div().flex_1())
                        .child(button("edit-summary", "Edit").debug_selector(|| "edit-summary".into()).on_click(
                            cx.listener(|this, _, window, cx| {
                                let body = this.summary.clone();
                                this.open_editor(EditTarget::Summary, Anchor::Overview, &body, window, cx)
                            }),
                        ))
                        .child(button("remove-summary", "Remove").on_click(cx.listener(|this, _, _, cx| {
                            this.summary.clear();
                            this.submit = Submit::Idle;
                            cx.notify();
                        }))),
                )
                .child(md::render(&self.summary))
        });

        let verdict_color = |v: Verdict| match v {
            Verdict::Comment => theme::accent(),
            Verdict::Approve => theme::green(),
            Verdict::RequestChanges => theme::red(),
        };
        let busy = matches!(self.submit, Submit::Posting);
        section = section.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().text_size(sz(11.5)).text_color(theme::muted()).child(if self.own {
                    "Your own PR: GitHub only takes comments"
                } else {
                    "Submit as"
                }))
                .children(Verdict::ALL.into_iter().filter(|v| !self.own || *v == Verdict::Comment).map(|v| {
                    let chosen = self.verdict == v;
                    let selector: &'static str = match v {
                        Verdict::Comment => "verdict-comment",
                        Verdict::Approve => "verdict-approve",
                        Verdict::RequestChanges => "verdict-changes",
                    };
                    button(selector, v.label())
                        .debug_selector(move || selector.into())
                        .when(chosen, |b| {
                            b.border_color(verdict_color(v))
                                .text_color(verdict_color(v))
                                .bg(theme::select_bg())
                        })
                        .when(!busy, |b| {
                            b.on_click(cx.listener(move |this, _, _, cx| {
                                this.verdict = v;
                                // A changed verdict has to be confirmed again.
                                this.submit = Submit::Idle;
                                cx.notify();
                            }))
                        })
                }).collect::<Vec<_>>()),
        );

        let n = self.drafts.len();
        // Never offer GitHub something it will refuse.
        let verdict = if self.own { Verdict::Comment } else { self.verdict };
        let color = verdict_color(verdict);
        let target = format!("{}#{}", self.pr_ref.slug(), self.pr_ref.number);
        let comments = match (n, self.summary.is_empty()) {
            (0, true) => "no comments".to_string(),
            (0, false) => "your summary".to_string(),
            (1, true) => "1 comment".to_string(),
            (n, true) => format!("{n} comments"),
            (1, false) => "your summary and 1 comment".to_string(),
            (n, false) => format!("your summary and {n} comments"),
        };
        if n == 0 && self.summary.is_empty() && verdict.needs_comments() {
            return section.child(div().text_size(sz(11.5)).text_color(theme::muted()).child(match verdict {
                Verdict::RequestChanges => "Requesting changes needs a comment or a summary saying what to change.",
                _ => "Add a comment or a summary to submit, or choose Approve to approve without either.",
            }));
        }
        section.child(match &self.submit {
            Submit::Confirm => div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().text_color(color).child(match verdict {
                    Verdict::Comment => format!("Post {comments} to {target}?"),
                    Verdict::Approve => format!("Approve {target} with {comments}?"),
                    Verdict::RequestChanges => format!("Request changes on {target} with {comments}?"),
                }))
                .child(
                    button("confirm-post", "Post to GitHub")
                        .debug_selector(|| "confirm-post".into())
                        .border_color(color)
                        .text_color(color)
                        .on_click(cx.listener(|this, _, _, cx| this.submit_review(cx))),
                )
                .child(button("cancel-post", "Cancel").on_click(cx.listener(|this, _, _, cx| {
                    this.submit = Submit::Idle;
                    cx.notify();
                }))),
            Submit::Posting => div().text_color(theme::yellow()).child("Posting review…"),
            other => div()
                .flex()
                .flex_col()
                .gap_2()
                .children(match other {
                    Submit::Failed(err) => Some(div().text_color(theme::red()).child(format!("Posting failed: {err}"))),
                    _ => None,
                })
                .child(div().flex().child(
                    button("submit", format!("{}: {comments}…", verdict.label()))
                        .debug_selector(|| "submit".into())
                        .border_color(color)
                        .text_color(color)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.submit = Submit::Confirm;
                            cx.notify();
                        })),
                )),
        })
    }

    fn render_overview(&mut self, cx: &mut Context<Self>) -> Div {
        let mut page = div().flex().flex_col().gap_4();
        if let Phase::PrFailed(err) = &self.phase {
            return page.child(card(theme::red()).child(div().text_color(theme::red()).child(err.clone())));
        }
        let Some(pr) = self.pr.clone() else {
            return page.child(div().text_color(theme::muted()).child("Fetching the pull request…"));
        };

        page = page
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().text_size(sz(21.)).font_weight(FontWeight::BOLD).child(pr.title.clone()))
                    .child(
                        div().flex().gap_2().items_center().text_color(theme::muted()).text_size(sz(12.))
                            .child(format!("{} wants to merge", pr.author.login))
                            .child(div().font_family(theme::MONO_FONT).text_color(theme::fg_dim()).child(format!("{} → {}", pr.head_ref_name, pr.base_ref_name)))
                            .child(format!("· {} files", pr.changed_files))
                            .when(pr.is_draft, |d| d.child(pill("draft", theme::muted())))
                            .when(pr.state != "OPEN" && !pr.state.is_empty(), |d| d.child(pill(pr.state.to_lowercase(), theme::violet()))),
                    ),
            );

        match &self.phase {
            Phase::Building => {
                let recent: Vec<String> = self.activity.iter().rev().take(6).rev().cloned().collect();
                page = page.child(
                    card(theme::yellow())
                        .child(div().text_color(theme::yellow()).child(
                            "Claude is reading the ticket, design docs, Slack and the code, then charting the tour. \
                             This usually takes a couple of minutes. The stops on the left are the files in order \
                             for now; you can start reading.",
                        ))
                        .children(recent.into_iter().map(|a| {
                            div().truncate().font_family(theme::MONO_FONT).text_size(sz(11.5)).text_color(theme::muted()).child(a)
                        })),
                );
            }
            Phase::TourFailed(err) => {
                page = page.child(
                    card(theme::orange())
                        .child(div().text_color(theme::orange()).child("No guided tour: showing the diff in file order."))
                        .child(div().text_color(theme::muted()).child(err.clone()))
                        .when(!self.no_ai, |c| {
                            c.child(div().flex().child(button("retry", "Try again").on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.start_tour(cx);
                                    cx.notify();
                                },
                            ))))
                        }),
                );
            }
            _ => {}
        }

        if matches!(self.phase, Phase::Ready) && self.stack_position().is_some() && !self.stack_aware {
            page = page.child(
                card(theme::violet())
                    .child(div().text_color(theme::violet()).child(
                        "This tour was built without knowing the PR is part of a stack, so it may flag things \
                         that other PRs in the stack handle.",
                    ))
                    .child(div().flex().child(
                        button("rebuild-stack", "Rebuild with stack context")
                            .debug_selector(|| "rebuild-stack".into())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.start_tour(cx);
                                cx.notify();
                            })),
                    )),
            );
        }

        if !self.tour.summary.trim().is_empty() {
            page = page.child(
                div().flex().flex_col().gap_2()
                    .child(section_label("WHAT THIS CHANGE DOES"))
                    .child(md::render(&self.tour.summary).text_size(sz(14.)).line_height(sz(22.))),
            );
        } else if !pr.body.trim().is_empty() {
            page = page.child(
                div().flex().flex_col().gap_2()
                    .child(section_label("PR DESCRIPTION"))
                    .child(md::render(&pr.body).text_color(theme::fg_dim())),
            );
        }

        // Reading a PR out of order is allowed, but said plainly.
        if let Some((stack, at)) = self.stack_position() {
            if let Some(first) = stack.next_for_me().filter(|first| *first < at) {
                let member = stack.members[first].clone();
                let (pr, head) = (member.pr.clone(), member.head.clone());
                page = page.child(
                    card(theme::violet())
                        .child(div().text_color(theme::violet()).font_weight(FontWeight::BOLD).child(format!(
                            "Review #{} first. It is part {} of {} in this stack, below this PR, and still waiting on you.",
                            member.pr.number, first + 1, stack.len()
                        )))
                        .child(div().text_color(theme::fg_dim()).child(member.title.clone()))
                        .child(div().flex().child(
                            button("review-first", format!("Open #{} →", member.pr.number))
                                .debug_selector(|| "review-first".into())
                                .border_color(theme::violet())
                                .text_color(theme::violet())
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.emit(TourEvent::OpenPr { pr: pr.clone(), head: head.clone() })
                                })),
                        )),
                );
            }
        }

        if let Some((stack, at)) = self.stack_position() {
            let first = stack.next_for_me();
            let rows: Vec<_> = stack.members.iter().cloned().enumerate().collect();
            let total = stack.len();
            page = page.child(
                div().flex().flex_col().gap_0p5()
                    .child(section_label("STACK").child(format!(
                        "  ·  PART {} OF {}, BOTTOM FIRST  ·  [ AND ] MOVE THROUGH IT", at + 1, total
                    )))
                    .children(rows.into_iter().map(|(i, member)| {
                        let here = i == at;
                        let (pr, head) = (member.pr.clone(), member.head.clone());
                        div()
                            .id(("stack-member", i))
                            .debug_selector(|| format!("stack-member-{}", member.pr.number))
                            .flex().items_center().gap_2().px_2().py_1().rounded_md()
                            .when(here, |d| d.bg(theme::select_bg()))
                            .when(!here, |d| {
                                d.cursor_pointer()
                                    .hover(|s| s.bg(theme::bg_hover()))
                                    .on_click(cx.listener(move |_, _, _, cx| {
                                        cx.emit(TourEvent::OpenPr { pr: pr.clone(), head: head.clone() })
                                    }))
                            })
                            .child(div().flex_none().w(sz(34.)).text_color(theme::violet()).child(format!("{}/{}", i + 1, total)))
                            .child(div().flex_none().text_color(theme::muted()).child(format!("#{}", member.pr.number)))
                            .child(
                                div().flex_1().min_w_0().truncate()
                                    .text_color(if member.mine() || here { theme::fg() } else { theme::fg_dim() })
                                    .child(member.title.clone()),
                            )
                            .child(div().flex_none().text_size(sz(11.5)).text_color(
                                if member.mine() { theme::fg_dim() } else { theme::faint() }
                            ).child(match (here, first == Some(i)) {
                                (true, true) => "this PR  ·  ▶ review first".to_string(),
                                (true, false) => "this PR".to_string(),
                                (false, true) => format!("▶ review first  ·  {}", member.status()),
                                (false, false) => member.status(),
                            }))
                    })),
            );
        }
        if let Some(section) = self.render_stack_requirements(cx) {
            page = page.child(section);
        }

        if !self.tour.requirements.is_empty() {
            page = page.child(
                div().flex().flex_col().gap_1p5()
                    .child(section_label(if self.stack_position().is_some() {
                        "REQUIREMENTS, CHECKED AGAINST THIS PR'S DIFF ALONE"
                    } else {
                        "REQUIREMENTS, CHECKED AGAINST THE DIFF"
                    }))
                    .children(self.tour.requirements.iter().map(|r| {
                        let color = status_color(&r.status);
                        div().flex().items_start().gap_2()
                            .child(div().w(sz(58.)).flex_none().child(pill(r.status.clone(), color)))
                            .child(
                                div().flex_1().min_w_0().flex().flex_col()
                                    .child(md::text(&r.text))
                                    .when(!r.evidence.is_empty() || !r.source.is_empty(), |d| {
                                        let note = [r.source.as_str(), r.evidence.as_str()]
                                            .into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                                        d.child(div().text_size(sz(11.5)).text_color(theme::muted()).child(md::text(&note)))
                                    }),
                            )
                    })),
            );
        }

        if !self.tour.stops.is_empty() {
            let stops: Vec<(usize, String, usize, usize)> = self
                .tour
                .stops
                .iter()
                .enumerate()
                .map(|(i, s)| (i, s.title.clone(), s.hunks.len(), self.open_suggestions(s)))
                .collect();
            page = page.child(
                div().flex().flex_col().gap_0p5()
                    .child(section_label("WALKTHROUGH"))
                    .children(stops.into_iter().map(|(i, title, hunks, open)| {
                        div()
                            .id(("walk", i))
                            .flex().items_center().gap_2().px_2().py_1().rounded_md()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::bg_hover()))
                            .on_click(cx.listener(move |this, _, _, cx| this.go(i + 1, cx)))
                            .child(div().flex_none().w(sz(20.)).text_color(theme::muted()).child((i + 1).to_string()))
                            .child(div().flex_1().min_w_0().child(title))
                            .child(div().flex_none().text_size(sz(11.5)).text_color(theme::muted()).child(
                                format!("{hunks} hunk{}", if hunks == 1 { "" } else { "s" }),
                            ))
                            .when(open > 0, |d| d.child(pill(format!("{open} suggested"), theme::yellow())))
                    })),
            );
        }

        page = page.children(self.render_conversation(cx));

        let mut uid = 10_000usize;
        let blocks = self.inline_blocks(&Anchor::Overview, &[], &mut uid, cx);
        page = page.child(
            div().flex().flex_col().gap_2()
                .child(
                    div().flex().items_center().gap_2()
                        .child(section_label("QUESTIONS ABOUT THE WHOLE CHANGE"))
                        .child(div().flex_1())
                        .child(button("ask-pr", "Ask about this PR  (a)").on_click(cx.listener(
                            |this, _, window, cx| this.open_composer(Anchor::Overview, Mode::Ask, None, window, cx),
                        ))),
                )
                .children(blocks.into_iter().filter({
                    // Drafts are listed once, in the review box below.
                    let drafts_here = self.drafts.iter().filter(|d| d.anchor == Anchor::Overview).count();
                    let mut skip = drafts_here;
                    move |_| {
                        if skip > 0 {
                            skip -= 1;
                            false
                        } else {
                            true
                        }
                    }
                })),
        );

        page = page.child(self.render_review_box(cx));
        if !self.tour.stops.is_empty() {
            page = page.child(
                div()
                    .flex()
                    .gap_2()
                    .child(
                        button("start", "Start the tour  (j) →")
                            .border_color(theme::accent())
                            .text_color(theme::accent())
                            .on_click(cx.listener(|this, _, _, cx| this.go(1, cx))),
                    )
                    // Throws the cached tour away and has Claude build a new one.
                    .when(matches!(self.phase, Phase::Ready) && !self.no_ai, |d| {
                        d.child(button("rebuild", "Rebuild tour").on_click(cx.listener(|this, _, _, cx| {
                            this.start_tour(cx);
                            cx.notify();
                        })))
                    }),
            );
        }
        page
    }
}

impl TourApp {
    /// A bar pinned to the top of the diff pane naming the file being
    /// scrolled through. It appears once a hunk's own header has scrolled
    /// out of view and goes away when that hunk ends.
    fn render_pinned_file(&self) -> impl IntoElement + use<> {
        let (hunks, pinned) = (self.hunk_bounds.clone(), self.pinned_file.clone());
        canvas(
            move |bar, window, cx| {
                // Hunks were laid out earlier in this same frame, so this is
                // exact: no lag behind the scroll position.
                let current = hunks
                    .borrow()
                    .iter()
                    .filter(|(_, _, hunk)| hunk.top() < bar.top() && hunk.bottom() > bar.bottom())
                    .last()
                    .map(|(path, header, _)| (path.clone(), header.clone()));
                *pinned.borrow_mut() = current.as_ref().map(|(path, _)| path.clone());
                let (path, header) = current?;
                let mut element = div()
                    .size_full()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_5()
                    .bg(theme::bg_raised())
                    .border_b_1()
                    .border_color(theme::border())
                    .font_family(theme::MONO_FONT)
                    .text_size(sz(11.5))
                    // Clicks on the bar must not reach the diff row under it.
                    .occlude()
                    .child(div().flex_none().text_color(theme::fg()).child(path))
                    .child(div().flex_1().min_w_0().truncate().text_color(theme::muted()).child(header))
                    .into_any_element();
                let space = size(
                    AvailableSpace::Definite(bar.size.width),
                    AvailableSpace::Definite(bar.size.height),
                );
                element.prepaint_as_root(bar.origin, space, window, cx);
                Some(element)
            },
            |_, element, window, cx| {
                if let Some(mut element) = element {
                    element.paint(window, cx);
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(sz(26.))
    }
}

impl Focusable for TourApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TourApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.hunk_bounds.borrow_mut().clear();
        let page = match self.current {
            _ if self.show_explainer => self.render_explainer(cx),
            0 => self.render_overview(cx),
            n => self.render_stop(n - 1, cx),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::bg())
            .text_color(theme::fg())
            .font_family(theme::UI_FONT)
            .text_size(sz(13.))
            .relative()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .child(self.render_topbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .overflow_hidden()
                    .child(self.render_sidebar(cx))
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .child(
                                div()
                                    .id("center")
                                    .size_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.scroll)
                                    .child(
                                        div()
                                            .p_5()
                                            .flex()
                                            .flex_col()
                                            .gap_4()
                                            .children(self.render_superseded(cx))
                                            .child(page),
                                    ),
                            )
                            // After the scroll area, so it is laid out once
                            // every hunk's position is known, and painted on top.
                            .child(self.render_pinned_file()),
                    )
                    .child(self.render_context(cx)),
            )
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
                    .child("q  back to reviews    [ / ]  down / up the stack    j / k  next / previous stop    o  overview    a  ask    e  product explainer    r  refresh comments    click a line to ask or comment    tab  ask ↔ comment    ⌘+ / ⌘−  zoom"),
            )
            // Last, so it covers everything else.
            .children(self.render_lightbox(cx))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};
    use serde_json::json;

    pub(crate) const DIFF: &str = "diff --git a/src/a.rs b/src/a.rs
--- a/src/a.rs
+++ b/src/a.rs
@@ -10,3 +10,4 @@ fn main() {
 let a = 1;
-let b = 2;
+let b = 3;
+let c = 4;
 done();
diff --git a/src/b.rs b/src/b.rs
--- a/src/b.rs
+++ b/src/b.rs
@@ -1 +1 @@
-old();
+new();
";

    pub(crate) fn pr() -> Pr {
        serde_json::from_value(json!({
            "title": "Test PR", "body": "Body", "author": { "login": "octo" },
            "baseRefName": "main", "headRefName": "feature", "headRefOid": "deadbeefdeadbeef",
            "additions": 3, "deletions": 2, "changedFiles": 2, "state": "OPEN", "isDraft": false
        }))
        .unwrap()
    }

    fn open(cx: &mut TestAppContext) -> (Entity<TourApp>, &mut VisualTestContext) {
        // Keep test tours out of the real cache.
        unsafe { std::env::set_var("XDG_CACHE_HOME", std::env::temp_dir().join("pr-tour-test-cache")) };
        cx.update(crate::input::bind_keys);
        let (app, cx) = cx.add_window_view(|window, cx| {
            let args = Args {
                pr: PrRef::parse("acme/api#7").unwrap(),
                repo: Some(std::env::temp_dir()),
                model: None,
                refresh: true,
                no_ai: true,
            };
            let mut app = TourApp::new(args, window, cx);
            app.on_pr_loaded(Ok((pr(), DIFF.to_string())), cx);
            app
        });
        cx.update(|window, cx| window.focus(&app.focus_handle(cx)));
        cx.run_until_parked();
        (app, cx)
    }

    fn click(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} is not on screen"));
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.run_until_parked();
    }

    fn real_tour() -> Event {
        Event::Done {
            text: String::new(),
            session_id: "sess-1".into(),
            structured: Some(json!({
                "summary": "Bumps `b` and adds `c`.",
                "context": {
                    "ticket": { "key": "ENG-1", "title": "Bump b", "url": "https://x/ENG-1", "status": "In Review", "summary": "Do it." },
                    "docs": [{ "kind": "TDD", "title": "Design", "summary": "How.", "key_points": ["`b` must be 3"] }],
                    "slack": [{ "channel": "eng", "summary": "Agreed on 3." }],
                    "gaps": ["No PRD found."]
                },
                "requirements": [{ "text": "b is 3", "source": "ENG-1", "status": "met", "evidence": "a.rs:11" }],
                "stops": [
                    { "title": "The new call", "narrative": "Swaps `old` for `new`.\n\n```rust\nnew();\n```", "hunks": ["H2"] },
                    { "title": "Constants", "narrative": "Bumps **b**.", "look_for": ["c is used"], "hunks": ["H1"],
                      "suggestions": [
                        { "path": "src/a.rs", "line": 12, "side": "new", "severity": "question", "body": "Is `c` used anywhere?" },
                        { "path": "src/a.rs", "line": 11, "side": "old", "severity": "nit", "body": "Why drop 2?" },
                        { "path": "src/zzz.rs", "line": 99, "side": "new", "severity": "suggestion", "body": "Not in the diff." }
                      ] }
                ]
            })),
        }
    }

    #[gpui::test]
    fn walks_the_fallback_tour_and_drafts_a_comment_on_a_line(cx: &mut TestAppContext) {
        let (app, cx) = open(cx);
        app.read_with(cx, |app, _| {
            assert!(matches!(app.phase, Phase::TourFailed(_)));
            assert_eq!(app.tour.stops.len(), 2, "one stop per file");
            assert_eq!(app.current, 0);
        });

        cx.simulate_keystrokes("j");
        app.read_with(cx, |app, _| assert_eq!(app.current, 1));
        cx.simulate_keystrokes("j j j");
        app.read_with(cx, |app, _| assert_eq!(app.current, 2, "cannot walk past the last stop"));
        cx.simulate_keystrokes("k");
        app.read_with(cx, |app, _| assert_eq!(app.current, 1));

        // Row 2 of src/a.rs is the removed line `let b = 2;` (old line 11).
        click(cx, "row-2");
        app.read_with(cx, |app, _| {
            let c = app.composer.as_ref().expect("clicking a line opens the composer");
            assert_eq!(c.anchor, Anchor::Line { path: "src/a.rs".into(), side: Side::Old, line: 11 });
            assert!(c.mode == Mode::Ask);
        });

        // Typing must go to the input, not trigger j/k navigation.
        cx.simulate_keystrokes("tab");
        cx.simulate_input("just checking");
        app.read_with(cx, |app, _| {
            assert_eq!(app.current, 1);
            assert!(app.composer.as_ref().unwrap().mode == Mode::Comment);
        });
        cx.simulate_keystrokes("enter");
        app.read_with(cx, |app, _| {
            assert!(app.composer.is_none());
            assert_eq!(app.drafts.len(), 1);
            assert_eq!(app.drafts[0].body, "just checking");
            assert_eq!(app.drafts[0].anchor, Anchor::Line { path: "src/a.rs".into(), side: Side::Old, line: 11 });
        });

        // Escape closes without drafting.
        click(cx, "row-3");
        cx.simulate_input("x");
        cx.simulate_keystrokes("escape");
        app.read_with(cx, |app, _| {
            assert!(app.composer.is_none());
            assert_eq!(app.drafts.len(), 1);
        });
    }

    #[gpui::test]
    fn installs_the_real_tour_and_accepts_inline_suggestions(cx: &mut TestAppContext) {
        let (app, cx) = open(cx);
        // A draft made on a placeholder stop survives the swap.
        app.update(cx, |app, cx| {
            app.drafts.push(Draft { anchor: Anchor::Stop(1), body: "general".into(), suggestion: None });
            app.on_tour_event(Event::Activity("Linear · get issue  ENG-1".into()), cx);
            app.on_tour_event(real_tour(), cx);
        });
        cx.run_until_parked();
        app.read_with(cx, |app, _| {
            assert!(matches!(app.phase, Phase::Ready));
            assert_eq!(app.session.as_deref(), Some("sess-1"));
            assert_eq!(app.tour.stops[0].title, "The new call");
            assert_eq!(app.tour.context.ticket.as_ref().unwrap().key, "ENG-1");
            assert_eq!(app.drafts[0].anchor, Anchor::Overview);
            assert_eq!(app.open_suggestions(&app.tour.stops[1]), 3);
        });

        // Stop 2 renders three suggestions: one loose (uid 1), then by row.
        cx.simulate_keystrokes("j j");
        app.read_with(cx, |app, _| assert_eq!(app.current, 2));
        assert!(cx.debug_bounds("accept-1").is_some(), "loose suggestion is listed");
        assert!(cx.debug_bounds("accept-3").is_some(), "both anchored suggestions are inline");

        // uid 2 is the first anchored suggestion in row order: old line 11.
        click(cx, "accept-2");
        app.read_with(cx, |app, _| {
            assert_eq!(app.drafts.len(), 2);
            assert_eq!(app.drafts[1].body, "Why drop 2?");
            assert_eq!(app.drafts[1].anchor, Anchor::Line { path: "src/a.rs".into(), side: Side::Old, line: 11 });
            assert_eq!(app.open_suggestions(&app.tour.stops[1]), 2);
        });
        // The remaining ones renumber; dismiss the loose one.
        click(cx, "dismiss-1");
        app.read_with(cx, |app, _| {
            assert_eq!(app.open_suggestions(&app.tour.stops[1]), 1);
            assert_eq!(app.dismissed.len(), 1);
        });

        // The overview asks for confirmation before anything is posted.
        cx.simulate_keystrokes("o");
        click(cx, "submit");
        app.read_with(cx, |app, _| {
            assert!(matches!(app.submit, Submit::Confirm));
            assert_eq!(app.drafts.len(), 2, "nothing is posted or cleared by the first click");
        });
    }

    #[gpui::test]
    fn suggestions_and_pending_comments_are_editable(cx: &mut TestAppContext) {
        let (app, cx) = open(cx);
        app.update(cx, |app, cx| app.on_tour_event(real_tour(), cx));
        cx.simulate_keystrokes("j j");

        // Edit the first inline suggestion (uid 2, "Why drop 2?") before adding it.
        click(cx, "edit-2");
        app.read_with(cx, |app, cx| {
            let c = app.composer.as_ref().expect("the editor opens");
            assert!(matches!(c.edit, Some(EditTarget::Suggestion(_))));
            assert_eq!(app.input.read(cx).text(), "Why drop 2?", "prefilled with the suggestion");
            assert!(app.drafts.is_empty());
        });
        // Tab does not flip an edit into a question.
        cx.simulate_keystrokes("tab");
        app.read_with(cx, |app, _| assert!(app.composer.as_ref().unwrap().mode == Mode::Comment));
        cx.simulate_input(" It was load-bearing.");
        cx.simulate_keystrokes("shift-enter");
        cx.simulate_input("See ENG-1.");
        cx.simulate_keystrokes("enter");
        app.read_with(cx, |app, _| {
            assert!(app.composer.is_none());
            assert_eq!(app.drafts.len(), 1);
            assert_eq!(app.drafts[0].body, "Why drop 2? It was load-bearing.\nSee ENG-1.");
            assert_eq!(app.drafts[0].anchor, Anchor::Line { path: "src/a.rs".into(), side: Side::Old, line: 11 });
            assert_eq!(app.open_suggestions(&app.tour.stops[1]), 2, "the edited suggestion is now in the review");
        });

        // Escape leaves a suggestion untouched.
        click(cx, "edit-1");
        cx.simulate_input(" junk");
        cx.simulate_keystrokes("escape");
        app.read_with(cx, |app, _| {
            assert_eq!(app.drafts.len(), 1);
            assert_eq!(app.open_suggestions(&app.tour.stops[1]), 2);
            assert_eq!(app.current, 2, "escape closed the editor, not the tour");
        });

        // The pending comment can be edited again, in place.
        click(cx, "edit-draft-0");
        app.read_with(cx, |app, cx| {
            assert_eq!(app.input.read(cx).text(), "Why drop 2? It was load-bearing.\nSee ENG-1.");
        });
        cx.simulate_keystrokes("cmd-a");
        cx.simulate_input("Rewritten.");
        cx.simulate_keystrokes("enter");
        app.read_with(cx, |app, _| {
            assert_eq!(app.drafts.len(), 1, "edited, not duplicated");
            assert_eq!(app.drafts[0].body, "Rewritten.");
        });

        // And from the review list on the overview.
        cx.simulate_keystrokes("o");
        click(cx, "edit-draft-0");
        cx.simulate_input(" Again.");
        cx.simulate_keystrokes("enter");
        app.read_with(cx, |app, _| assert_eq!(app.drafts[0].body, "Rewritten. Again."));

        // Removing a draft while editing one closes the editor.
        click(cx, "edit-draft-0");
        app.update_in(cx, |app, window, cx| app.remove_draft(0, window, cx));
        app.read_with(cx, |app, _| assert!(app.composer.is_none() && app.drafts.is_empty()));
        // Keys reach the tour again rather than an editor that is gone.
        cx.simulate_keystrokes("j");
        app.read_with(cx, |app, _| assert_eq!(app.current, 1));
    }

    #[gpui::test]
    fn shows_its_stack_and_moves_through_it(cx: &mut TestAppContext) {
        use crate::stack::tests::member;
        let (app, cx) = open(cx);
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let events = events.clone();
            cx.subscribe(&app, move |_, event: &TourEvent, _| {
                if let TourEvent::OpenPr { pr, .. } = event {
                    events.borrow_mut().push(pr.number);
                }
            })
            .detach();
        });
        // The test PR is acme/api#7: the middle of a three-PR stack.
        // #6, below this PR, is still waiting on my review.
        let mut members = vec![member(6, "part-1", "main"), member(7, "part-2", "part-1"), member(8, "part-3", "part-2")];
        members[0].requested = true;
        members[1].requested = true;
        let stack = crate::stack::build(members, "main").remove(0);
        app.update(cx, |app, cx| {
            app.set_stack(Some(stack));
            cx.notify();
        });
        cx.run_until_parked();
        app.read_with(cx, |app, _| assert_eq!(app.stack_position().map(|(s, at)| (s.len(), at)), Some((3, 1))));

        // A tour built before the stack was known says so and offers a rebuild.
        app.update(cx, |app, cx| {
            app.on_tour_event(real_tour(), cx);
            app.stack_aware = false;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("rebuild-stack").is_some());
        app.read_with(cx, |app, _| assert!(matches!(app.phase, Phase::Ready)));

        cx.simulate_keystrokes("]");
        cx.simulate_keystrokes("[");
        click(cx, "stack-member-6");
        // The tour says #6 comes first and offers to open it.
        click(cx, "review-first");
        assert_eq!(*events.borrow(), vec![8, 6, 6, 6], "up, down, the bottom PR, then 'review first'");
        // The stack is spelled out for Claude when the tour is built.
        app.read_with(cx, |app, _| {
            let text = app.stack.as_ref().unwrap().describe(&app.pr_ref).unwrap();
            let prompt = tour::build_prompt(&app.pr_ref, app.pr.as_ref().unwrap(), &app.diff, false, Some(&text));
            assert!(prompt.contains("# Stack"));
            assert!(prompt.contains("-> 2/3  #7"));
        });
    }

    #[gpui::test]
    fn the_review_verdict_is_chosen_at_submit(cx: &mut TestAppContext) {
        let (app, cx) = open(cx);
        app.read_with(cx, |app, _| assert_eq!(app.verdict, Verdict::Comment, "commenting is the default"));

        // Approving needs no comments; it still asks before posting.
        click(cx, "verdict-approve");
        click(cx, "submit");
        app.read_with(cx, |app, _| {
            assert_eq!(app.verdict, Verdict::Approve);
            assert!(matches!(app.submit, Submit::Confirm));
            assert!(app.drafts.is_empty());
        });

        // Changing my mind cancels the pending confirmation.
        click(cx, "verdict-changes");
        app.read_with(cx, |app, _| {
            assert_eq!(app.verdict, Verdict::RequestChanges);
            assert!(matches!(app.submit, Submit::Idle));
        });
        // Requesting changes with nothing to change cannot be submitted.
        app.update(cx, |app, cx| app.submit_review(cx));
        app.read_with(cx, |app, _| assert!(matches!(app.submit, Submit::Idle)));

        // With a comment it can, as "request changes".
        app.update(cx, |app, cx| {
            app.drafts.push(Draft { anchor: Anchor::Overview, body: "Needs a test.".into(), suggestion: None });
            cx.notify();
        });
        cx.run_until_parked();
        click(cx, "submit");
        app.read_with(cx, |app, _| {
            assert!(matches!(app.submit, Submit::Confirm));
            assert_eq!(app.verdict.github(), "REQUEST_CHANGES");
            assert_eq!(app.drafts.len(), 1, "still nothing posted before the final confirmation");
        });
    }

    #[gpui::test]
    fn a_review_can_carry_a_summary_comment(cx: &mut TestAppContext) {
        let (app, cx) = open(cx);
        // Nothing to post yet: a plain "comment" review needs something to say.
        app.update(cx, |app, cx| app.submit_review(cx));
        app.read_with(cx, |app, _| assert!(matches!(app.submit, Submit::Idle)));

        click(cx, "add-summary");
        cx.simulate_input("Looks good overall.");
        cx.simulate_keystrokes("shift-enter");
        cx.simulate_input("One question inline.");
        cx.simulate_keystrokes("enter");
        app.read_with(cx, |app, _| {
            assert_eq!(app.summary, "Looks good overall.\nOne question inline.");
            assert!(app.drafts.is_empty(), "the summary is not a line comment");
            assert!(app.composer.is_none());
        });

        // It can be edited, and on its own it is enough to submit.
        click(cx, "edit-summary");
        cx.simulate_input(" Thanks!");
        cx.simulate_keystrokes("enter");
        app.read_with(cx, |app, _| assert_eq!(app.summary, "Looks good overall.\nOne question inline. Thanks!"));
        click(cx, "submit");
        app.read_with(cx, |app, _| assert!(matches!(app.submit, Submit::Confirm)));
    }

    #[gpui::test]
    fn the_product_explainer_is_written_on_request(cx: &mut TestAppContext) {
        let (app, cx) = open(cx);
        // An earlier run of this test leaves its explainer in the test cache.
        app.update(cx, |app, _| app.explain = Explain::None);
        // `e` opens the page; nothing is asked of Claude until the button.
        cx.simulate_keystrokes("e");
        app.read_with(cx, |app, _| {
            assert!(app.show_explainer);
            assert!(matches!(app.explain, Explain::None));
        });
        assert!(cx.debug_bounds("explain").is_some());

        // Claude's progress, then its answer.
        app.update(cx, |app, cx| {
            app.on_explain_event(Event::Activity("Reading the ticket".into()), cx);
        });
        app.read_with(cx, |app, _| assert!(matches!(&app.explain, Explain::Building(note) if note == "Reading the ticket")));
        let answer = serde_json::to_value(crate::explain::tests::sample()).unwrap();
        app.update(cx, |app, cx| {
            app.on_explain_event(
                Event::Done { text: String::new(), structured: Some(answer), session_id: "s".into() },
                cx,
            );
        });
        cx.run_until_parked();
        app.read_with(cx, |app, _| {
            let Explain::Ready(found, images) = &app.explain else { panic!("not ready") };
            assert_eq!(found.sections.len(), 2);
            assert!(found.sections[0].diagram.is_some());
            assert_eq!(images.len(), 2);
            // Cached for this commit and this diff.
            let pr = app.pr.as_ref().unwrap();
            assert_eq!(explain::load_cached(&app.pr_ref, &pr.head_ref_oid, &app.diff).as_ref(), Some(&**found));
        });

        // Moving to a stop leaves the explainer; `e` comes back to it.
        cx.simulate_keystrokes("j");
        app.read_with(cx, |app, _| assert!(!app.show_explainer && app.current == 1));
        cx.simulate_keystrokes("e");
        app.read_with(cx, |app, _| assert!(app.show_explainer));
        cx.simulate_keystrokes("o");
        app.read_with(cx, |app, _| assert!(!app.show_explainer && app.current == 0));

        // An answer that is not the shape asked for says so.
        app.update(cx, |app, cx| {
            app.on_explain_event(Event::Done { text: "sorry".into(), structured: None, session_id: "s".into() }, cx);
        });
        app.read_with(cx, |app, _| assert!(matches!(app.explain, Explain::Failed(_))));
    }

    #[gpui::test]
    fn github_threads_show_inline_and_can_be_answered(cx: &mut TestAppContext) {
        use crate::discussion::{Comment, tests::thread};
        let (app, cx) = open(cx);
        let resolved = discussion::Thread { resolved: true, ..thread("T3", "src/b.rs", Some((Side::New, 1)), "Fixed now\nthanks") };
        app.update(cx, |app, cx| {
            let found = Discussion {
                threads: vec![
                    thread("T1", "src/a.rs", Some((Side::Old, 11)), "Why drop 2?"),
                    // The code moved on: no line to hang it from.
                    thread("T2", "src/b.rs", None, "This was wrong before"),
                    resolved,
                    thread("T4", "docs/gone.md", None, "File no longer in the PR"),
                ],
                conversation: vec![Comment {
                    author: "rev".into(),
                    body: "Needs tests".into(),
                    at: 50,
                    url: "https://github.com/acme/api/pull/7#r1".into(),
                    verdict: Some("CHANGES_REQUESTED".into()),
                    bot: false,
                }],
            };
            app.set_discussion(Ok(found), cx);
        });
        // The fallback tour is one stop per file: a.rs then b.rs.
        app.read_with(cx, |app, _| {
            assert_eq!(app.thread_homes, vec![
                Anchor::Line { path: "src/a.rs".into(), side: Side::Old, line: 11 },
                Anchor::Stop(1),
                Anchor::Line { path: "src/b.rs".into(), side: Side::New, line: 1 },
                Anchor::Overview,
            ]);
            assert_eq!((app.open_threads_in(0), app.open_threads_in(1)), (1, 1), "the resolved one is not counted");
            assert_eq!(app.discussion.unresolved(), 3);
        });

        // On the stop, the thread sits under its line; reply posts to GitHub.
        cx.simulate_keystrokes("j");
        click(cx, "reply-0");
        cx.simulate_input("It was dead code");
        cx.simulate_keystrokes("tab"); // no switching a reply into a question
        cx.simulate_keystrokes("enter");
        app.read_with(cx, |app, _| {
            assert_eq!(app.outbox, vec![Outgoing::Reply { thread: "T1".into(), body: "It was dead code".into() }]);
            assert!(app.composer.is_none() && app.drafts.is_empty(), "a reply is not a pending review comment");
        });
        click(cx, "resolve-0");
        app.read_with(cx, |app, _| {
            assert_eq!(app.outbox[1], Outgoing::Resolve { thread: "T1".into(), resolved: true });
        });

        // Asking Claude from a thread carries the thread along.
        click(cx, "ask-thread-0");
        app.read_with(cx, |app, _| {
            let c = app.composer.as_ref().unwrap();
            assert_eq!(c.about.as_deref(), Some("T1"));
            assert!(c.reply.is_none());
        });
        cx.simulate_keystrokes("escape");

        // A resolved thread is folded until asked for, then offers Unresolve.
        cx.simulate_keystrokes("j");
        assert!(cx.debug_bounds("unfold-2").is_some());
        click(cx, "unfold-2");
        click(cx, "resolve-2");
        app.read_with(cx, |app, _| {
            assert_eq!(app.outbox[2], Outgoing::Resolve { thread: "T3".into(), resolved: false });
        });

        // A new tour re-homes threads; a failed refresh keeps what we had.
        app.update(cx, |app, cx| {
            app.on_tour_event(real_tour(), cx);
            app.set_discussion(Err(anyhow::anyhow!("offline")), cx);
        });
        app.read_with(cx, |app, _| {
            assert_eq!(app.thread_homes[1], Anchor::Stop(0), "b.rs is the first stop of the real tour");
            assert_eq!(app.discussion.threads.len(), 4);
            assert_eq!(app.discussion_error.as_deref(), Some("offline"));
        });
    }

    #[gpui::test]
    fn a_self_review_can_only_comment(cx: &mut TestAppContext) {
        let (app, cx) = open(cx);
        app.update(cx, |app, cx| {
            app.own = true;
            app.verdict = Verdict::Approve; // chosen before we knew, say
            app.current = 0;
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("verdict-comment").is_some());
        app.read_with(cx, |app, _| assert!(app.own));
    }

    #[gpui::test]
    fn hunks_expand_up_and_down_into_the_rest_of_the_file(cx: &mut TestAppContext) {
        let (app, cx) = open(cx);
        let diff = "diff --git a/src/a.rs b/src/a.rs
--- a/src/a.rs
+++ b/src/a.rs
@@ -10,3 +10,4 @@ fn main() {
 let a = 1;
-let b = 2;
+let b = 3;
+let c = 4;
 done();
@@ -40,3 +41,3 @@
 x();
-y();
+z();
 w();
diff --git a/src/new.rs b/src/new.rs
new file mode 100644
--- /dev/null
+++ b/src/new.rs
@@ -0,0 +1 @@
+fresh();
";
        let source: String = (1..=50).map(|i| format!("line{i}();\n")).collect();
        app.update(cx, |app, cx| {
            app.on_pr_loaded(Ok((pr(), diff.to_string())), cx);
            app.tour.stops = vec![Stop {
                title: "All".into(),
                hunks: vec!["H1".into(), "H2".into(), "H3".into()],
                ..Default::default()
            }];
            app.current = 1;
            app.set_source_for_test("src/a.rs", &source);
            cx.notify();
        });
        cx.run_until_parked();
        let left = |cx: &mut VisualTestContext, id: &str, up: bool| {
            app.read_with(cx, |app, _| app.expansion_left(app.diff.hunk(id).unwrap(), up))
        };
        let rows = |cx: &mut VisualTestContext, id: &str, up: bool| {
            app.read_with(cx, |app, _| app.expansion_rows(app.diff.hunk(id).unwrap(), up))
        };
        assert_eq!(left(cx, "H1", true), Some(9));
        assert_eq!(left(cx, "H1", false), Some(27), "up to the next hunk");
        assert_eq!(left(cx, "H2", false), Some(7), "up to the end of the file");
        assert_eq!(left(cx, "H3", true), None, "a new file is already all there");
        assert!(cx.debug_bounds("expand-up-H3").is_none() && cx.debug_bounds("expand-down-H3").is_none());

        // Above the first hunk: the nine lines that exist, numbered alike on both sides.
        click(cx, "expand-up-H1");
        assert_eq!(rows(cx, "H1", true), (1..=9).map(|n| (n, n)).collect::<Vec<_>>());
        assert_eq!(left(cx, "H1", true), Some(0));

        // Below it, twenty at a time; old numbers trail by the line H1 added.
        click(cx, "expand-down-H1");
        assert_eq!(rows(cx, "H1", false), (14..=33).map(|n| (n, n - 1)).collect::<Vec<_>>());
        assert_eq!(left(cx, "H1", false), Some(7));

        // The next hunk can only expand up into what is left between them.
        assert_eq!(left(cx, "H2", true), Some(7));
        click(cx, "expand-up-H2");
        assert_eq!(rows(cx, "H2", true), (34..=40).map(|n| (n, n - 1)).collect::<Vec<_>>());
        assert_eq!((left(cx, "H2", true), left(cx, "H1", false)), (Some(0), Some(0)), "no line shown twice");

        // Below the last hunk, to the end of the file and no further.
        click(cx, "expand-down-H2");
        assert_eq!(rows(cx, "H2", false), (44..=50).map(|n| (n, n - 1)).collect::<Vec<_>>());
        assert_eq!(left(cx, "H2", false), Some(0));
        app.update(cx, |app, cx| app.expand("H2", false, cx));
        assert_eq!(rows(cx, "H2", false).len(), 7);
    }

    #[gpui::test]
    fn the_file_being_scrolled_through_stays_pinned(cx: &mut TestAppContext) {
        let (app, cx) = open(cx);
        // Two long files, so the stop is several screens tall.
        let file = |name: &str| {
            let body: String = (1..=300).map(|i| format!("+let v{i} = {i};\n")).collect();
            format!("diff --git a/{name} b/{name}\n--- /dev/null\n+++ b/{name}\n@@ -0,0 +1,300 @@\n{body}")
        };
        let diff = format!("{}{}", file("src/first.rs"), file("src/second.rs"));
        app.update(cx, |app, cx| {
            app.on_pr_loaded(Ok((pr(), diff)), cx);
            // One stop holding both files.
            app.tour.stops = vec![Stop {
                title: "Both".into(),
                hunks: vec!["H1".into(), "H2".into()],
                ..Default::default()
            }];
            app.current = 1;
            cx.notify();
        });
        cx.run_until_parked();
        let pinned = |cx: &mut VisualTestContext| app.read_with(cx, |app, _| app.pinned_file.borrow().clone());
        let scroll_to = |cx: &mut VisualTestContext, y: f32| {
            app.update(cx, |app, cx| {
                app.scroll.set_offset(point(px(0.), px(-y)));
                cx.notify();
            });
            cx.run_until_parked();
        };
        let (first, second) = app.read_with(cx, |app, _| {
            let hunks = app.hunk_bounds.borrow();
            assert_eq!(hunks.len(), 2);
            (hunks[0].2, hunks[1].2)
        });
        assert!(second.top() > first.bottom() - px(1.), "the files are stacked vertically");
        assert_eq!(pinned(cx), None, "at the top, the file's own header is still visible");

        // Scrolled into the first file, then into the second, then to its end.
        let into = |hunk: Bounds<Pixels>| f32::from(hunk.top() + hunk.size.height / 2.);
        scroll_to(cx, into(first));
        assert_eq!(pinned(cx).as_deref(), Some("src/first.rs"));
        scroll_to(cx, into(second));
        assert_eq!(pinned(cx).as_deref(), Some("src/second.rs"));
        scroll_to(cx, 0.);
        assert_eq!(pinned(cx), None);

        // The overview has no diff, so nothing is pinned there.
        scroll_to(cx, into(first));
        cx.simulate_keystrokes("o");
        assert_eq!(pinned(cx), None);
    }

    #[gpui::test]
    fn shows_requirements_across_the_stack_with_the_prs_that_deliver_them(cx: &mut TestAppContext) {
        let (app, cx) = open(cx);
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|_, cx| {
            let events = events.clone();
            cx.subscribe(&app, move |_, event: &TourEvent, _| {
                if let TourEvent::OpenPr { pr, .. } = event {
                    events.borrow_mut().push(pr.number);
                }
            })
            .detach();
        });
        // The test PR (#7) is the middle of the 6 <- 7 <- 8 stack.
        let stack = crate::stackcheck::tests::stack();
        app.update(cx, |app, cx| {
            app.set_stack(Some(stack.clone()));
            cx.notify();
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("stack-check").is_some(), "offered before any check has run");

        // Progress, then the report, reach the tour through shared state.
        cx.update(|_, cx| stackcheck::set_for_test(&stack, stackcheck::State::Running("Linear · get issue".into()), cx));
        cx.run_until_parked();
        cx.update(|_, cx| {
            stackcheck::set_for_test(&stack, stackcheck::State::Ready(crate::stackcheck::tests::report()), cx)
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("stack-recheck").is_some());
        // Requirement 1 is split across this PR and #8; #8 is a link, this PR is not.
        assert!(cx.debug_bounds("req-1-pr-7").is_some());
        click(cx, "req-1-pr-8");
        click(cx, "req-0-pr-6");
        click(cx, "req-1-pr-7");
        assert_eq!(*events.borrow(), vec![8, 6], "other PRs open; the current one does nothing");

        // A push anywhere in the stack makes the report stale: it is not shown as current.
        let mut pushed = stack.clone();
        pushed.members[2].head = "new".into();
        app.update(cx, |app, cx| {
            assert!(stackcheck::state(&pushed, cx).is_none());
            app.set_stack(Some(pushed));
            cx.notify();
        });
    }

    #[gpui::test]
    fn shows_screenshots_and_videos_in_the_context_panel(cx: &mut TestAppContext) {
        let (app, cx) = open(cx);
        let dir = std::env::temp_dir().join(format!("pr-tour-app-media-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let shot = |name: &str| {
            let path = dir.join(name);
            std::fs::write(&path, crate::media::tests::PNG).unwrap();
            Some(path)
        };
        let item = |kind, url: &str, caption: &str, file, poster| Media {
            kind,
            url: url.into(),
            caption: caption.into(),
            source: "PR description".into(),
            file,
            poster,
        };
        app.update(cx, |app, cx| {
            app.add_media(
                vec![
                    item(Kind::Image, "https://h/before.png?jwt=1", "Before", shot("before.png"), None),
                    item(Kind::Video, "https://h/demo.mp4?jwt=1", "Walkthrough", shot("demo.mp4"), shot("demo.png")),
                    item(Kind::Image, "https://h/after.png?jwt=1", "After", shot("after.png"), None),
                    item(Kind::Image, "https://linear/private.png", "Mockup", None, None),
                ],
                cx,
            );
            // The same upload with a fresh signature is not added twice.
            app.add_media(vec![item(Kind::Image, "https://h/before.png?jwt=2", "Before", None, None)], cx);
        });
        cx.run_until_parked();
        app.read_with(cx, |app, _| {
            assert_eq!(app.media.len(), 4);
            assert_eq!(app.viewable(), vec![0, 2], "the video and the undownloadable image are not in the viewer");
        });
        for i in 0..4 {
            assert!(cx.debug_bounds(Box::leak(format!("media-{i}").into_boxed_str())).is_some());
        }

        // Clicking a screenshot opens it full-size; arrows move between images only.
        click(cx, "media-0");
        app.read_with(cx, |app, _| assert_eq!(app.lightbox, Some(0)));
        assert!(cx.debug_bounds("lightbox").is_some());
        cx.simulate_keystrokes("right");
        app.read_with(cx, |app, _| assert_eq!(app.lightbox, Some(2), "skips the video"));
        cx.simulate_keystrokes("right");
        app.read_with(cx, |app, _| assert_eq!(app.lightbox, Some(0), "wraps around"));
        // Keys go to the viewer, not the tour: j must not change stop.
        cx.simulate_keystrokes("j");
        app.read_with(cx, |app, _| assert_eq!((app.current, app.lightbox), (0, Some(2))));
        // Escape closes the viewer and nothing else.
        cx.simulate_keystrokes("escape");
        app.read_with(cx, |app, _| {
            assert_eq!(app.lightbox, None);
            assert_eq!(app.current, 0);
        });
        // A click anywhere on the open image closes it too.
        click(cx, "media-2");
        click(cx, "lightbox");
        app.read_with(cx, |app, _| assert_eq!(app.lightbox, None));
    }

    #[gpui::test]
    fn streams_answers_into_an_inline_thread(cx: &mut TestAppContext) {
        let (app, cx) = open(cx);
        cx.simulate_keystrokes("j");
        app.update(cx, |app, cx| {
            app.threads.push(Thread {
                anchor: Anchor::Line { path: "src/a.rs".into(), side: Side::New, line: 11 },
                turns: vec![Turn { question: "why 3?".into(), answer: String::new() }],
                session: None,
                busy: true,
                activity: None,
                _task: None,
            });
            app.on_thread_event(0, Event::Activity("Read  src/a.rs".into()), cx);
            app.on_thread_event(0, Event::Text("Because ".into()), cx);
            app.on_thread_event(0, Event::Text("the ticket says so.".into()), cx);
        });
        cx.run_until_parked();
        app.read_with(cx, |app, _| {
            assert_eq!(app.threads[0].turns[0].answer, "Because the ticket says so.");
            assert!(app.threads[0].busy);
        });
        app.update(cx, |app, cx| {
            app.on_thread_event(
                0,
                Event::Done {
                    text: "Because the ticket says so.\n\nSuggested comment: Please link ENG-1.".into(),
                    structured: None,
                    session_id: "fork-1".into(),
                },
                cx,
            );
        });
        cx.run_until_parked();
        app.read_with(cx, |app, _| {
            assert!(!app.threads[0].busy);
            assert_eq!(app.threads[0].session.as_deref(), Some("fork-1"));
        });
    }
}
