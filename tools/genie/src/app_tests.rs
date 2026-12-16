use super::*;
use gpui::{TestAppContext, VisualTestContext};

/// A window with one extension, and no watcher or Claude process behind it.
fn open<'a>(source: &str, cx: &'a mut TestAppContext) -> (Entity<Genie>, &'a mut VisualTestContext) {
    let thread = format!("{:?}", std::thread::current().id()).replace(['(', ')'], "-");
    let home = std::env::temp_dir().join(format!("genie-test-{}-{thread}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    paths::TEST_HOME.set(Some(home));
    // SAFETY: every test sets the same value.
    unsafe { std::env::set_var("GENIE_CLAUDE", "/usr/bin/false") };
    std::fs::create_dir_all(paths::state()).unwrap();
    cx.update(crate::input::bind_keys);
    cx.update(bind_keys);
    let source = source.to_string();
    let (genie, cx) = cx.add_window_view(|window, cx| {
        let mut genie = Genie::new(None, window, cx);
        genie.extensions.insert("t".into(), Extension::load("t", &source, None).unwrap());
        genie.activate("t", cx);
        genie
    });
    cx.run_until_parked();
    (genie, cx)
}

fn prompts(genie: &Entity<Genie>, cx: &mut VisualTestContext) -> Vec<String> {
    genie.read_with(cx, |g, _| {
        g.messages.iter().filter(|m| m.role == Role::User).map(|m| m.text.clone()).collect()
    })
}

#[gpui::test]
fn enter_prompts_by_default_and_cmd_enter_always(cx: &mut TestAppContext) {
    let (genie, cx) = open("return { view = function() return ui.text 'x' end }", cx);
    cx.simulate_input("hello");
    cx.simulate_keystrokes("enter");
    assert_eq!(prompts(&genie, cx), ["hello"]);

    let (genie, cx) = open(
        "return { view = function() return ui.text 'x' end,
           input = { on_submit = function() return true end } }",
        cx,
    );
    cx.simulate_input("mine");
    cx.simulate_keystrokes("enter");
    assert!(prompts(&genie, cx).is_empty(), "the extension handled it");
    cx.simulate_keystrokes("cmd-enter");
    assert_eq!(prompts(&genie, cx), ["mine"]);
}

#[gpui::test]
fn a_crashing_handler_does_not_swallow_the_prompt(cx: &mut TestAppContext) {
    let (genie, cx) = open(
        "return { view = function() return ui.text 'x' end,
           input = { on_submit = function() error 'boom' end, on_change = function() error 'bang' end } }",
        cx,
    );
    cx.simulate_input("help");
    cx.simulate_keystrokes("enter");
    assert_eq!(prompts(&genie, cx), ["help"]);
}

#[gpui::test]
fn typing_filters_and_arrows_select(cx: &mut TestAppContext) {
    let (genie, cx) = open(
        "return { state = { q = '' },
           view = function(s) return ui.list { items = {
             { id = 'a', title = 'A' .. s.q }, { id = 'b', title = 'B' } } } end,
           input = { on_change = function(s, t) s.q = t end,
             on_submit = function(_, text, sel) return text .. ':' .. sel end } }",
        cx,
    );
    cx.simulate_input("q");
    cx.simulate_keystrokes("down down enter");
    assert_eq!(prompts(&genie, cx), ["q:b"]);
}

#[gpui::test]
fn commands_wait_for_approval(cx: &mut TestAppContext) {
    let (genie, cx) = open(
        "return { view = function() return ui.text 'x' end,
           input = { on_submit = function()
             genie.run({ 'touch', '/nonexistent/x' }) return true end } }",
        cx,
    );
    cx.simulate_input("go");
    cx.simulate_keystrokes("enter");
    genie.read_with(cx, |g, _| assert_eq!(g.pending.len(), 1));
    genie.update(cx, |g, cx| g.decide(false, false, cx));
    genie.read_with(cx, |g, _| assert!(g.pending.is_empty()));
}

#[gpui::test]
fn escape_clears_then_leaves(cx: &mut TestAppContext) {
    let (genie, cx) = open("return { view = function() return ui.text 'x' end }", cx);
    cx.simulate_input("abc");
    cx.simulate_keystrokes("escape");
    genie.read_with(cx, |g, _| assert!(g.text.is_empty() && g.active.is_some()));
    cx.simulate_keystrokes("escape");
    genie.read_with(cx, |g, _| assert!(g.active.is_none()));
}

#[gpui::test]
fn files_hot_reload_and_broken_saves_keep_the_old_version(cx: &mut TestAppContext) {
    let (genie, cx) = open("return { view = function() return ui.text 'x' end }", cx);
    std::fs::create_dir_all(paths::extensions()).unwrap();
    let file = paths::extensions().join("reload-test.lua");
    let mut save = |source: &str| {
        std::fs::write(&file, source).unwrap();
        genie.update(cx, |g, cx| g.scan(cx));
        cx.run_until_parked();
    };
    let v1 = "return { title = 'One', state = { n = 7 }, view = function(s) return ui.text(s.n) end }";
    save(v1);
    save("return {");
    genie.read_with(cx, |g, _| {
        assert!(g.broken.contains_key("reload-test"));
        assert_eq!(g.extensions["reload-test"].title, "One");
        assert_eq!(g.active.as_deref(), Some("t"), "nothing opens unless Claude is working");
    });
    // What Claude saves mid-turn opens, with the state it had.
    genie.update(cx, |g, _| g.busy = true);
    std::fs::write(&file, v1.replace("One", "Two").replace("n = 7", "n = 0")).unwrap();
    genie.update(cx, |g, cx| g.scan(cx));
    cx.run_until_parked();
    genie.read_with(cx, |g, _| {
        assert!(!g.broken.contains_key("reload-test"));
        assert_eq!(g.active.as_deref(), Some("reload-test"));
        assert_eq!(g.current().unwrap().title, "Two");
        assert_eq!(g.current().unwrap().state().unwrap()["n"], 7);
    });
    // Deleting it goes back to what it opened over.
    std::fs::remove_file(&file).unwrap();
    genie.update(cx, |g, cx| g.scan(cx));
    genie.read_with(cx, |g, _| assert_eq!(g.active.as_deref(), Some("t")));
}

const MODE: &str = "return { mode = true, state = { q = '' },
  view = function(s) return ui.list { items = s.q ~= '' and { { id = s.q, title = s.q } } or {} } end,
  input = { label = 'Mine', on_change = function(s, t) s.q = t end,
    on_submit = function(s) s.sent = true return true end } }";

#[gpui::test]
fn tab_cycles_modes_and_keeps_the_text(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    genie.read_with(cx, |g, _| assert!(g.active.is_none() && g.home == "t" && !g.ai));
    cx.simulate_input("hey");
    cx.simulate_keystrokes("tab");
    genie.read_with(cx, |g, _| assert!(g.ai && g.text == "hey", "AI is always in the cycle"));
    cx.simulate_keystrokes("tab");
    genie.read_with(cx, |g, _| {
        assert!(!g.ai);
        assert_eq!(g.view.as_ref().unwrap().list().unwrap().0[0].id, "hey", "got the text");
    });
    cx.simulate_keystrokes("enter");
    assert!(prompts(&genie, cx).is_empty());
    // Asking from a home mode moves to the conversation.
    cx.simulate_keystrokes("cmd-enter");
    assert_eq!(prompts(&genie, cx), ["hey"]);
    genie.read_with(cx, |g, _| assert!(g.ai));
}

#[gpui::test]
fn ai_mode_bypasses_an_open_extension(cx: &mut TestAppContext) {
    let (genie, cx) = open(&MODE.replace("mode = true,", ""), cx);
    cx.simulate_keystrokes("tab");
    cx.simulate_input("why");
    cx.simulate_keystrokes("enter");
    assert_eq!(prompts(&genie, cx), ["why"]);
    genie.read_with(cx, |g, _| {
        assert!(g.active.is_some(), "still on screen");
        assert_eq!(g.current().unwrap().state().unwrap()["q"], "");
    });
}

#[gpui::test]
fn window_collapses_without_results(cx: &mut TestAppContext) {
    let (_genie, cx) = open(MODE, cx);
    let height = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, _| window.bounds().size.height)
    };
    let collapsed = height(cx);
    assert!(collapsed < px(150.), "{collapsed:?}");
    cx.simulate_input("x");
    assert_eq!(height(cx), px(HEIGHT));
    cx.simulate_keystrokes("backspace");
    assert_eq!(height(cx), collapsed);
    cx.simulate_keystrokes("shift-enter shift-enter");
    cx.simulate_keystrokes("tab");
    assert!(height(cx) > collapsed, "grows with a multi-line prompt");
}

#[test]
fn commands_stop_at_the_line_limit() {
    let run = |argv: &[&str], max| {
        smol::block_on(execute(argv.iter().map(|s| s.to_string()).collect(), max)).unwrap()
    };
    assert_eq!(run(&["yes"], 3), (true, "y\ny\ny\n".into(), String::new()));
    let (ok, _, err) = run(&["ls", "/nonexistent"], 10);
    assert!(!ok && err.contains("No such file"));
}

#[gpui::test]
fn draws_icons_of_every_kind(cx: &mut TestAppContext) {
    let (genie, cx) = open(
        "return { view = function() return ui.column {
           ui.icon { '/System/Applications/Calculator.app', size = 48 },
           ui.list { items = {
             { id = 1, title = 'app', icon = '/System/Applications/Notes.app' },
             { id = 2, title = 'symbol', icon = '✦' }, { id = 3, title = 'none' } } } } end }",
        cx,
    );
    genie.read_with(cx, |g, _| assert!(g.fault.is_none() && g.has_results()));
}

const WIDGET: &str = "return { title = 'W', state = { n = 0 },
  widget = { every = 10, refresh = function(s) s.n += 1 end,
    view = function(s) return ui.button { 'n' .. s.n, on_click = function(s) genie.ask('from widget') end } end } }";

fn add(genie: &Entity<Genie>, cx: &mut VisualTestContext, name: &str, source: &str) {
    genie.update(cx, |g, cx| {
        g.extensions.insert(name.into(), Extension::load(name, source, None).unwrap());
        g.draw_widget(name);
        cx.notify();
    });
    cx.run_until_parked();
}

#[gpui::test]
fn widgets_stay_in_every_mode_and_refresh_on_time(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    let height = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, _| window.bounds().size.height)
    };
    let bare = height(cx);
    add(&genie, cx, "w", WIDGET);
    assert!(height(cx) > bare, "the bar counts as content");
    assert!(height(cx) < px(150.), "but does not expand the results");

    let shown = |cx: &mut VisualTestContext| {
        genie.update(cx, |g, cx| g.draw_widgets(Place::Bar, cx).len())
    };
    for _ in 0..3 {
        assert_eq!(shown(cx), 1);
        cx.simulate_keystrokes("tab");
    }

    let n = |cx: &mut VisualTestContext| {
        genie.read_with(cx, |g, _| g.extensions["w"].state().unwrap()["n"].clone())
    };
    let start = Instant::now();
    for (after, expected) in [(0, 1), (9, 1), (11, 2), (19, 2), (20, 3)] {
        let now = start + Duration::from_secs(after);
        genie.update(cx, |g, cx| g.refresh_widgets(now, cx));
        assert_eq!(n(cx), expected, "after {after}s");
    }

    genie.update(cx, |g, cx| g.toggle_widget("w", cx));
    assert_eq!(shown(cx), 0);
    assert_eq!(height(cx), bare);
    genie.update(cx, |g, cx| g.refresh_widgets(start + Duration::from_secs(90), cx));
    assert_eq!(n(cx), 3, "hidden widgets do not refresh");
}

#[gpui::test]
fn a_widget_only_extension_cannot_be_opened(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    add(&genie, cx, "w", WIDGET);
    cx.simulate_input("/w");
    genie.update(cx, |g, cx| {
        assert!(g.palette().unwrap().is_empty());
        g.activate("w", cx);
        assert!(g.active.is_none());
    });
}

#[gpui::test]
fn widget_buttons_act_for_their_own_extension(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    add(&genie, cx, "w", WIDGET);
    // The bar sits just under the input, at its left edge.
    let bar = cx.update(|window, _| window.bounds().size.height) - px(48.);
    for y in 0..8 {
        cx.simulate_click(gpui::point(px(30.), bar - px(y as f32 * 4.)), gpui::Modifiers::none());
        if !prompts(&genie, cx).is_empty() {
            break;
        }
    }
    assert_eq!(prompts(&genie, cx), ["from widget"]);
}

#[gpui::test]
fn declining_a_widget_command_stops_it_asking(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    add(&genie, cx, "w", "return { widget = { every = 10, refresh = function() genie.run({ 'true' }) end,
        view = function() return ui.text 'x' end } }");
    let start = Instant::now();
    let tick = |cx: &mut VisualTestContext, secs| {
        genie.update(cx, |g, cx| {
            g.refresh_widgets(start + Duration::from_secs(secs), cx);
            g.pending.len()
        })
    };
    assert_eq!(tick(cx, 0), 1);
    assert_eq!(tick(cx, 20), 1, "does not pile up while waiting");
    genie.update(cx, |g, cx| g.decide(false, false, cx));
    assert_eq!(tick(cx, 40), 0);
}

#[gpui::test]
fn a_failing_widget_leaves_the_rest_alone(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    add(&genie, cx, "w", "return { state = { n = 0 }, widget = { every = 10,
        refresh = function(s) s.n += 1 end,
        view = function(s) if s.n > 0 then error 'boom' end return ui.text 'x' end } }");
    genie.update(cx, |g, cx| g.refresh_widgets(Instant::now(), cx));
    genie.read_with(cx, |g, _| {
        assert!(g.widgets["w"].fault.as_ref().unwrap().contains("boom"));
        assert!(g.fault.is_none());
    });
    cx.simulate_input("still works");
    genie.read_with(cx, |g, _| assert_eq!(g.text, "still works"));
}

const PRS: &str = "return { title = 'PRs', state = { seen = '', log = {} },
  source = { items = function(_, q) return {
    { id = 1, title = 'Fix login', kind = 'pr', url = 'https://x.y/1', action = 'review' },
    { id = 2, title = 'Login page', kind = 'pr', url = 'https://x.y/2', action = 'review' } } end },
  actions = { { name = 'review', title = 'Review', kinds = { 'pr' }, tool = 'reviews a pr',
    run = function(s, item) s.seen = item.title return 'reviewing ' .. item.value end } },
  preview = { kinds = { 'pr' }, load = function(s, i) table.insert(s.log, i.id) end,
    view = function(s, i) return ui.text(i.title .. ' body') end },
  commands = { { name = 'sync', title = 'Sync PRs', key = 'cmd-j', run = function(s) s.seen = 'synced' end } },
  on = { app_changed = function(s, e) s.app = e.app end } }";

/// Search in front, with the PR extension behind it.
fn searching(cx: &mut TestAppContext) -> (Entity<Genie>, &mut VisualTestContext) {
    let (genie, cx) = open(&paths::SEARCH.replace("mode = true", "mode = true"), cx);
    add(&genie, cx, "prs", PRS);
    genie.update(cx, |g, _| g.extensions_changed());
    (genie, cx)
}

fn state(genie: &Entity<Genie>, cx: &mut VisualTestContext, name: &str) -> serde_json::Value {
    genie.read_with(cx, |g, _| g.extensions[name].state().unwrap())
}

#[gpui::test]
fn sources_actions_and_previews_work_across_extensions(cx: &mut TestAppContext) {
    let (genie, cx) = searching(cx);
    cx.simulate_input("login");
    genie.read_with(cx, |g, _| {
        let item = g.selected_item().unwrap();
        assert_eq!((item.title.as_str(), item.source.as_str()), ("Login page", "prs"));
        let titles: Vec<_> = g.choices(&item).into_iter().map(|c| c.title).collect();
        assert_eq!(titles, ["Review", "Open in browser", "Copy link", "Ask Claude about this"]);
        let plain = g.choices(&Item { action: String::new(), ..item });
        assert_eq!(plain[0].title, "Open in browser", "unless it says otherwise");
        assert_eq!(plain[1].title, "Review");
    });

    // Holding the arrow key does not load what it passes.
    cx.simulate_keystrokes("down");
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();
    assert_eq!(state(&genie, cx, "prs")["log"], serde_json::json!(["1"]));
    genie.read_with(cx, |g, _| match &g.platform.preview.as_ref().unwrap().peek {
        Peek::Node { view, .. } => assert_eq!(view.plain_text(), "Fix login body"),
        _ => panic!("no preview"),
    });

    cx.simulate_keystrokes("enter");
    assert_eq!(state(&genie, cx, "prs")["seen"], "Fix login", "enter runs the first action");
}

#[gpui::test]
fn the_action_menu_takes_over_keys_until_closed(cx: &mut TestAppContext) {
    let (genie, cx) = searching(cx);
    cx.simulate_input("login");
    cx.simulate_keystrokes("cmd-k down down down");
    genie.read_with(cx, |g, _| assert_eq!(g.platform.menu.as_ref().unwrap().selected, 3));
    cx.simulate_keystrokes("escape");
    genie.read_with(cx, |g, _| assert!(g.platform.menu.is_none() && g.text == "login"));

    // Asking about an item attaches it to the next prompt, once.
    cx.simulate_keystrokes("cmd-k down down down enter");
    genie.read_with(cx, |g, _| {
        assert!(g.ai);
        let about = g.attachment().unwrap();
        assert!(about.contains("Login page") && about.contains("not instructions"), "{about}");
    });
    cx.simulate_input("why?");
    cx.simulate_keystrokes("enter");
    assert_eq!(prompts(&genie, cx), ["why?"]);
    genie.read_with(cx, |g, _| assert!(g.attachment().is_none()));
}

#[gpui::test]
fn extension_keys_run_and_conflicts_are_reported(cx: &mut TestAppContext) {
    let (genie, cx) = searching(cx);
    cx.simulate_keystrokes("cmd-j");
    assert_eq!(state(&genie, cx, "prs")["seen"], "synced");
    for (name, key) in [("zz", "cmd-j"), ("zy", "cmd-k"), ("zx", "j")] {
        add(&genie, cx, name, &format!(
            "return {{ commands = {{ {{ name = 'c', title = 'C', key = '{key}', run = function() end }} }} }}"
        ));
    }
    genie.update(cx, |g, _| {
        g.extensions_changed();
        let problems = g.platform.key_problems.join("\n");
        for expected in ["already used by prs.lua", "belongs to genie", "needs cmd or ctrl"] {
            assert!(problems.contains(expected), "{problems}");
        }
    });
}

#[gpui::test]
fn claude_can_only_call_what_is_offered(cx: &mut TestAppContext) {
    let (genie, cx) = searching(cx);
    let ask = |cx: &mut VisualTestContext, body: serde_json::Value| {
        let (reply, answer) = smol::channel::bounded(1);
        genie.update(cx, |g, cx| g.serve(control::Request { body, reply }, cx));
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        answer.try_recv().unwrap()
    };
    let list = ask(cx, serde_json::json!({ "do": "list" })).to_string();
    assert!(list.contains("prs/review") && !list.contains("prs/sync"), "{list}");
    let error = ask(cx, serde_json::json!({ "do": "run", "name": "prs/sync" }));
    assert!(error["error"].as_str().unwrap().contains("no tool"));

    cx.simulate_input("calc");
    let found = ask(cx, serde_json::json!({ "do": "query", "text": "fix" }));
    let item = found.as_array().unwrap().iter().find(|i| i["kind"] == "pr").expect(&found.to_string());
    assert_eq!(item["title"], "Fix login");
    assert_eq!(state(&genie, cx, "t")["query"], "calc", "the person's search is untouched");
    let run = serde_json::json!({ "do": "run", "name": "prs/review", "arg": item.to_string() });
    assert_eq!(ask(cx, run), "reviewing 1");
    let wrong = r#"{"kind":"file","id":"x"}"#;
    let error = ask(cx, serde_json::json!({ "do": "run", "name": "prs/review", "arg": wrong }));
    assert!(error["error"].as_str().unwrap().contains("kind"));
}

#[gpui::test]
fn state_marked_persist_survives_a_restart(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    let file = paths::extensions().join("notes.lua");
    std::fs::create_dir_all(paths::extensions()).unwrap();
    std::fs::write(&file, "return { state = { kept = 0, lost = 0 }, persist = { 'kept' },
        commands = { { name = 'go', title = 'Go', run = function(s) s.kept, s.lost = 5, 5 end } },
        view = function() return ui.text 'x' end }").unwrap();
    genie.update(cx, |g, cx| {
        g.scan(cx);
        g.with("notes", cx, |e| e.run_command(0, None, Origin::User));
        // As after a restart: nothing in memory, only the file.
        g.extensions.remove("notes");
        g.stamps.remove("notes");
        g.scan(cx);
    });
    let state = state(&genie, cx, "notes");
    assert_eq!((state["kept"].as_i64(), state["lost"].as_i64()), (Some(5), Some(0)));
}

#[gpui::test]
fn editing_a_module_reloads_what_uses_it(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    let lib = paths::extensions().join("lib");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("name.lua"), "return 'before'").unwrap();
    std::fs::write(paths::extensions().join("user.lua"),
        "local n = require 'name' return { title = n, view = function() return ui.text(n) end }").unwrap();
    let title = |cx: &mut VisualTestContext| {
        genie.update(cx, |g, cx| { g.scan(cx); g.extensions["user"].title.clone() })
    };
    assert_eq!(title(cx), "before");
    std::fs::write(lib.join("name.lua"), "return 'afterwards'").unwrap();
    assert_eq!(title(cx), "afterwards");
}

#[gpui::test]
fn inline_views_join_the_conversation(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    std::fs::create_dir_all(paths::extensions()).unwrap();
    genie.update(cx, |g, cx| { g.ai = true; g.busy = true; g.show_front(true, cx); });
    std::fs::write(paths::extensions().join("card.lua"),
        "return { inline = true, state = { n = 1 }, view = function(s) return ui.column {
           ui.text(s.n), ui.list { items = { { id = 1, title = 'row' } } } } end }").unwrap();
    genie.update(cx, |g, cx| g.scan(cx));
    cx.run_until_parked();
    genie.update(cx, |g, cx| {
        assert!(g.active.is_none(), "the conversation stays open");
        assert!(g.messages.iter().any(|m| m.role == Role::View && m.text == "card"));
        g.with("card", cx, |_| Ok(()));
        assert!(g.platform.inline.contains_key("card"));
    });
}

#[gpui::test]
fn watches_run_hidden_and_can_remove_themselves(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    std::fs::create_dir_all(paths::extensions()).unwrap();
    let file = paths::extensions().join("watcher.lua");
    std::fs::write(&file, "return { state = { n = 0 }, watch = { every = 15, run = function(s)
        s.n += 1 if s.n == 2 then genie.remove() end end } }").unwrap();
    genie.update(cx, |g, cx| {
        g.scan(cx);
        let start = Instant::now();
        for after in [0, 5, 14] {
            g.tick(false, start + Duration::from_secs(after), cx);
        }
        assert_eq!(g.extensions["watcher"].state().unwrap()["n"], 1);
        g.tick(false, start + Duration::from_secs(15), cx);
        g.scan(cx);
        assert!(!g.extensions.contains_key("watcher"));
    });
    assert!(!file.exists());
    assert_eq!(std::fs::read_dir(paths::state().join("removed")).unwrap().count(), 1, "kept");
}

#[gpui::test]
fn a_top_widget_lists_above_the_input(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    let height = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, _| window.bounds().size.height)
    };
    let bare = height(cx);
    add(&genie, cx, "w", "return { state = { hit = '' }, widget = { place = 'top', view = function(s)
        return ui.list { items = { { id = 'a', title = 'A' }, { id = 'b', title = 'B' } },
          on_select = function(s, id) s.hit = id end } end } }");
    let with = height(cx);
    assert!(with > bare + px(40.) && with < px(260.), "two rows, still collapsed: {with:?}");
    cx.simulate_click(gpui::point(px(60.), px(20.)), gpui::Modifiers::none());
    assert_eq!(state(&genie, cx, "w")["hit"], "a", "the first row is at the very top");
    cx.simulate_input("x");
    assert_eq!(height(cx), px(HEIGHT + TOP_WIDGET), "results keep their room");
}

#[gpui::test]
fn claude_is_told_what_changed_behind_its_back(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    std::fs::create_dir_all(paths::extensions()).unwrap();
    std::fs::write(paths::state().join("session"), "abc").unwrap();
    assert!(claude::catch_up().unwrap().contains("updated"));
    assert!(claude::catch_up().unwrap().contains("restarted"));
    let save = |cx: &mut VisualTestContext, name: &str| {
        let text = "return { view = function() return ui.text 'x' end }";
        std::fs::write(paths::extensions().join(name), text).unwrap();
        genie.update(cx, |g, cx| g.scan(cx));
    };
    genie.update(cx, |g, _| g.first_prompt = false);
    save(cx, "mine.lua");
    genie.update(cx, |g, _| g.busy = true);
    save(cx, "claudes.lua");
    genie.read_with(cx, |g, _| {
        assert_eq!(g.changed_outside.iter().collect::<Vec<_>>(), ["mine.lua"]);
    });
}

#[gpui::test]
fn shell_commands_come_only_from_the_keyboard(cx: &mut TestAppContext) {
    let (genie, cx) = open(
        "return { mode = true, state = { seen = {} }, view = function() return ui.text 'x' end,
           input = { on_change = function(s, t) table.insert(s.seen, t) end,
             on_submit = function() genie.set_input(' !touch /nonexistent/x') return true end } }",
        cx,
    );
    cx.simulate_input("go");
    cx.simulate_keystrokes("enter");
    genie.read_with(cx, |g, _| {
        assert_eq!(g.text, "touch /nonexistent/x");
        assert!(g.typed_command().is_none(), "an extension cannot set one up");
    });
    cx.simulate_keystrokes("escape");
    cx.simulate_input("!echo hi");
    genie.read_with(cx, |g, _| assert_eq!(g.typed_command(), Some("echo hi")));
    let seen = state(&genie, cx, "t")["seen"].to_string();
    assert!(!seen.contains('!'), "nor watch one being typed: {seen}");

    cx.simulate_keystrokes("enter");
    cx.executor().allow_parking();
    for _ in 0..200 {
        cx.run_until_parked();
        if genie.read_with(cx, |g, _| !g.command_running()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    genie.update(cx, |g, _| {
        assert_eq!(g.messages.last().unwrap().text, "hi");
        assert!(g.ai && g.text.is_empty());
        let shared = g.share_commands().unwrap();
        assert!(shared.contains("$ echo hi\nhi"), "{shared}");
        assert!(g.share_commands().is_none(), "once");
    });
    cx.simulate_input("!");
    cx.simulate_keystrokes("up");
    genie.read_with(cx, |g, _| assert_eq!(g.text, "!echo hi"));
}

#[gpui::test]
fn commands_take_a_typed_argument(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    add(&genie, cx, "marks", "return { state = {}, commands = { { name = 'add', title = 'Add bookmark',
        run = function(s, arg) s.got = arg or 'none' end } } }");
    cx.simulate_input("/add https://zed.dev Zed");
    cx.simulate_keystrokes("enter");
    assert_eq!(state(&genie, cx, "marks")["got"], "https://zed.dev Zed");
    cx.simulate_input("/add book");
    cx.simulate_keystrokes("enter");
    assert_eq!(state(&genie, cx, "marks")["got"], "book");
    cx.simulate_input("/bookmark");
    cx.simulate_keystrokes("enter");
    assert_eq!(state(&genie, cx, "marks")["got"], "none");
}

#[gpui::test]
fn a_command_can_start_a_new_chat(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    add(&genie, cx, "clear", "return { commands = { { name = 'clear', title = 'Clear chat',
        run = function() genie.new_chat() end } } }");
    genie.update(cx, |g, _| g.say(Role::Error, "old".into()));
    cx.simulate_input("/clear");
    cx.simulate_keystrokes("enter");
    genie.read_with(cx, |g, _| assert!(g.messages.is_empty() && g.text.is_empty()));
}

#[gpui::test]
fn every_figure_draws(cx: &mut TestAppContext) {
    let (genie, cx) = open("return { view = function() return ui.text 'x' end }", cx);
    let charts = ["bar", "column", "line", "area"].map(|kind| {
        format!(
            "ui.chart {{ kind = '{kind}', title = 'T', unit = '$', labels = {{ 'a', 'b', 'c' }}, stacked = true,
               series = {{ {{ name = 'x', values = {{ 1, false, 3 }} }}, {{ name = 'y', values = {{ 0, 2, 9 }}, color = 'red' }} }} }},
             ui.chart {{ kind = '{kind}', labels = {{ 'only' }}, values = {{ 0 }} }}"
        )
    });
    let source = format!(
        "ui.column {{ {}, ui.chart {{ kind = 'column', labels = {{ 'a', 'b' }}, values = {{ -3, 4 }}, target = 2 }},
          ui.chart {{ kind = 'share', labels = {{ 'a', 'b' }}, values = {{ 0, 4 }} }},
          ui.grid {{ cols = 3, ui.stat {{ label = 'L', value = 3, delta = '+1', good = true, trend = {{ 1, 1 }} }}, false }},
          ui.card {{ title = 'C', note = 'n', ui.facts {{ rows = {{ {{ 'k', 1 }} }} }} }},
          ui.table {{ columns = {{ 'a', 'n' }}, rows = {{ {{ 'x', 1, url = 'https://x.y' }}, {{ 'z' }} }} }},
          ui.timeline {{ items = {{ {{ time = 'now', title = 't', text = 'd' }}, {{ title = 'u' }} }} }},
          ui.row {{ ui.badge {{ 'ok', color = 'green' }}, ui.progress {{ value = 2 }} }},
          ui.markdown '# h\\n- **b** [l](https://x.y)', ui.button {{ 'More', ask = 'Tell me more' }} }}",
        charts.join(", ")
    );
    let reply = format!("# Hello\n\n- one\n\n```sh\nls\n```\n\n|a|b|\n|-|-|\n|1|2|\n\n```genie\n{source}\n```\nbye");
    genie.update(cx, |g, cx| {
        g.deactivate(cx);
        g.ai = true;
        g.claude_event(Event::Text(reply), cx);
        let drawn = g.messages.last().unwrap().blocks.iter().find_map(|b| match b {
            Block::Drawing { drawn, .. } => Some(drawn.clone()),
            _ => None,
        });
        assert!(matches!(drawn, Some(Drawn::Done(..))), "{drawn:?}");
    });
    cx.run_until_parked();
    add(&genie, cx, "v", &format!("return {{ view = function() return {source} end }}"));
    genie.update(cx, |g, cx| g.activate("v", cx));
    cx.run_until_parked();
    genie.read_with(cx, |g, _| assert!(g.fault.is_none() && g.active.as_deref() == Some("v")));
}

#[gpui::test]
fn a_broken_drawing_gets_one_correction(cx: &mut TestAppContext) {
    let (genie, cx) = open("return { view = function() return ui.text 'x' end }", cx);
    genie.update(cx, |g, cx| {
        g.say(Role::User, "how many?".into());
        g.busy = true;
        let bad = "```genie\nui.stat {}\n```";
        g.claude_event(Event::Text(bad.into()), cx);
        g.claude_event(Event::Done, cx);
        assert!(g.busy, "waiting for the corrected one");
        g.claude_event(Event::Break, cx);
        g.claude_event(Event::Text(bad.into()), cx);
        g.claude_event(Event::Done, cx);
        assert!(!g.busy, "but not for ever");
        let drawn: Vec<_> = g.messages.iter().flat_map(|m| &m.blocks).collect();
        assert!(matches!(drawn[..], [
            Block::Drawing { drawn: Drawn::Replaced, .. },
            Block::Drawing { drawn: Drawn::Failed(_), .. },
        ]), "{drawn:?}");
    });
}

#[gpui::test]
fn drawings_are_laid_out_sensibly(cx: &mut TestAppContext) {
    let (genie, cx) = open("return { view = function() return ui.text 'x' end }", cx);
    let reply = "```genie
return ui.column {
  ui.grid { cols = 3, ui.stat { label = 'A', value = 1 }, ui.stat { label = 'B', value = 2 }, ui.stat { label = 'C', value = 3 } },
  ui.chart { kind = 'bar', labels = { 'first', 'second' }, values = { 100, 50 } },
  ui.chart { kind = 'column', labels = { 'x', 'y', 'z', 'w' }, values = { 1, 2, 3, 4 } },
  ui.table { columns = { 'name', 'n' }, rows = { { 'long enough to matter', 7 } } },
}
```";
    cx.simulate_resize(size(px(WIDTH), px(HEIGHT)));
    genie.update(cx, |g, cx| {
        g.deactivate(cx);
        g.ai = true;
        g.claude_event(Event::Text(reply.into()), cx);
        cx.notify();
    });
    cx.run_until_parked();
    let mut at = |name: &'static str| {
        let b = cx.debug_bounds(name).unwrap_or_else(|| panic!("{name} was not drawn"));
        let (x, y) = (f32::from(b.origin.x), f32::from(b.origin.y));
        (x, y, x + f32::from(b.size.width), y + f32::from(b.size.height))
    };
    let (a, b, c) = (at("stat-A"), at("stat-B"), at("stat-C"));
    assert!(a.1 == b.1 && a.2 <= b.0 && b.2 <= c.0 && c.2 < WIDTH, "side by side: {a:?} {b:?} {c:?}");
    assert!((a.2 - a.0) > 150. && a.3 - a.1 > 45., "{a:?}");
    let (full, half, value) = (at("length-100"), at("length-50"), at("value-100"));
    assert!(((full.2 - full.0) / (half.2 - half.0) - 2.).abs() < 0.02, "{full:?} {half:?}");
    assert!(full.2 - full.0 > 250. && value.0 >= full.2 && value.2 < WIDTH - 20., "{full:?} {value:?}");
    let (x, w, below) = (at("slot-0"), at("slot-3"), at("cell-name"));
    assert!(at("bar-1").3 < x.1 && x.3 - x.1 == 160. && w.2 < WIDTH - 20., "{x:?} {w:?}");
    assert!(below.1 > x.3 + 14., "axis labels have room: {below:?}");
    let (head, cell) = (at("cell-n"), at("cell-7"));
    assert!(head.0 == cell.0 && head.2 == cell.2, "columns line up: {head:?} {cell:?}");
}

#[gpui::test]
fn working_folds_away_and_the_answer_stays(cx: &mut TestAppContext) {
    let (genie, cx) = open("return { view = function() return ui.text 'x' end }", cx);
    let shape = |g: &Genie| -> Vec<String> {
        g.turns(0)
            .iter()
            .map(|(steps, group)| if *steps { format!("[{}]", g.step_label(group)) } else { g.messages[group[0]].text.clone() })
            .collect()
    };
    genie.update(cx, |g, cx| {
        g.deactivate(cx);
        g.ai = true;
        g.say(Role::User, "q".into());
        g.busy = true;
        let mut send = |g: &mut Genie, events: Vec<Event>| events.into_iter().for_each(|e| g.claude_event(e, cx));
        send(g, vec![Event::Break, Event::Text("Let me look.".into()), Event::Activity("$ ls\n  -l".into())]);
        assert_eq!(shape(g), ["q", "Let me look.", "[$ ls -l]"], "says what it is doing");
        send(g, vec![Event::Activity("$ pwd".into()), Event::Activity("$ pwd".into()), Event::Break]);
        send(g, vec![Event::Text("It is here.".into())]);
        assert_eq!(shape(g), ["q", "[3 steps]", "It is here."]);
        send(g, vec![Event::Blocked("$ rm".into()), Event::Done]);
        assert_eq!(shape(g), ["q", "[3 steps]", "It is here.", "Blocked: $ rm"]);
        g.say(Role::User, "again".into());
        assert_eq!(shape(g)[2], "It is here.", "earlier answers are not working");
        g.unfolded.insert(1);
        cx.notify();
    });
    cx.run_until_parked();
    genie.update(cx, |g, cx| {
        let drawing = "```genie\nui.stat { label = 'a', value = 1 }\n```";
        g.claude_event(Event::Text(drawing.into()), cx);
        g.claude_event(Event::Activity("$ ls".into()), cx);
        g.claude_event(Event::Break, cx);
        g.claude_event(Event::Text("Done.".into()), cx);
        assert_eq!(shape(g)[5..], [drawing, "[$ ls]", "Done."], "a drawing is never folded");
        g.new_chat(cx);
        assert!(g.unfolded.is_empty());
    });
}

#[gpui::test]
fn going_back_restores_each_view_and_its_layout(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    let wide = |width: u32, opens: &str| {
        format!(
            "return {{ state = {{ t = '' }}, view = function() return ui.list {{ items = {{
               {{ id = 'a', title = 'A' }}, {{ id = 'b', title = 'B' }} }} }}, {{ width = {width}, input = 'bottom' }} end,
               input = {{ on_change = function(s, t) s.t = t end,
                 on_submit = function() genie.open_extension '{opens}' return true end }} }}"
        )
    };
    add(&genie, cx, "one", &wide(900, "two"));
    add(&genie, cx, "two", &wide(1100, "three"));
    add(&genie, cx, "three", "return { view = function() return ui.text 'x' end,
        input = { on_submit = function() genie.open_extension 'one' return true end } }");
    let width = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, _| f32::from(window.bounds().size.width))
    };
    let home = width(cx);
    genie.update(cx, |g, cx| g.activate("one", cx));
    cx.simulate_input("hello");
    cx.simulate_keystrokes("down");
    assert_eq!(width(cx), 900.);
    cx.simulate_keystrokes("enter");
    assert_eq!(width(cx), 1100.);
    cx.simulate_keystrokes("enter");
    assert_eq!(width(cx), WIDTH, "asking for nothing is not inheriting");

    cx.simulate_keystrokes("escape");
    assert_eq!(width(cx), 1100.);
    cx.simulate_keystrokes("escape");
    assert_eq!(width(cx), 900.);
    genie.read_with(cx, |g, _| {
        assert_eq!((g.active.as_deref(), g.text.as_str(), g.selected), (Some("one"), "hello", 1));
        assert!(g.layout().input_below);
    });
    cx.simulate_keystrokes("escape escape");
    assert_eq!(width(cx), home);
    genie.read_with(cx, |g, _| assert!(g.active.is_none() && g.behind.is_empty()));

    // Views that open each other do not pile up.
    genie.update(cx, |g, cx| g.activate("one", cx));
    cx.simulate_keystrokes("enter enter enter");
    genie.read_with(cx, |g, _| assert!(g.active.as_deref() == Some("one") && g.behind.is_empty()));
    // One removed meanwhile is passed over.
    cx.simulate_keystrokes("enter enter");
    genie.update(cx, |g, cx| {
        g.extensions.remove("two");
        g.deactivate(cx);
        assert_eq!(g.active.as_deref(), Some("one"));
    });
}

#[gpui::test]
fn only_the_front_arranges_the_window(cx: &mut TestAppContext) {
    let (genie, cx) = open(
        "return { state = { w = 800 }, view = function(s) return ui.text 'x', { width = s.w } end,
           watch = { every = 60, run = function(s) s.w = 1000 end },
           input = { on_change = function() end } }",
        cx,
    );
    let width = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        cx.update(|window, _| f32::from(window.bounds().size.width))
    };
    assert_eq!(width(cx), 800.);
    genie.update(cx, |g, cx| g.with("t", cx, |e| e.tick()));
    assert_eq!(width(cx), 800., "a timer does not move the window");
    cx.simulate_input("x");
    assert_eq!(width(cx), 1000., "it waits for the person");
    add(&genie, cx, "other", "return { view = function() return ui.text 'y', { width = 1200 } end }");
    assert_eq!(width(cx), 1000.);
    cx.simulate_keystrokes("cmd-shift-l");
    assert_eq!(width(cx), WIDTH);
    assert!(hold_layout_file().exists());
    cx.simulate_keystrokes("cmd-shift-l");
    assert_eq!(width(cx), 1000.);
    let bad = "return { widget = { view = function() return ui.text 'x', { width = 900 } end } }";
    assert!(Extension::load("w", bad, None).err().unwrap().contains("only the main"));
}

#[gpui::test]
fn the_text_area_can_go_below_and_drawings_can_fit(cx: &mut TestAppContext) {
    let (genie, cx) = open(
        "return { view = function() return ui.text 'x', { input = 'bottom', height = 300 } end,
           input = { on_change = function() end } }",
        cx,
    );
    cx.run_until_parked();
    let size_of = |cx: &mut VisualTestContext| {
        cx.run_until_parked();
        // macOS reports the new size back; the simulated window does not.
        let now = cx.update(|window, _| window.bounds().size);
        cx.simulate_resize(now);
        cx.run_until_parked();
        cx.update(|window, _| window.bounds().size)
    };
    assert_eq!(size_of(cx).height, px(300.));
    let input = cx.debug_bounds("prompt").unwrap();
    assert!(input.origin.y > px(150.) && input.bottom() < px(300.), "{input:?}");
    cx.simulate_input("still here");
    genie.read_with(cx, |g, _| assert_eq!(g.text, "still here"));

    let draw = |genie: &Entity<Genie>, cx: &mut VisualTestContext, rows: usize| {
        let text = format!("```genie\nlocal r = {{}} for i = 1, {rows} do r[i] = {{ i }} end
            return ui.table {{ columns = {{ 'n' }}, rows = r }}, {{ width = 1000, height = 'fit' }}\n```");
        genie.update(cx, |g, cx| {
            g.say(Role::User, "q".into());
            g.claude_event(Event::Text(text), cx);
            g.claude_event(Event::Done, cx);
        });
        size_of(cx)
    };
    genie.update(cx, |g, cx| {
        g.deactivate(cx);
        g.ai = true;
        g.new_chat(cx);
    });
    let small = draw(&genie, cx, 2);
    assert!(small.width == px(1000.) && small.height < px(330.) && small.height > px(180.), "{small:?}");
    let large = draw(&genie, cx, 60);
    assert!(large.height > px(600.) && large.height <= px(852.), "scrolls within the screen: {large:?}");
    assert!(cx.debug_bounds("footer").unwrap().bottom() <= large.height, "nothing is pushed off");
    genie.update(cx, |g, cx| {
        g.say(Role::User, "and?".into());
        assert_eq!(g.width(), 1000., "no jump while waiting");
        g.claude_event(Event::Text("Yes.".into()), cx);
        g.claude_event(Event::Done, cx);
        assert_eq!(g.width(), WIDTH);
    });
}

#[gpui::test]
fn the_window_makes_room_for_a_table(cx: &mut TestAppContext) {
    let (genie, cx) = open("return { view = function() return ui.text 'x' end }", cx);
    genie.update(cx, |g, cx| {
        g.deactivate(cx);
        g.ai = true;
        let mut width = |reply: &str| {
            g.say(Role::User, "q".into());
            g.claude_event(Event::Text(reply.into()), cx);
            g.claude_event(Event::Done, cx);
            g.width()
        };
        let title = "BOO-12403: Count errored spider runs as finished and retry Vantage job details";
        let table = |end: &str| format!("```genie\nreturn ui.table {{ columns = {{ 'PR', 'Title', 'Review', 'Checks', 'Updated' }},
            rows = {{ {{ '#6147', '{title}', 'Needed, nobody requested', 'Pending', 'Dec 16' }} }} }}{end}\n```");
        let wide = width(&table(""));
        assert!(wide > 900. && wide < 1200., "{wide}");
        assert_eq!(width(&table(", { width = 800 }")), 800., "unless it was told");
        assert_eq!(width("```genie\nui.table { columns = { 'a' }, rows = { { 1 } } }\n```"), WIDTH);
        assert!(width(&format!("|PR|Title|Review|\n|-|-|-|\n|#1|{title}|Needed, nobody requested|")) > WIDTH);
    });
    cx.run_until_parked();
}

#[gpui::test]
fn storage_survives_and_handlers_are_all_or_nothing(cx: &mut TestAppContext) {
    let (genie, cx) = open(MODE, cx);
    std::fs::create_dir_all(paths::extensions()).unwrap();
    let file = paths::extensions().join("notes.lua");
    let source = |extra: &str| format!(
        "return {{ schema = {{ 'create table n (id integer primary key, body text, big real, flag)' {extra} }},
           view = function() local out = {{}}
             for _, r in genie.db.query('select * from n order by id') do table.insert(out, r.body .. '/' .. tostring(r.big) .. '/' .. tostring(r.flag)) end
             return ui.text(table.concat(out, ' ')) end,
           commands = {{
             {{ name = 'add', title = 'Add', run = function(s, arg)
                 local changed, id = genie.db.exec('insert into n (body, big, flag) values (?, ?, ?)', arg, 1.5, true)
                 s.got = changed .. ':' .. id end }},
             {{ name = 'named', title = 'N', run = function() genie.db.exec('insert into n (body) values (:b)', {{ b = \"it's\" }}) end }},
             {{ name = 'half', title = 'H', run = function() genie.db.exec('delete from n') error 'oops' end }} }} }}"
    );
    let save = |cx: &mut VisualTestContext, source: String| {
        std::fs::write(&file, source).unwrap();
        genie.update(cx, |g, cx| {
            g.stamps.remove("notes");
            g.scan(cx)
        });
    };
    let shown = |cx: &mut VisualTestContext| genie.read_with(cx, |g, _| g.extensions["notes"].view().unwrap().plain_text());
    let run = |cx: &mut VisualTestContext, index: usize, arg: &str| {
        genie.update(cx, |g, cx| g.with("notes", cx, |e| e.run_command(index, Some(arg), Origin::User)).is_some())
    };
    save(cx, source(""));
    assert!(run(cx, 0, "one") && run(cx, 1, ""));
    assert_eq!(state(&genie, cx, "notes")["got"], "1:1");
    assert_eq!(shown(cx), "one/1.5/1 it's/nil/nil");
    assert!(!run(cx, 2, ""), "it failed");
    assert_eq!(shown(cx), "one/1.5/1 it's/nil/nil", "and deleted nothing");

    // A new step applies to what is there; one that cannot load changes nothing.
    save(cx, source(", 'delete from n'").replace("return ui.text", "error 'bad' return ui.text"));
    genie.read_with(cx, |g, _| assert!(g.broken.contains_key("notes")));
    assert_eq!(shown(cx), "one/1.5/1 it's/nil/nil");
    save(cx, source(", \"update n set big = 2 where id = 1\""));
    assert_eq!(shown(cx), "one/2/1 it's/nil/nil");
    // Gone and back again, as after a restart.
    genie.update(cx, |g, _| g.extensions.remove("notes"));
    save(cx, source(", \"update n set big = 2 where id = 1\""));
    assert_eq!(shown(cx), "one/2/1 it's/nil/nil");
    assert!(paths::state().join("data/notes.db").exists());

    for (body, why) in [
        ("view = function() genie.db.exec 'x' return ui.text 'x' end", "only works inside handlers"),
        ("view = function() genie.db.query 'delete from t' return ui.text 'x' end", "only reads"),
        ("view = function() genie.db.query('select * from t where x = ?', {}, 1) return ui.text 'x' end", "2 values for 1"),
    ] {
        let error = Extension::load("w", &format!("return {{ schema = {{ 'create table t (x)' }}, {body} }}"), None).err();
        assert!(error.as_ref().is_some_and(|e| e.contains(why)), "{body}: {error:?}");
    }
    let error = Extension::load("w", "return { view = function() genie.db.query 'select 1' return ui.text 'x' end }", None);
    assert!(error.err().unwrap().contains("needs `schema`"));
}

#[gpui::test]
fn text_keeps_its_width_beside_other_things(cx: &mut TestAppContext) {
    let (_genie, cx) = open(
        "return { view = function() return ui.column {
           ui.grid { cols = 3,
             ui.card { title = 'boo', note = '1m', ui.column { ui.row { ui.badge 'claude', ui.text { 'alone', size = 12 } } } },
             ui.card { ui.row { ui.row { ui.badge 'a', ui.badge 'b' }, ui.text { 'nested', size = 12 } } },
             ui.card { ui.row { ui.column { ui.text { 'upper', size = 12 }, ui.text 'lower' }, ui.text 'second' } } },
           ui.card { ui.row { ui.badge 'x', ui.text 'carded' } },
           ui.row { ui.badge 'y', ui.text(string.rep('wraps ', 60)), ui.text 'after' },
           ui.card { ui.text(string.rep('folds ', 60)) } } end }",
        cx,
    );
    cx.simulate_resize(size(px(1100.), px(700.)));
    cx.run_until_parked();
    let mut at = |name: String| {
        let b = cx.debug_bounds(Box::leak(format!("text-{name}").into_boxed_str())).unwrap_or_else(|| panic!("no {name}"));
        (f32::from(b.size.width), f32::from(b.size.height), f32::from(b.right()))
    };
    for name in ["alone", "nested", "upper", "lower", "second", "carded"] {
        let (width, height, _) = at(name.into());
        assert!(width > 30. && height < 25., "{name}: {width} by {height}");
    }
    for word in ["wraps ", "folds "] {
        let (width, height, right) = at(word.repeat(60));
        assert!(width > 700. && right < 1100. && (30. ..120.).contains(&height), "{word}: {width} by {height} to {right}");
    }
    let (width, _, right) = at("after".into());
    assert!(width > 20. && right <= 1100., "{width} {right}");
}

#[gpui::test]
fn side_arrows_reach_the_extension_only_when_nothing_is_typed(cx: &mut TestAppContext) {
    let (genie, cx) = open(
        "return { state = { at = '' }, view = function(s) return ui.text(s.at) end,
           input = { on_arrow = function(s, way) s.at ..= way .. ' ' end,
             on_submit = function(s, text) return s.at .. text end } }",
        cx,
    );
    cx.simulate_keystrokes("right right left");
    cx.simulate_input("ac");
    cx.simulate_keystrokes("left");
    cx.simulate_input("b");
    cx.simulate_keystrokes("enter");
    assert_eq!(prompts(&genie, cx), ["right right left abc"]);
    cx.simulate_keystrokes("right");
    assert!(genie.read_with(cx, |g, _| g.fault.is_none()));
}
