# pr-tour

A guided tour of a pull request, built by Claude Code and shown in a native
window (Rust + [gpui](https://www.gpui.rs)).

```sh
pr-tour                                          # review board: everything waiting on you
pr-tour https://github.com/owner/repo/pull/123   # tour of one PR
```

Claude reads the diff, the ticket, the design docs and the Slack discussion,
then lays the change out as an ordered set of **stops**: the idea first, then
the core logic, then callers, tests and config. You walk the stops, ask
questions on any line, and collect review comments to post in one go.

## The review board

Run `pr-tour` with no arguments for a kanban board of your review queue. It
reads GitHub every two minutes (and right after you post a review) and puts
each PR in the column its state implies:

| Column | A PR is here when |
|--------|-------------------|
| **Drafts** | the PR is still a draft: pre-review, nothing is asked of you yet |
| **Inbox** | your review is requested and you have not started |
| **In review** | you opened its tour, or have an unsubmitted review on GitHub |
| **Waiting on author** | you commented or requested changes, and nothing has changed since |
| **Re-review** | the author pushed commits or re-requested you after your review, or your review was dismissed |
| **Done** | you approved, or it was merged or closed (kept for 7 days) |

Cards move by themselves. Posting a review from a tour sends the card
forward to *Waiting on author* or *Done*; the author pushing a fix sends it
back to *Re-review*; opening the tour on the new commit moves it to
*In review* again. A card that moved on its own says why ("↩ Moved back from
Waiting on author: New commits since your review") until you open it.

You can also move a card yourself by dragging it or with `⇧H` / `⇧L`. A
manual move is an override, not a new source of truth: it holds until the PR
next changes on GitHub, then automation takes over again. `u` drops the
override immediately.

**Self-review.** Your own open PRs are on the board too, marked "yours".
They move through the same columns: Drafts while a draft, Inbox until you
open the tour, then In review, Waiting on author once you have commented, and
Re-review after your next push. In Inbox they sort below other people's
requests. GitHub does not let you approve or request changes on your own PR,
so the review box only offers Comment. Your PRs never notify, are not counted
as waiting on you, are skipped by "Prepare all", and are not re-toured
automatically when you push; press `p` or open one to get a tour.

**Preparing tours in parallel.** You do not have to open a PR to get its
tour built. `p` queues the selected card and `⇧P` (or the "Prepare N tours"
button) queues everything in Re-review and Inbox that has no tour yet. Claude
builds three at a time while you stay on the board or read another PR; each
card shows "queued", then "preparing tour…" with what Claude is doing, then
"tour ready". Opening a queued PR moves it to the front. Preparing does not
move a card: it stays in Inbox until you actually open it. `pr-tour --prepare`
opens the board and queues everything straight away.

**Stacked PRs.** A stack is a chain of PRs where each is based on the branch
of the one below. pr-tour finds stacks from branch names, so a stack includes
PRs you were never asked to review; they are shown as context, never as work.

- On the board, a stack's cards share a coloured edge and a `stack 2/5` tag,
  and sit together in review order (bottom of the stack first) wherever the
  stack's most urgent card would be.
- The review order is explicit. Among a stack's cards that still need you,
  the one to pick up first carries a filled "▶ review 1st" tag and the rest
  say "review 2nd", "review 3rd". PRs you have already reviewed, and ones not
  assigned to you, take no turn, so the order moves up as you work. Selecting
  a later card offers "Go to #N (review first)".
- A card says what it depends on: "Review #5966 first: this builds on it", or
  "Builds on #5967, which is not assigned to you".
- Selecting a stacked card shows the whole stack as a rail above the detail
  bar, with each PR's state. `[` / `]` move down / up it. Clicking a PR that
  is not on your board opens its tour for reference without adding a card.
- In a tour, the overview lists the stack and `[` / `]` open the PR below /
  above in place. If a PR below the one you opened is still waiting on you,
  the tour says to review that one first and links to it.
- **Requirements across the whole stack.** A single PR's tour can only say
  whether that one diff meets a requirement, which is the wrong question when
  the feature lands in one PR and its tests in the next. "Check requirements"
  on the stack rail (or on any stack tour's overview) runs Claude once over
  every PR in the stack, assigned to you or not, and reports each requirement
  from the ticket and docs once: met, partial, missing or unclear, with the
  PRs that deliver it as links. The rail shows the result in numbers
  ("6 met · 1 missing"). A report belongs to the stack's commits, so a push to
  any PR in it makes it stale and the check is offered again.
  `pr-tour <PR> --stack-check` does the same from the shell.
- Claude is told about the stack when it builds a tour: what each PR is, which
  ones you are reviewing, and to check later PRs before calling something
  missing and earlier PRs before questioning a dependency. A tour built before
  its stack was known says so and offers "Rebuild with stack context".

**Pushes regenerate tours.** A tour describes one commit. When the author
pushes to a PR that already had a tour, the board queues a new one for the new
code on its next refresh, without being asked (also for pushes made while the
app was closed). PRs you have approved, and merged or closed ones, are left
alone. If you have the old tour open, you are not moved off it: a banner says
it is for the previous version and links to the updated tour. Pending comments
stay on the old tour, to submit as they are or re-check against the new code.

**Notifications.** While the app is open, a macOS notification fires
whenever a PR in your queue changes state: a new review request, a new draft,
a draft marked ready for review, a PR back for re-review (the author pushed or
re-requested you), a PR moved back to draft, and a PR merged or closed.
Changes you caused yourself (posting a review, opening a tour, moving a card)
are not announced. Four or more at once arrive as a single summary. They are
sent through `osascript`, so macOS lists them under Script Editor in
Notification settings. `PR_TOUR_NO_NOTIFY=1` turns them off.

Inbox and Re-review are ordered for triage: oldest request first, with
drafts and PRs with failing checks below the ones that are ready. `s` snoozes
a card (dimmed, bottom of its column) for 20 hours or until the PR changes.

| Key | Action |
|-----|--------|
| `h` `j` `k` `l` / arrows | select a card |
| `enter` / double-click | open the PR's tour, in the same window |
| `⇧H` / `⇧L` / drag | move the card a column left / right |
| `u` | back to automatic placement |
| `[` / `]` | select the card below / above in the selected card's stack |
| `p` / `⇧P` | prepare this PR's tour / all waiting tours, in the background |
| `s` | snooze / unsnooze |
| `b` | open on GitHub |
| `r` | refresh now |

Everything happens in one window. Opening a card replaces the board with that
PR's tour; `q`, `esc` or the "← Reviews" button brings the board back. Tours
you have opened stay alive behind the board, so returning to a PR keeps its
drafts, question threads and any answer Claude is still writing. Starting with
a PR link opens that tour first, with the board one `q` away.

`cmd-+` / `cmd--` zoom the whole interface (`cmd-0` resets); the level is
remembered between runs.

`pr-tour --list` prints the same board as text. Board state (what you opened,
moved and snoozed) lives in `~/.local/state/pr-tour/board.json`.

## What you get in a tour

- **Semantic tour.** Hunks are grouped by meaning, not by file. Each stop has
  a narrative, a "what to look for" list, and its hunks. Every hunk in the diff
  appears in exactly one stop; anything Claude forgets lands in a final
  "Remaining changes" stop.
- **Context panel.** The linked ticket, PRD / spike / TDD, and relevant Slack
  threads, each summarised and linked. Sources that were looked for and not
  found are listed too, so an empty panel is never ambiguous.
- **Screenshots and video.** Images and recordings in the PR description show
  at the top of the context panel with their captions. They are downloaded
  ahead of time: the board fetches media for every PR still waiting on you as
  soon as it sees the PR (and again after a push), and a card shows what it
  has ("2 screenshots, 1 video"). Opening or preparing a tour fetches them
  too. Click a screenshot to see it full-size (`←` / `→` move between
  screenshots, `esc` closes). A video shows a still frame and plays in your
  default player when clicked. Claude also lists media it finds on the ticket
  and in design docs; anything that needs a sign-in to download appears as a
  link that opens in the browser instead.
- **Requirements check.** Acceptance criteria from the ticket and docs, each
  marked met / partial / missing / unclear against the diff.
- **Inline questions.** Click any diff line (or press `a` for the whole stop)
  and ask. The answer streams in under that line. Follow-ups continue the same
  thread.
- **Suggested comments, inline.** Claude's proposed review comments sit under
  the line they are about. Add to review as is, edit first, discuss, or
  dismiss. Pending comments stay editable until you submit. You can also write
  your own on any line (`tab` in the composer). The editor is multi-line:
  `enter` saves, `shift-enter` adds a line.
- **One review.** Pending comments are posted together as a single GitHub
  review. On the overview page you choose what it says overall (Comment,
  Approve or Request changes) and confirm before anything is posted. An
  approval can go out with no comments; the other two need at least one.
- **The current file stays in view.** Once a hunk's own header scrolls off the
  top, a bar pinned to the top of the diff names the file (and hunk) you are
  reading, until that hunk ends.
- **Product explainer (experimental).** `e`, or "Product explainer" in the
  sidebar, opens a product-level page for the PR: a headline, a before/after
  table per person or screen affected, sections on how the area works today
  and what changes and why, steps to try it by hand, and open product
  questions. Sections can carry diagrams (user flows, how parts talk to each
  other) with what the PR adds, changes or removes coloured in. Claude writes
  it only when you press "Write the explainer", continuing from the tour's
  session, and it is cached per commit. Diagrams are described by Claude as
  nodes and edges, laid out and drawn by pr-tour as SVG, and rasterised with
  macOS Quick Look, so nothing extra needs installing. Click one to open it
  full size.
- **A summary comment on the review.** "Add a summary comment" in the review
  box writes the review's own comment, as in the box above GitHub's submit
  button. It is posted with the verdict, and on its own is enough to submit.
- **The PR's discussion, inline.** Review threads from GitHub are shown under
  the line they are on, with every reply. A thread whose code has since
  changed is listed under the first stop that touches its file (or on the
  overview), tagged "outdated". Resolved threads are folded to one line.
  On each thread: **Reply** (posts to GitHub as soon as you press enter; it is
  not held with your pending review), **Resolve** / **Unresolve**, **Ask
  Claude** (the thread is passed along with your question) and a link to it
  on GitHub. The overview lists the PR-level conversation and review
  summaries, with bot comments reduced to a line. `r` re-reads the
  discussion; it is also re-read after you reply, resolve or post a review.
  Claude is given the human discussion when it builds a tour, so it does not
  suggest what a reviewer already said. Board cards show how many threads are
  still open.
- **Expand a hunk into its file.** Each hunk has "Show more lines" bars above
  and below it; a click shows 20 more lines of the file as of the PR's head
  commit, up to the start or end of the file or the next hunk. The file comes
  from your local checkout when it has the commit, otherwise from GitHub.
  Expanded lines are for reading only: GitHub does not accept review comments
  on lines outside the diff.
- **Tree-sitter highlighting** for Rust, TypeScript/TSX, JavaScript, Python,
  Go, Ruby, Java, C, Elixir, Lua, Bash, JSON, YAML, TOML, CSS and HTML, in the
  Kanagawa palette. Old and new sides are parsed separately so removed code is
  highlighted in its own context.

## Tour keys

| Key | Action |
|-----|--------|
| `j` / `k` | next / previous stop |
| `o` | overview (summary, requirements, your pending review) |
| `q` / `esc` | back to the review board |
| `[` / `]` | open the PR below / above in the stack |
| `a` | ask about the current stop |
| `e` | product explainer (experimental) |
| `r` | re-read the PR's threads and comments from GitHub |
| click a line | ask or comment on that line |
| click `↑ Show more` / `↓ Show more` | expand the hunk 20 lines up / down |
| `tab` | in the composer: switch between asking Claude and writing a comment |
| `enter` / `shift-enter` / `esc` | in the editor: send or save / new line / close |
| `cmd-+` / `cmd--` / `cmd-0` | zoom in / out / reset |

## How it hooks into Claude Code

pr-tour has no API key and no model code of its own. It drives the `claude`
CLI you already use, so it inherits your login, your model default and every
MCP server you have connected.

- **One session per tour.** Building the tour is a headless
  `claude -p --output-format stream-json --json-schema …` run. Tool calls
  stream into the window as progress ("Linear · get issue ENG-123").
- **Questions fork that session.** Each inline thread is
  `claude --resume <tour session> --fork-session`, so the answer starts with
  the diff, ticket, docs and Slack already in context. Follow-ups resume the
  fork.
- **Ticket, docs and Slack come from your MCP servers.** The prompt tells
  Claude to find the ticket (Linear, Jira, …), the PRD / spike / TDD (Notion,
  Confluence, Google Docs, Linear docs, …) and Slack threads with whatever is
  connected. Nothing is configured here; `claude mcp list` shows what it can
  reach.
- **Read-only by construction.** Every session registers `pr-tour hook-gate`
  as a `PreToolUse` hook (see `src/gate.rs`). It allows read tools (`Read`,
  `Grep`, MCP `get_*` / `list_*` / `search_*` / `read_*`, plain `git log` /
  `gh pr view` style commands) and denies everything else, and
  `--permission-prompts none` denies anything the gate does not cover. A tour
  cannot post to Slack, edit a ticket or touch your working tree. The only
  write pr-tour ever makes is the review you submit yourself.

Claude also reads the code around the diff when it has a checkout of the
repository. From the board, tell pr-tour where your checkouts are in
`~/.config/pr-tour/config.json`:

```json
{ "repos": { "owner/repo": "~/code/repo" } }
```

For a single PR you can instead run it from inside the checkout or pass
`--repo <path>`. pr-tour fetches the PR's head commit into the checkout
(objects only; your branches and working tree are untouched) so Claude can
read files as of the PR. Without a checkout it works from the diff alone.

## Options

```
--repo <path>     Local checkout of the repository
--model <name>    Claude model or alias (default: your Claude Code default)
--refresh         Rebuild the tour even if one is cached for this commit
--prepare         Open the board and build tours for everything waiting on you
--list            Print the review board as text (no window)
--no-ai           Skip Claude; show the diff in file order
--print           Build the tour without a window and print it as JSON
--explain         Write the product explainer and print it as JSON (no window)
--threads         Print the PR's review threads and conversation (no window)
--media           Download and list the PR description's screenshots and videos
--stack-check     Check requirements across the PR's whole stack; print the report
--ask <question>  Ask one question against the cached tour session (no window)
```

Tours are cached per head commit in `~/.cache/pr-tour/`, so reopening a PR is
instant and a new push builds a new tour. If Claude is unavailable the window
still opens with the diff in file order. A cached tour is only
reused if the PR's diff is still the one it was built from: when the base
moves under the same commit (a lower PR in the stack merges, the PR is
retargeted), the tour is rebuilt on open.

## Build

`quick-setup.sh` builds this and links it to `~/.local/bin/pr-tour`. By hand:

```sh
export PATH="$(brew --prefix rustup)/bin:$PATH"   # Homebrew's rustup is keg-only
cargo build --release
cargo test
```

Needs `claude` (Claude Code) and `gh` on `PATH`. gpui is built with
`runtime_shaders`, so the Xcode command line tools are enough; full Xcode is
not required.

## Layout

| File | Role |
|------|------|
| `src/github.rs` | PR metadata, diff and review posting via `gh` |
| `src/diff.rs` | unified-diff parser; stable hunk ids and line anchors |
| `src/tour.rs` | tour model, JSON schema, prompts, invariants, cache |
| `src/claude.rs` | `claude -p` stream-json bridge; new / fork / resume sessions |
| `src/gate.rs` | the read-only `PreToolUse` hook |
| `src/highlight.rs` | tree-sitter highlighting |
| `src/media.rs` | screenshots and videos: discovery, download, video stills |
| `src/triage.rs` | review queue: GitHub query, column rules, automatic moves, local state |
| `src/stack.rs` | stacked PRs: discovery from branch names, prompt context |
| `src/stackcheck.rs` | requirements checked across a whole stack |
| `src/notify.rs` | macOS notifications |
| `src/board.rs` | the kanban board |
| `src/shell.rs` | the window: switches between board and tour, the build queue, zoom |
| `src/app.rs` | the tour: stops, diff, inline threads, suggestions, review |
| `src/input.rs`, `src/md.rs` | multi-line text editor and markdown rendering |

## Limits

- Existing review threads on the PR are not shown.
- Media comes from the PR description, not from PR comments. Videos do not
  play inside the app. Image files changed in the diff are not previewed.
- The board treats a team review request as a request to you, and reads at
  most 50 open PRs per query.
- An approval stays in Done through later pushes unless you are re-requested.
- Notifications only fire while the app is running; clicking one does not
  bring pr-tour to the front.
- Stacks are found among a repository's 100 most recently updated open PRs,
  from same-repo branches only. Once a lower PR merges and GitHub retargets
  the next one, the stack is simply one shorter.
- Highlighting parses each hunk on its own, so a hunk that starts inside a
  multi-line string or comment can be coloured wrongly until the next token.
- Drafts and question threads live in memory; closing the window discards
  them (going back to the board does not). The tour itself is cached.
- Pending comments are not carried over to the regenerated tour after a push.
