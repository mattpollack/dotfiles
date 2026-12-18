//! The single window. It shows either the review board or one PR's tour and
//! switches between them in place.
//!
//! Tours stay alive while the board is showing, so going back to the board
//! and returning to a PR keeps its drafts, question threads and any answer
//! Claude is still writing.

use std::collections::{HashMap, HashSet, VecDeque};

use gpui::{App, Context, Entity, Focusable, KeyBinding, Window, actions, div, prelude::*, px};

use crate::{
    app::{Args, TourApp, TourEvent},
    board::{Board, BoardEvent, Prep},
    github::PrRef,
    triage,
};

actions!(pr_tour, [ZoomIn, ZoomOut, ZoomReset]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-=", ZoomIn, None),
        KeyBinding::new("cmd-+", ZoomIn, None),
        KeyBinding::new("cmd--", ZoomOut, None),
        KeyBinding::new("cmd-0", ZoomReset, None),
    ]);
}

/// How many tours Claude builds at the same time; the rest wait their turn.
const MAX_PARALLEL: usize = 3;

const ZOOM_STEP: f32 = 0.1;
const ZOOM_RANGE: (f32, f32) = (0.6, 2.4);

fn zoom_path() -> std::path::PathBuf {
    triage::state_dir().join("zoom")
}

fn load_zoom() -> f32 {
    std::fs::read_to_string(zoom_path())
        .ok()
        .and_then(|raw| raw.trim().parse::<f32>().ok())
        .filter(|z| z.is_finite())
        .map(|z| z.clamp(ZOOM_RANGE.0, ZOOM_RANGE.1))
        .unwrap_or(1.0)
}

pub struct Shell {
    model: Option<String>,
    board: Entity<Board>,
    /// The board loads the first time it is shown.
    board_started: bool,
    tours: HashMap<String, Entity<TourApp>>,
    /// Tours waiting for a build slot, in the order they were asked for.
    queue: VecDeque<(String, Args)>,
    /// Tours Claude is building right now.
    building: HashSet<String>,
    /// Key of the tour on screen; `None` shows the board.
    current: Option<String>,
    /// Interface scale; 1.0 is 100%. Remembered between runs.
    zoom: f32,
    /// Whether new tours fetch their PR straight away (off in tests).
    autoload: bool,
}

impl Shell {
    /// `open` is the PR to start on; without one the board is shown.
    pub fn new(
        model: Option<String>,
        open: Option<Args>,
        prepare: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let board = cx.new(|cx| Board::new(prepare, window, cx));
        cx.subscribe_in(&board, window, Self::on_board_event).detach();
        cx.default_global::<crate::stackcheck::Checks>().model = model.clone();
        let mut shell = Shell {
            model,
            board,
            board_started: false,
            tours: HashMap::new(),
            queue: VecDeque::new(),
            building: HashSet::new(),
            current: None,
            zoom: load_zoom(),
            autoload: true,
        };
        shell.apply_zoom(window, cx);
        match open {
            Some(args) => {
                let key = format!("{}#{}", args.pr.slug(), args.pr.number);
                shell.show_tour(key, args, window, cx);
                // Watch the queue from the start, so a push to this PR is
                // noticed even if the board is never opened.
                shell.board_started = true;
                shell.board.update(cx, |board, cx| board.start(cx));
            }
            None => shell.show_board(window, cx),
        }
        shell
    }

    /// Every size in the interface is in rems, so scaling the rem size
    /// scales text, spacing and column widths together.
    fn apply_zoom(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.set_rem_size(px(16. * self.zoom));
        cx.notify();
    }

    fn set_zoom(&mut self, zoom: f32, window: &mut Window, cx: &mut Context<Self>) {
        // Round to the step so repeated presses land back on exactly 100%.
        let zoom = (zoom / ZOOM_STEP).round() * ZOOM_STEP;
        self.zoom = zoom.clamp(ZOOM_RANGE.0, ZOOM_RANGE.1);
        let path = zoom_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, format!("{:.1}", self.zoom));
        self.apply_zoom(window, cx);
    }

    fn zoom_in(&mut self, _: &ZoomIn, window: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(self.zoom + ZOOM_STEP, window, cx);
    }

    fn zoom_out(&mut self, _: &ZoomOut, window: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(self.zoom - ZOOM_STEP, window, cx);
    }

    fn zoom_reset(&mut self, _: &ZoomReset, window: &mut Window, cx: &mut Context<Self>) {
        self.set_zoom(1.0, window, cx);
    }

    fn show_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.current = None;
        if !self.board_started {
            self.board_started = true;
            self.board.update(cx, |board, cx| board.start(cx));
        }
        window.focus(&self.board.focus_handle(cx));
        window.set_window_title("pr-tour · Reviews");
        cx.notify();
    }

    /// Tours are keyed by commit: after a push, the PR gets a fresh tour
    /// rather than the one built for the old diff.
    fn tour_key(pr: &PrRef, head: &str) -> String {
        format!("{}#{}@{head}", pr.slug(), pr.number)
    }

    /// The board's key for a tour (`owner/repo#n`).
    fn card_key(tour_key: &str) -> &str {
        tour_key.split('@').next().unwrap_or(tour_key)
    }

    fn tour_args(&self, pr: &PrRef) -> Args {
        Args { pr: pr.clone(), repo: None, model: self.model.clone(), refresh: false, no_ai: false }
    }

    fn set_prep(&mut self, tour_key: &str, prep: Prep, cx: &mut Context<Self>) {
        let key = Self::card_key(tour_key).to_string();
        self.board.update(cx, |board, cx| board.set_prep(&key, prep, cx));
    }

    /// The tour for `key`, created (and its build started) if need be.
    fn ensure_tour(&mut self, key: &str, args: Args, window: &mut Window, cx: &mut Context<Self>) -> Entity<TourApp> {
        if let Some(tour) = self.tours.get(key) {
            return tour.clone();
        }
        let autoload = self.autoload;
        let tour = cx.new(|cx| TourApp::new(args, window, cx));
        // Subscribe before loading so no progress is missed.
        cx.subscribe_in(&tour, window, {
            let key = key.to_string();
            move |this, _, event, window, cx| this.on_tour_event(&key, event, window, cx)
        })
        .detach();
        self.tours.insert(key.to_string(), tour.clone());
        self.building.insert(key.to_string());
        self.set_prep(key, Prep::Building(String::new()), cx);
        if autoload {
            tour.update(cx, |tour, cx| tour.load(cx));
        }
        tour
    }

    /// Build a tour in the background without leaving the board.
    fn prepare(&mut self, key: String, args: Args, window: &mut Window, cx: &mut Context<Self>) {
        if self.tours.contains_key(&key) || self.queue.iter().any(|(k, _)| *k == key) {
            return;
        }
        self.set_prep(&key, Prep::Queued, cx);
        self.queue.push_back((key, args));
        self.pump(window, cx);
    }

    /// Start queued builds while there are free slots.
    fn pump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        while self.building.len() < MAX_PARALLEL {
            let Some((key, args)) = self.queue.pop_front() else { break };
            self.ensure_tour(&key, args, window, cx);
        }
    }

    fn show_tour(&mut self, key: String, args: Args, window: &mut Window, cx: &mut Context<Self>) {
        let title = format!("pr-tour · {}#{}", args.pr.slug(), args.pr.number);
        // Opening a PR that is still waiting in the queue starts it now.
        self.queue.retain(|(k, _)| *k != key);
        let tour = self.ensure_tour(&key, args, window, cx);
        self.current = Some(key);
        window.focus(&tour.focus_handle(cx));
        window.set_window_title(&title);
        cx.notify();
    }

    fn on_board_event(
        &mut self,
        _: &Entity<Board>,
        event: &BoardEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            BoardEvent::Open { pr, head } => {
                self.show_tour(Self::tour_key(pr, head), self.tour_args(pr), window, cx);
            }
            BoardEvent::Prepare { pr, head } => {
                self.prepare(Self::tour_key(pr, head), self.tour_args(pr), window, cx);
            }
            // Tours already open for this PR describe the old code: say so.
            BoardEvent::Pushed { pr, head } => {
                let card = format!("{}#{}", pr.slug(), pr.number);
                let current = Self::tour_key(pr, head);
                // A queued build for the old commit is no longer wanted.
                self.queue.retain(|(key, _)| Self::card_key(key) != card || *key == current);
                for (key, tour) in &self.tours {
                    if Self::card_key(key) == card && *key != current {
                        tour.update(cx, |tour, cx| tour.set_superseded(head.clone(), cx));
                    }
                }
            }
        }
    }

    fn on_tour_event(&mut self, key: &str, event: &TourEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            TourEvent::Back => self.show_board(window, cx),
            // Moving through a stack from inside a tour. If that PR is on my
            // board, this counts as opening it, same as from the board.
            TourEvent::OpenPr { pr, head } => {
                let card = format!("{}#{}", pr.slug(), pr.number);
                self.board.update(cx, |board, cx| board.mark_started(&card, cx));
                self.show_tour(Self::tour_key(pr, head), self.tour_args(pr), window, cx);
            }
            // A posted review changes the PR's state on GitHub: have the
            // board pick it up now rather than at the next poll.
            TourEvent::ReviewPosted => {
                if self.board_started {
                    self.board.update(cx, |board, cx| board.refresh(cx));
                }
            }
            TourEvent::Progress(note) => {
                if self.building.contains(key) {
                    self.set_prep(key, Prep::Building(note.clone()), cx);
                }
            }
            TourEvent::Settled { ok } => {
                self.building.remove(key);
                self.set_prep(key, if *ok { Prep::Ready } else { Prep::Failed }, cx);
                // A slot is free: start the next queued tour.
                self.pump(window, cx);
            }
        }
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tour = self.current.as_ref().and_then(|key| self.tours.get(key)).cloned();
        div()
            .size_full()
            .on_action(cx.listener(Self::zoom_in))
            .on_action(cx.listener(Self::zoom_out))
            .on_action(cx.listener(Self::zoom_reset))
            .map(|root| match tour {
                Some(tour) => root.child(tour),
                None => root.child(self.board.clone()),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::triage::{Card, tests::{card, reviewed}};
    use gpui::{TestAppContext, VisualTestContext};

    fn open(cx: &mut TestAppContext) -> (Entity<Shell>, &mut VisualTestContext) {
        let dir = std::env::temp_dir().join(format!("pr-tour-shell-test-{}", std::process::id()));
        unsafe {
            std::env::set_var("XDG_STATE_HOME", &dir);
            std::env::set_var("XDG_CACHE_HOME", &dir);
        }
        cx.update(crate::input::bind_keys);
        cx.update(bind_keys);
        let (shell, cx) = cx.add_window_view(|window, cx| {
            let mut shell = Shell::new(None, None, false, window, cx);
            shell.autoload = false;
            shell
        });
        shell.update(cx, |shell, cx| {
            shell.board.update(cx, |board, cx| {
                board.load_for_test(vec![card(1), reviewed(2, "COMMENTED", "old")], cx)
            })
        });
        cx.run_until_parked();
        (shell, cx)
    }

    #[gpui::test]
    fn opens_a_pr_in_place_and_returns_to_the_board(cx: &mut TestAppContext) {
        let (shell, cx) = open(cx);
        shell.read_with(cx, |s, _| assert!(s.current.is_none(), "starts on the board"));
        assert!(cx.debug_bounds("card-1").is_some());

        // Enter opens the selected card (the re-review, #2) in the same window.
        cx.simulate_keystrokes("enter");
        let first = shell.read_with(cx, |s, _| {
            assert_eq!(s.current.as_deref(), Some("acme/api#2@aaa"));
            s.tours["acme/api#2@aaa"].entity_id()
        });
        assert!(cx.debug_bounds("back-to-board").is_some());

        // Keys now go to the tour: `j` must not move the board's selection.
        cx.simulate_keystrokes("j");
        // `q` goes back, and the board has keyboard focus again.
        cx.simulate_keystrokes("q");
        shell.read_with(cx, |s, _| assert!(s.current.is_none()));
        assert!(cx.debug_bounds("card-1").is_some());
        let selected = |cx: &mut VisualTestContext| {
            shell.read_with(cx, |s, cx| s.board.read(cx).selected_key())
        };
        assert_eq!(selected(cx).as_deref(), Some("acme/api#2"));
        cx.simulate_keystrokes("h");
        assert_eq!(selected(cx).as_deref(), Some("acme/api#1"), "the board handles keys again");

        // Reopening the same PR resumes the same tour rather than starting over.
        cx.simulate_keystrokes("l enter");
        shell.read_with(cx, |s, _| {
            assert_eq!(s.tours.len(), 1);
            assert_eq!(s.tours["acme/api#2@aaa"].entity_id(), first);
        });

        // The back button works too, and a second PR gets its own tour.
        let back = cx.debug_bounds("back-to-board").unwrap().center();
        cx.simulate_click(back, gpui::Modifiers::default());
        cx.simulate_keystrokes("h enter");
        shell.read_with(cx, |s, _| {
            assert_eq!(s.current.as_deref(), Some("acme/api#1@aaa"));
            assert_eq!(s.tours.len(), 2);
        });
    }

    #[gpui::test]
    fn escape_closes_the_composer_before_it_leaves_the_tour(cx: &mut TestAppContext) {
        let (shell, cx) = open(cx);
        cx.simulate_keystrokes("enter");
        // While the PR is still loading there is nothing to ask about.
        cx.simulate_keystrokes("a escape");
        shell.read_with(cx, |s, _| assert!(s.current.is_none(), "no invisible composer swallows the key"));

        cx.simulate_keystrokes("enter");
        shell.update(cx, |s, cx| {
            let tour = s.tours[s.current.as_ref().unwrap()].clone();
            tour.update(cx, |tour, cx| {
                tour.on_pr_loaded(Ok((crate::app::tests::pr(), crate::app::tests::DIFF.into())), cx)
            });
        });
        cx.run_until_parked();
        cx.simulate_keystrokes("a");
        cx.simulate_input("half a question");
        cx.simulate_keystrokes("escape");
        shell.read_with(cx, |s, _| assert!(s.current.is_some(), "first escape only closes the composer"));
        cx.simulate_keystrokes("escape");
        shell.read_with(cx, |s, _| assert!(s.current.is_none(), "second escape returns to the board"));
    }

    #[gpui::test]
    fn cmd_plus_and_minus_zoom_the_whole_interface(cx: &mut TestAppContext) {
        let (shell, cx) = open(cx);
        let rem = |cx: &mut VisualTestContext| cx.update(|window, _| window.rem_size());
        let card_width = |cx: &mut VisualTestContext| cx.debug_bounds("card-1").unwrap().size;
        assert_eq!(rem(cx), px(16.));
        let before = card_width(cx);

        cx.simulate_keystrokes("cmd-= cmd-=");
        shell.read_with(cx, |s, _| assert!((s.zoom - 1.2).abs() < 1e-4));
        assert!((rem(cx) - px(19.2)).abs() < px(0.01));
        assert!(card_width(cx).height > before.height, "cards grow with the zoom");

        // It applies inside a tour too, and survives switching views.
        cx.simulate_keystrokes("enter cmd--");
        shell.read_with(cx, |s, _| {
            assert!(s.current.is_some());
            assert!((s.zoom - 1.1).abs() < 1e-4);
        });
        cx.simulate_keystrokes("q cmd-0");
        assert_eq!(rem(cx), px(16.));
        assert_eq!(card_width(cx), before);
        assert_eq!(load_zoom(), 1.0, "the level is remembered");

        // Clamped at both ends.
        cx.simulate_keystrokes("cmd-- cmd-- cmd-- cmd-- cmd-- cmd-- cmd--");
        shell.read_with(cx, |s, _| assert!((s.zoom - ZOOM_RANGE.0).abs() < 1e-4));
        cx.simulate_keystrokes("cmd-0");
    }

    #[gpui::test]
    fn prepares_tours_in_the_background_a_few_at_a_time(cx: &mut TestAppContext) {
        let (shell, cx) = open(cx);
        // Five PRs waiting on me.
        shell.update(cx, |shell, cx| {
            shell.board.update(cx, |board, cx| {
                board.load_for_test((1..=5).map(|n| Card { created: n as i64, ..card(n) }).collect(), cx)
            })
        });
        cx.run_until_parked();
        let prep = |cx: &mut VisualTestContext, n: u64| {
            shell.read_with(cx, |s, cx| s.board.read(cx).prep(&format!("acme/api#{n}")).cloned())
        };
        let settle = |cx: &mut VisualTestContext, n: u64, ok: bool| {
            shell.update(cx, |s, cx| {
                let tour = s.tours[&format!("acme/api#{n}@aaa")].clone();
                tour.update(cx, |_, cx| cx.emit(TourEvent::Settled { ok }));
            });
            cx.run_until_parked();
        };

        // Shift-P queues everything; three start, two wait, and I stay on the board.
        cx.simulate_keystrokes("shift-p");
        shell.read_with(cx, |s, _| {
            assert!(s.current.is_none(), "preparing does not leave the board");
            assert_eq!(s.building.len(), 3);
            assert_eq!(s.queue.len(), 2);
        });
        assert_eq!(prep(cx, 1), Some(Prep::Building(String::new())));
        assert_eq!(prep(cx, 4), Some(Prep::Queued));
        let waiting = shell.read_with(cx, |s, cx| s.board.read(cx).unprepared_for_test());
        assert!(waiting.is_empty(), "nothing left to queue");
        // The board still has the keyboard: preparing did not steal focus.
        // (#2 was already selected, so `j` moves to #3.)
        cx.simulate_keystrokes("j");
        shell.read_with(cx, |s, cx| assert_eq!(s.board.read(cx).selected_key().as_deref(), Some("acme/api#3")));

        // Progress shows on the card; finishing one starts the next in line.
        shell.update(cx, |s, cx| {
            let tour = s.tours["acme/api#1@aaa"].clone();
            tour.update(cx, |_, cx| cx.emit(TourEvent::Progress("Linear · get issue  ENG-1".into())));
        });
        cx.run_until_parked();
        assert_eq!(prep(cx, 1), Some(Prep::Building("Linear · get issue  ENG-1".into())));
        settle(cx, 1, true);
        assert_eq!(prep(cx, 1), Some(Prep::Ready));
        assert_eq!(prep(cx, 4), Some(Prep::Building(String::new())));
        assert_eq!(prep(cx, 5), Some(Prep::Queued));
        shell.read_with(cx, |s, _| assert_eq!((s.building.len(), s.queue.len()), (3, 1)));

        // Opening a queued PR jumps the queue and reuses that same tour later.
        cx.simulate_keystrokes("j j enter");
        shell.read_with(cx, |s, _| {
            assert_eq!(s.current.as_deref(), Some("acme/api#5@aaa"));
            assert!(s.queue.is_empty());
            assert_eq!(s.tours.len(), 5);
        });
        cx.simulate_keystrokes("q");

        // A failed build is marked and can be queued again; preparing never
        // moved a card out of Inbox (only opening #5 did).
        settle(cx, 2, false);
        assert_eq!(prep(cx, 2), Some(Prep::Failed));
        shell.read_with(cx, |s, cx| {
            let board = s.board.read(cx);
            assert_eq!(board.column_len(triage::Column::Inbox), 4);
            assert_eq!(board.column_len(triage::Column::InReview), 1);
        });
    }

    #[gpui::test]
    fn a_push_flags_the_open_tour_and_prepares_the_new_one(cx: &mut TestAppContext) {
        let (shell, cx) = open(cx);
        // Open #1 and let its tour finish, so the board knows it had one.
        cx.simulate_keystrokes("h enter");
        shell.update(cx, |s, cx| {
            let tour = s.tours["acme/api#1@aaa"].clone();
            tour.update(cx, |tour, cx| {
                tour.on_pr_loaded(Ok((crate::app::tests::pr(), crate::app::tests::DIFF.into())), cx);
                cx.emit(TourEvent::Settled { ok: true });
            });
        });
        cx.run_until_parked();
        shell.read_with(cx, |s, cx| assert!(s.tours["acme/api#1@aaa"].read(cx).superseded().is_none()));

        // The author pushes while I am reading it.
        shell.update(cx, |s, cx| {
            s.board.update(cx, |board, cx| {
                board.refresh_for_test(vec![Card { head: "bbb".into(), ..card(1) }, reviewed(2, "COMMENTED", "old")], cx)
            })
        });
        cx.run_until_parked();
        shell.read_with(cx, |s, cx| {
            assert_eq!(s.current.as_deref(), Some("acme/api#1@aaa"), "I am not yanked off the old tour");
            assert_eq!(s.tours["acme/api#1@aaa"].read(cx).superseded(), Some("bbb"));
            assert!(s.tours.contains_key("acme/api#1@bbb"), "a tour of the new code is being built");
            assert!(s.building.contains("acme/api#1@bbb"));
        });

        // The banner takes me to it.
        let button = cx.debug_bounds("open-updated").expect("the banner is shown").center();
        cx.simulate_click(button, gpui::Modifiers::default());
        cx.run_until_parked();
        shell.read_with(cx, |s, _| assert_eq!(s.current.as_deref(), Some("acme/api#1@bbb")));
    }
}
