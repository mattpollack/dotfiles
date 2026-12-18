//! Terminals in the app: starting them, and which one has the keyboard.
//!
//! The text input is where typing goes. `cmd-t`, or a click, hands the keys to
//! one terminal in the view in front; `cmd-t` again, a click on the input, or
//! anything that covers or hides that view takes them back.

use gpui::{FocusHandle, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ScrollWheelEvent};
use serde_json::json;
use smol::channel::{Receiver, Sender};

use super::*;
use crate::{
    host::{Job, TerminalDo},
    terminal::{self, News, Screen, Status},
};

/// At most this often, however much is printed.
const FRAME: Duration = Duration::from_millis(16);

pub(super) struct Terminals {
    news: Sender<News>,
    focus: FocusHandle,
    /// The terminal being typed into.
    typing: Option<(String, String)>,
    /// Whether `focus` has been given the keyboard for it.
    focused: bool,
}

impl Terminals {
    pub fn new(cx: &mut Context<Genie>) -> Self {
        let (news, heard): (_, Receiver<News>) = smol::channel::unbounded();
        cx.spawn(async move |this, cx| {
            while let Ok(first) = heard.recv().await {
                let mut all = vec![first];
                while let Ok(next) = heard.try_recv() {
                    all.push(next);
                }
                if this.update(cx, |this, cx| this.terminals_changed(all, cx)).is_err() {
                    break;
                }
                cx.background_executor().timer(FRAME).await;
            }
        })
        .detach();
        Terminals { news, focus: cx.focus_handle(), typing: None, focused: false }
    }
}

impl Genie {
    fn terminals_changed(&mut self, news: Vec<News>, cx: &mut Context<Self>) {
        for (serial, event) in news {
            let Some((owner, terminal)) = terminal::by_serial(serial) else { continue };
            let in_front = self.front().as_ref() == Some(&owner);
            let titled = matches!(event, alacritty_terminal::event::Event::Title(_));
            if terminal.hear(event) {
                let Status::Ended(code) = terminal.status() else { continue };
                let detail = json!({ "id": terminal.id, "code": code });
                self.with(&owner, cx, |e| e.event("terminal_ended", &detail));
            }
            if in_front {
                if titled {
                    self.refresh(cx); // its view may show the title
                }
                cx.notify();
            }
        }
    }

    /// Those in the view in front, in the order it has them.
    fn terminals_shown(&self) -> Vec<String> {
        if self.platform.menu.is_some() || self.palette().is_some() || self.front().is_none() {
            return vec![];
        }
        self.view.as_ref().map(|v| v.terminals().into_iter().map(String::from).collect()).unwrap_or_default()
    }

    /// The terminal that cmd-t types into.
    fn terminal_in_front(&self) -> Option<(String, String)> {
        let owner = self.front()?;
        let alive = |id: &String| terminal::get(&owner, id).is_some_and(|t| t.running());
        let shown = self.terminals_shown();
        let id = terminal::current(&owner)
            .filter(|id| shown.contains(id) && alive(id))
            .or_else(|| shown.into_iter().find(alive))?;
        Some((owner, id))
    }

    /// Whether cmd-t would do anything, and what.
    pub(super) fn terminal_key(&self) -> Option<&'static str> {
        match self.typing_in_terminal() {
            true => Some("Back to the input"),
            false => self.terminal_in_front().map(|_| "Type in terminal"),
        }
    }

    pub(super) fn typing_in_terminal(&self) -> bool {
        self.terminals.typing.is_some()
    }

    pub(super) fn toggle_terminal(&mut self, cx: &mut Context<Self>) {
        self.terminals.typing = match self.terminals.typing {
            Some(_) => None,
            None => self.terminal_in_front(),
        };
        cx.notify();
    }

    /// Settle who has the keyboard. Runs before every frame, so nothing that
    /// changes what is in front has to think of it.
    pub(super) fn sync_terminal_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = &self.terminals;
        if let Some((owner, id)) = &t.typing {
            let shown = self.front().as_ref() == Some(owner) && self.terminals_shown().contains(id);
            let alive = terminal::get(owner, id).is_some_and(|t| t.running());
            let left = t.focused && !t.focus.is_focused(window);
            if !shown || !alive || left {
                self.terminals.typing = None;
            }
        }
        match (self.terminals.typing.is_some(), self.terminals.focused) {
            (true, false) => window.focus(&self.terminals.focus),
            (false, true) if self.terminals.focus.is_focused(window) => {
                window.focus(&self.input.focus_handle(cx))
            }
            (now, before) if now == before => return,
            _ => {}
        }
        self.terminals.focused = self.terminals.typing.is_some();
        self.sync_placeholder(cx);
    }

    #[cfg(test)]
    pub(super) fn input_placeholder_for_test(&self) -> String {
        self.terminal_placeholder().unwrap_or_default()
    }

    pub(super) fn terminal_placeholder(&self) -> Option<String> {
        let (owner, id) = self.terminals.typing.as_ref()?;
        let title = terminal::get(owner, id)?.title();
        Some(format!("Typing in {title}. ⌘T to come back"))
    }

    // ---- what extensions ask for ----------------------------------------

    /// Whether this is worth asking the person about, or doing, at all.
    pub(super) fn job_is_needed(&self, name: &str, job: &Job) -> bool {
        match job {
            // So that `on_open` can just start what it needs.
            Job::Start { id, .. } => {
                let same = |p: &Pending| {
                    p.extension == name && matches!(&p.run.job, Some(Job::Start { id: other, .. }) if other == id)
                };
                terminal::get(name, id).is_none_or(|t| !t.running()) && !self.pending.iter().any(same)
            }
            Job::Send { id, .. } => terminal::get(name, id).is_some_and(|t| t.running()),
        }
    }

    /// The version that was allowed to start a terminal may type into it.
    pub(super) fn may_send(&self, name: &str, source: &str, job: &Job) -> bool {
        match job {
            Job::Send { id, .. } => terminal::get(name, id).is_some_and(|t| *t.source.borrow() == source),
            Job::Start { .. } => false,
        }
    }

    pub(super) fn do_job(&mut self, name: &str, source: &str, argv: Vec<String>, job: Job, cx: &mut Context<Self>) {
        match job {
            Job::Start { id, cwd } => {
                let started = terminal::start(name, &id, source, argv, cwd, self.terminals.news.clone());
                if let Err(error) = started {
                    self.fault = Some(format!("{name}.lua: terminal `{id}`: {error}"));
                }
                self.refresh(cx);
            }
            Job::Send { id, text } => {
                if let Some(terminal) = terminal::get(name, &id) {
                    *terminal.source.borrow_mut() = source.to_string();
                    terminal.send(&text);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn terminal_do(&mut self, name: &str, what: TerminalDo, cx: &mut Context<Self>) {
        match what {
            TerminalDo::Stop(id) => terminal::stop(name, &id),
            TerminalDo::Select(id) => {
                terminal::select(name, &id);
                // Keys already going to one of its terminals follow.
                if self.terminals.typing.as_ref().is_some_and(|(owner, _)| owner == name) {
                    self.terminals.typing = Some((name.to_string(), id));
                    self.sync_placeholder(cx);
                }
            }
            TerminalDo::Focus(id) => {
                terminal::select(name, &id);
                // If it is not in front by the next frame, this comes to nothing.
                self.terminals.typing = Some((name.to_string(), id));
            }
        }
        cx.notify();
    }

    // ---- drawing --------------------------------------------------------

    pub(super) fn draw_terminal(
        &self,
        owner: &str,
        id: &str,
        rows: Option<u16>,
        grow: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let typing = self.terminals.typing.as_ref().is_some_and(|(o, i)| o == owner && i == id);
        let several = self.terminals_shown().len() > 1;
        let current = several && self.terminal_in_front().is_some_and(|(_, i)| i == id);
        let frame = div()
            .id(SharedString::from(format!("terminal-{id}")))
            .debug_selector(|| format!("terminal-{id}"))
            .relative()
            .min_w_0()
            .min_h_0()
            .map(|mut d| match rows {
                Some(_) => d.flex_none(),
                None => {
                    d = d.flex_1();
                    d.style().flex_grow = Some(grow);
                    d
                }
            })
            .border_1()
            .rounded_md()
            .overflow_hidden()
            .bg(theme::bg_dark())
            .border_color(match (typing, current) {
                (true, _) => theme::aqua(),
                (false, true) => theme::faint(),
                _ => theme::border(),
            });
        let label = |text: String| {
            div()
                .absolute()
                .bottom_1()
                .right_1()
                .px_2()
                .rounded_md()
                .bg(theme::bg_raised())
                .text_size(theme::sz(11.))
                .text_color(theme::muted())
                .child(text)
        };
        let Some(terminal) = terminal::get(owner, id) else {
            return frame.when(rows.is_some(), |d| d.h(theme::sz(40.))).child(label("Not running".into())).into_any_element();
        };
        let (name, at) = (owner.to_string(), id.to_string());
        let (down, moved, up, wheel, pressed) =
            (terminal.clone(), terminal.clone(), terminal.clone(), terminal.clone(), terminal.clone());
        let ended = match terminal.status() {
            Status::Running => None,
            Status::Ended(Some(0)) => Some("Finished".to_string()),
            Status::Ended(Some(code)) => Some(format!("Ended with code {code}")),
            Status::Ended(None) => Some("Stopped".into()),
        };
        frame
            .cursor(gpui::CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                let same = typing && terminal::current(&name).as_ref() == Some(&at);
                terminal::select(&name, &at);
                if !same {
                    // Already focused on another: only the target changes.
                    this.terminals.typing = Some((name.clone(), at.clone()));
                    this.sync_placeholder(cx);
                }
                down.mouse_down(e.position, e.click_count, e.modifiers.shift);
                cx.notify();
            }))
            .on_mouse_move(cx.listener(move |_, e: &MouseMoveEvent, _, cx| {
                if moved.mouse_move(e.position) {
                    cx.notify();
                }
            }))
            .on_mouse_up(MouseButton::Left, {
                let up = up.clone();
                cx.listener(move |_, e: &MouseUpEvent, _, _| up.mouse_up(e.position))
            })
            .on_mouse_up_out(MouseButton::Left, cx.listener(move |_, e: &MouseUpEvent, _, _| up.mouse_up(e.position)))
            .on_scroll_wheel(cx.listener(move |_, e: &ScrollWheelEvent, _, cx| {
                cx.stop_propagation();
                wheel.scroll(e.delta.pixel_delta(px(16.)).y, e.position, e.modifiers.shift);
                cx.notify();
            }))
            .when(typing, |d| {
                d.key_context("Terminal").track_focus(&self.terminals.focus).on_key_down(cx.listener(
                    move |_, e: &gpui::KeyDownEvent, _, cx| {
                        match e.keystroke.unparse().as_str() {
                            "cmd-c" => {
                                if let Some(text) = pressed.selected() {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                }
                            }
                            "cmd-v" => {
                                if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
                                    pressed.paste(&text);
                                }
                            }
                            // Those with cmd go on to shortcuts.
                            _ if !pressed.press(&e.keystroke) => return,
                            _ => {}
                        }
                        cx.stop_propagation();
                        cx.notify();
                    },
                ))
            })
            .child(Screen { terminal, typing, rows })
            .children(ended.map(label))
            .into_any_element()
    }
}
