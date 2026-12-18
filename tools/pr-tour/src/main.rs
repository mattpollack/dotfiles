//! pr-tour: a guided, Claude-built tour of a pull request.
//!
//!     pr-tour https://github.com/owner/repo/pull/123

mod app;
mod board;
mod claude;
mod diagram;
mod diff;
mod discussion;
mod explain;
mod gate;
mod github;
mod highlight;
mod input;
mod md;
mod media;
mod notify;
mod shell;
mod stack;
mod stackcheck;
mod theme;
mod tour;
mod triage;

use std::path::PathBuf;

use gpui::{
    App, AppContext, Application, Bounds, KeyBinding, TitlebarOptions, WindowBounds,
    WindowOptions, actions, px, size,
};

use github::PrRef;

actions!(pr_tour, [Quit]);

const USAGE: &str = "\
pr-tour: a guided tour of a pull request, built by Claude Code

USAGE:
    pr-tour [options]                                  Review board: every PR waiting on you
    pr-tour <PR link | owner/repo#number> [options]    Tour of one PR

OPTIONS:
    --repo <path>     Local checkout of the repository (default: the current
                      directory, if it is a checkout of the PR's repo)
    --model <name>    Claude model or alias (default: your Claude Code default)
    --refresh         Rebuild the tour even if one is cached for this commit
    --no-ai           Skip Claude; show the diff in file order
    --prepare         Open the board and start building tours for everything
                      waiting on you
    --list            Print the review board as text (no window)
    --print           Build the tour without a window and print it as JSON
    --explain         Write the product explainer without a window: prints it as
                      JSON and lists the rendered diagrams (experimental)
    --threads         Print the PR's review threads and conversation (no window)
    --media           Download the PR description's screenshots and videos and
                      list them (no window)
    --stack-check     Check requirements across the PR's whole stack and print
                      the report as JSON (no window)
    --ask <question>  Ask a question against the cached tour session and
                      print the answer (no window)
    -h, --help        Show this help

Run it from a checkout of the PR's repository so the tour can read the code
around the diff. Ticket, design-doc and Slack context come from whatever MCP
servers your Claude Code already has connected. Tour sessions are read-only.

The board sends a macOS notification when a new review request arrives;
set PR_TOUR_NO_NOTIFY=1 to turn that off.";

enum Headless {
    No,
    List,
    Print,
    Media,
    Threads,
    Explain,
    StackCheck,
    Ask(String),
}

struct Cli {
    pr: Option<PrRef>,
    repo: Option<PathBuf>,
    model: Option<String>,
    refresh: bool,
    no_ai: bool,
    prepare: bool,
    headless: Headless,
}

impl Cli {
    fn tour_args(&self) -> Result<app::Args, String> {
        Ok(app::Args {
            pr: self.pr.clone().ok_or("this option needs a pull request link")?,
            repo: self.repo.clone(),
            model: self.model.clone(),
            refresh: self.refresh,
            no_ai: self.no_ai,
        })
    }
}

fn parse_args() -> Result<Cli, String> {
    let mut pr = None;
    let (mut repo, mut model, mut refresh, mut no_ai, mut headless) = (None, None, false, false, Headless::No);
    let mut prepare = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => return Err(USAGE.into()),
            "--repo" => repo = Some(PathBuf::from(args.next().ok_or("--repo needs a path")?)),
            "--model" => model = Some(args.next().ok_or("--model needs a name")?),
            "--refresh" => refresh = true,
            "--no-ai" => no_ai = true,
            "--prepare" => prepare = true,
            "--list" => headless = Headless::List,
            "--print" => headless = Headless::Print,
            "--stack-check" => headless = Headless::StackCheck,
            "--media" => headless = Headless::Media,
            "--threads" => headless = Headless::Threads,
            "--explain" => headless = Headless::Explain,
            "--ask" => headless = Headless::Ask(args.next().ok_or("--ask needs a question")?),
            other if other.starts_with('-') => return Err(format!("unknown option {other}\n\n{USAGE}")),
            other => pr = Some(github::PrRef::parse(other).map_err(|e| format!("{e:#}"))?),
        }
    }
    Ok(Cli { pr, repo, model, refresh, no_ai, prepare, headless })
}

/// `--list`: the review board as text. Read-only: it does not record moves.
fn list_board() -> anyhow::Result<()> {
    let (login, cards) = triage::fetch()?;
    let mut repos: Vec<(String, String)> = cards
        .iter()
        .filter(|c| c.state == "OPEN")
        .map(|c| (c.pr.owner.clone(), c.pr.repo.clone()))
        .collect();
    repos.sort();
    repos.dedup();
    let mut stacks = stack::fetch(&repos).unwrap_or_default();
    stacks.retain(|s| s.members.iter().any(|m| cards.iter().any(|c| c.pr == m.pr)));
    let stack_tag = |pr: &PrRef| {
        stacks
            .iter()
            .find_map(|s| s.position(pr).map(|at| format!("  [stack {}/{}]", at + 1, s.len())))
            .unwrap_or_default()
    };
    let store = triage::Store::load();
    let now = triage::now();
    println!("Reviews for @{login}");
    for column in triage::Column::ALL {
        let mut rows: Vec<_> = cards
            .iter()
            .map(|c| {
                let entry = store.entries.get(&c.key()).cloned().unwrap_or_default();
                (c, triage::place(c, &entry, now))
            })
            .filter(|(_, p)| p.column == column)
            .collect();
        rows.sort_by_key(|(c, p)| triage::sort_key(c, p));
        println!("\n{} ({})", column.title(), rows.len());
        for (card, placement) in rows {
            println!(
                "  {:<34} {:>4}  +{:<5} {}\n      {}{}",
                card.key(),
                triage::age(now, card.created),
                card.additions,
                card.title,
                placement.reason,
                stack_tag(&card.pr)
            );
        }
    }
    for stack in &stacks {
        println!("\nStack on {} ({} PRs, bottom first)", stack.trunk, stack.len());
        for (i, m) in stack.members.iter().enumerate() {
            println!("  {}/{}  #{:<6} {}\n        {}", i + 1, stack.len(), m.pr.number, m.title, m.status());
        }
    }
    Ok(())
}

/// `--stack-check`: requirements across the PR's whole stack, headlessly.
/// The report is cached, so the board and tours show it afterwards.
fn stack_check(args: app::Args) -> anyhow::Result<()> {
    let stack = stack::stack_for(&args.pr)
        .ok_or_else(|| anyhow::anyhow!("{}#{} is not part of a stack", args.pr.slug(), args.pr.number))?;
    eprintln!("Stack of {} PRs; gathering diffs", stack.len());
    let request = stackcheck::request(&stack, args.model.clone());
    eprintln!("Running Claude in {}", request.cwd.display());
    let (tx, rx) = smol::channel::unbounded();
    let (structured, text) = smol::block_on(async {
        let run = smol::spawn(claude::run(request, tx));
        let mut done = None;
        while let Ok(event) = rx.recv().await {
            match event {
                claude::Event::Activity(note) => eprintln!("  {note}"),
                claude::Event::Done { text, structured, .. } => done = Some((structured, text)),
                claude::Event::Failed(err) => anyhow::bail!(err),
                _ => {}
            }
        }
        run.await;
        done.ok_or_else(|| anyhow::anyhow!("claude finished without a result"))
    })?;
    let report = stackcheck::finish(&stack, structured, &text)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

/// `--print`: build (and cache) the tour headlessly. Progress goes to stderr,
/// the tour JSON to stdout. Opening the same PR afterwards is instant.
fn print_tour(args: app::Args) -> anyhow::Result<()> {
    let (pr, diff_text) = github::fetch_pr(&args.pr)?;
    let diff = diff::parse(&diff_text);
    let (cwd, has_checkout) = app::working_dir(&args.pr, args.repo.clone());
    if has_checkout {
        github::fetch_head(&cwd, &args.pr);
    }
    eprintln!("{} hunks in {} files; running Claude in {}", diff.hunks.len(), diff.files.len(), cwd.display());
    let stack_text = stack::stack_for(&args.pr).and_then(|s| s.describe(&args.pr));
    let stack_aware = stack_text.is_some();
    let request = claude::Request {
        prompt: tour::build_prompt(
            &args.pr,
            &pr,
            &diff,
            has_checkout,
            stack_text.as_deref(),
        ) + &discussion::fetch(&args.pr).map(|d| d.prompt_section()).unwrap_or_default(),
        cwd: cwd.clone(),
        model: args.model.clone(),
        session: claude::Session::New,
        schema: Some(tour::schema()),
    };
    let (tx, rx) = smol::channel::unbounded();
    let (structured, text, session_id) = smol::block_on(async {
        let run = smol::spawn(claude::run(request, tx));
        let mut done = None;
        while let Ok(event) = rx.recv().await {
            match event {
                claude::Event::Activity(note) => eprintln!("  {note}"),
                claude::Event::Done { text, structured, session_id } => {
                    done = Some((structured, text, session_id))
                }
                claude::Event::Failed(err) => anyhow::bail!(err),
                _ => {}
            }
        }
        run.await;
        done.ok_or_else(|| anyhow::anyhow!("claude finished without a result"))
    })?;
    let built: tour::Tour = match structured {
        Some(value) => serde_json::from_value(value)?,
        None => serde_json::from_str(&text)?,
    };
    let built = built.reconcile(&diff);
    tour::save_cached(
        &args.pr,
        &pr.head_ref_oid,
        &tour::Cached {
            tour: built.clone(),
            session_id,
            cwd: Some(cwd.clone()),
            stack_aware,
            diff: Some(diff.fingerprint.clone()),
        },
    );
    println!("{}", serde_json::to_string_pretty(&built)?);
    Ok(())
}

/// `--explain`: write (and cache) the product explainer headlessly.
fn explain_pr(args: app::Args) -> anyhow::Result<()> {
    let (pr, diff_text) = github::fetch_pr(&args.pr)?;
    let diff = diff::parse(&diff_text);
    let (cwd, has_checkout) = app::working_dir(&args.pr, args.repo.clone());
    let found = match explain::load_cached(&args.pr, &pr.head_ref_oid, &diff).filter(|_| !args.refresh) {
        Some(found) => found,
        None => {
            // Build on the tour's session when there is one.
            let tour = tour::load_cached(&args.pr, &pr.head_ref_oid, &diff);
            let session = tour.as_ref().map(|t| t.session_id.clone()).filter(|s| !s.is_empty());
            let cwd = tour.and_then(|t| t.cwd).filter(|dir| dir.is_dir()).unwrap_or(cwd);
            eprintln!(
                "{}; running Claude in {}",
                if session.is_some() { "continuing from the tour's session" } else { "no tour session; starting from the diff" },
                cwd.display()
            );
            let request = explain::request(&args.pr, &pr, &diff, cwd, has_checkout, session, args.model.clone());
            let (tx, rx) = smol::channel::unbounded();
            let (structured, text) = smol::block_on(async {
                let run = smol::spawn(claude::run(request, tx));
                let mut done = None;
                while let Ok(event) = rx.recv().await {
                    match event {
                        claude::Event::Activity(note) => eprintln!("  {note}"),
                        claude::Event::Done { text, structured, .. } => done = Some((structured, text)),
                        claude::Event::Failed(err) => anyhow::bail!(err),
                        _ => {}
                    }
                }
                run.await;
                done.ok_or_else(|| anyhow::anyhow!("claude finished without a result"))
            })?;
            let found = explain::finish(structured, &text)?;
            explain::save_cached(&args.pr, &pr.head_ref_oid, &diff, &found);
            found
        }
    };
    println!("{}", serde_json::to_string_pretty(&found)?);
    for section in &found.sections {
        if let Some(diagram) = &section.diagram {
            match diagram::render(diagram, &explain::diagram_dir()) {
                Some(png) => eprintln!("diagram \"{}\": {}", diagram.title, png.display()),
                None => eprintln!("diagram \"{}\": could not be drawn", diagram.title),
            }
        }
    }
    Ok(())
}

/// `--ask`: one question against the tour's session, streamed to stdout.
fn ask(args: app::Args, question: &str) -> anyhow::Result<()> {
    use std::io::Write;
    let (pr, diff_text) = github::fetch_pr(&args.pr)?;
    let cached = tour::load_cached(&args.pr, &pr.head_ref_oid, &diff::parse(&diff_text))
        .ok_or_else(|| anyhow::anyhow!("no tour cached for this commit yet; run with --print first"))?;
    let (cwd, _) = app::working_dir(&args.pr, args.repo.clone());
    let cwd = cached.cwd.clone().filter(|dir| dir.is_dir()).unwrap_or(cwd);
    let request = claude::Request {
        prompt: tour::question_prompt(
            &tour::QuestionContext { stop_title: "Overview", line: None },
            question,
        ),
        cwd,
        model: args.model.clone(),
        session: claude::Session::Fork(cached.session_id),
        schema: None,
    };
    let (tx, rx) = smol::channel::unbounded();
    smol::block_on(async {
        let run = smol::spawn(claude::run(request, tx));
        let mut streamed = false;
        while let Ok(event) = rx.recv().await {
            match event {
                claude::Event::Activity(note) => eprintln!("  {note}"),
                claude::Event::Text(text) => {
                    streamed = true;
                    print!("{text}");
                    std::io::stdout().flush().ok();
                }
                claude::Event::Done { text, .. } if !streamed => print!("{text}"),
                claude::Event::Failed(err) => anyhow::bail!(err),
                _ => {}
            }
        }
        run.await;
        println!();
        Ok(())
    })
}

fn main() {
    // Claude Code calls us back as its PreToolUse hook; see gate.rs.
    if std::env::args().nth(1).as_deref() == Some("hook-gate") {
        gate::run_hook();
        return;
    }
    let cli = match parse_args() {
        Ok(cli) => cli,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let headless = match &cli.headless {
        Headless::No => None,
        Headless::List => Some(list_board()),
        Headless::Print => Some(cli.tour_args().map_err(anyhow::Error::msg).and_then(print_tour)),
        Headless::Media => Some(cli.tour_args().map_err(anyhow::Error::msg).map(|args| {
            for item in media::fetch_pr_media(&args.pr) {
                println!(
                    "{:?}  {}\n    {}\n    poster: {}",
                    item.kind,
                    if item.caption.is_empty() { "(no caption)" } else { &item.caption },
                    item.file.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| format!("NOT DOWNLOADED: {}", item.url)),
                    item.poster.as_ref().map(|p| p.display().to_string()).unwrap_or_else(|| "-".into()),
                );
            }
        })),
        Headless::Threads => Some(cli.tour_args().map_err(anyhow::Error::msg).and_then(|args| {
            let found = discussion::fetch(&args.pr)?;
            println!(
                "{} review threads ({} unresolved), {} conversation comments",
                found.threads.len(),
                found.unresolved(),
                found.conversation.len()
            );
            print!("{}", found.prompt_section());
            Ok(())
        })),
        Headless::Explain => Some(cli.tour_args().map_err(anyhow::Error::msg).and_then(explain_pr)),
        Headless::StackCheck => Some(cli.tour_args().map_err(anyhow::Error::msg).and_then(stack_check)),
        Headless::Ask(question) => {
            Some(cli.tour_args().map_err(anyhow::Error::msg).and_then(|args| ask(args, question)))
        }
    };
    if let Some(result) = headless {
        if let Err(err) = result {
            eprintln!("pr-tour: {err:#}");
            std::process::exit(1);
        }
        return;
    }

    Application::new().run(move |cx: &mut App| {
        input::bind_keys(cx);
        shell::bind_keys(cx);
        cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        // One window: a PR link starts on that PR's tour, otherwise on the
        // review board. Either way the other is one keypress away.
        let open = cli.tour_args().ok();
        let model = cli.model.clone();
        let prepare = cli.prepare;
        let bounds = Bounds::centered(None, size(px(1500.), px(950.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("pr-tour".into()), ..Default::default() }),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| shell::Shell::new(model, open, prepare, window, cx)),
        )
        .expect("could not open the window");
        cx.activate(true);
    });
}
