# genie

A launcher whose interface is written while you use it. One text input talks to a long-running
Claude Code session; Claude answers, or writes a Lua extension that appears as soon as it is
saved. Rust and gpui underneath. (The name is a placeholder.)

```bash
cargo run --release                    # cmd-space shows and hides it
cargo run --release -- check file.lua  # test an extension without the window
```

| Key | Does |
|---|---|
| enter | Whatever the open extension says, otherwise prompts Claude |
| cmd-enter | Always prompts Claude; extensions cannot change this |
| tab, or the button on the left | Switch what typing does: search, other text modes, AI |
| `/` | Search extensions and their commands; `/name argument` passes an argument |
| `!` | Run a shell command, such as `!git status`. `cd` sticks, and the up arrow recalls |
| escape | Clear, close the reply, go back to the view underneath, then hide |
| cmd-t | Type straight into a terminal in the view, or go back to the input |
| cmd-shift-l | Ignore the window layouts that extensions and drawings ask for, or allow them again |
| cmd-k | Everything that can be done with the selected item, or with text selected in another app |
| cmd-. / cmd-n / cmd-q | Stop Claude / new conversation / quit |

## Modes

It opens in Search: apps, extensions, files (through Spotlight's index), sums, then the web or
Claude. Search is itself an extension, `search.lua`, so it can be edited like any other; delete
it and the original returns at the next launch. Any extension with `mode = true` joins the
toggle. AI is built in and always there. With nothing to show, the window shrinks to the input.

## Extensions as a platform

Extensions build on each other through *items*. Each has a kind, such as `file` or `pr`.

- A **source** adds items to search, an **action** works on every item of its kinds, and a
  **preview** draws one beside the list. None needs to know who wrote the others.
- **Commands** can be run by name or key. Commands and actions marked as a `tool` can also be
  called by Claude, through `genie ctl`.
- **Watches** and **events** run in the background, even while genie is hidden.
- **Inline views** appear inside the conversation.
- `lib/*.lua` holds shared modules, and `persist` keeps chosen state between launches.
- `schema` gives an extension its own SQLite database, for anything that accumulates.

`skill/SKILL.md` is the full reference.

## Drawn answers

Ask for information and Claude can answer with a chart, table, timeline or list inside its reply.
It writes a fenced `genie` block of Luau, which runs once in a sandbox that can only return
elements: it has no commands, files or callbacks. If it has a mistake, Claude gets one chance to
correct it. Hover a chart for exact values. `skill/DRAWING.md` lists the elements, which extensions can use too.

## Window layout

A view can ask for a window size, a place on the screen, and the text area above or below its
results. A drawing can ask for all but the last. Only what is in front decides, so nothing is
combined or fought over. Views open over each other as a stack: escape goes back to the one
underneath, as it was left, and the window returns to what that one wants. The text area keeps its
place while results come and go, background code cannot move the window, and it always stays on
screen.

## Shortcuts

Extensions can have their own shortcuts, in three places: a view (`keys`), a kind of item (`key` on
an action) or all of genie (`key` on a command). What is in front decides, as with window layout: a
press goes to the open view, else to the selected item, else to a command, and only one thing runs.
A view behind another gets its keys back when you return to it. The ones that work right now are shown
in a strip under the results, where they can be clicked, and in cmd-k.
If two extensions want one key in the same place, the first by name has it and the clash is shown.
Genie's own keys and plain typing cannot be taken, and no shortcut works outside genie's window.

## Terminals

An extension can show terminals and arrange them in rows, columns and grids (`ui.terminal`). The text
input stays the main input, and the extension decides where what you type goes. cmd-t, or a click, sends
every key straight to a terminal instead, for vim, tmux and the like; cmd-t again takes them back,
as does hiding genie. Drag to select, cmd-c and cmd-v copy and paste, and shift keeps the mouse from a
program that uses it. They keep running while genie is hidden and end when it quits.

## Movement

Changes animate by default, in extensions too: the window slides between sizes with the text area
kept still, elements glide to new places, new ones fade in, the highlight moves between rows, and bars
and charts grow to their values. Each takes under half a second and nothing waits for it: keys and
clicks work throughout. An extension can opt out with `animate = false`. Reduce Motion in macOS's
Accessibility settings turns it all off, from the next launch.

## Widgets

An extension can also keep a small `widget` on screen in every mode, in a bar under the input or
in the footer, and refresh it on a timer while genie is visible. Two more places outlast the
panel: `float`, a small window of its own, and `menubar`. The ⋯ button in the footer turns
each one on or off.

## How it fits together

- `input.rs`, `app.rs`: the input, footer and approval bar belong to Rust. An extension can hook
  change and submit, but if it fails or does not claim the text, the text goes to Claude.
- `host.rs`, `node.rs`: each extension is a sandboxed Luau VM that returns a tree of plain data.
  State is kept across reloads, and a version that fails to load never replaces one that works.
- `platform.rs`: sources, actions, previews, commands, events, watches and Claude's tools.
- `db.rs`: each extension's SQLite database, and what its SQL may not do.
- `terminal.rs`, `terminals.rs`: programs on ptys, drawn with `alacritty_terminal` keeping the screen; and
  which one has the keyboard.
- `motion.rs`: animation, by comparing each frame with the last.
- `layout.rs`: where the window goes, and who decides.
- `figure.rs`, `markdown.rs`, `draw.rs`: charts and the like, Claude's replies, and painting both.
- `shell.rs`: `!` commands.
- `system.rs`, `panel.rs`, `icons.rs`: the macOS parts. `control.rs`: the `genie ctl` socket.
- `claude.rs`: one `claude` process with streaming input, resumed across restarts.
- `skill/SKILL.md`: the extension API, as taught to Claude. Update it whenever the API changes.

## What is trusted

A `!` command runs as you, unasked, because you typed it. Extensions cannot start one.
What it prints is included with your next prompt to Claude, so avoid printing secrets.

Claude can run any command and edit any file, using Claude Code's auto mode: an automated check
reviews actions instead of asking you, following the auto-mode rules in your own
`~/.claude/settings.json`, which is loaded along with its model and plugins. The check can be
wrong in both directions. Every command is listed in the conversation: steps fold into one line
once done, so click it to read them, while blocked ones stay in view. And cmd-. stops it. MCP servers are not loaded, and Claude's editing tools cannot touch genie's
state directory, where approvals are kept. Set `GENIE_AUTO=0` to limit Claude to the extensions
directory, `genie check` and `genie ctl`.

Extensions have no file or network access. Running
a command needs your approval, per program, and editing the file revokes it. The exception is
the unmodified `search.lua`, which may run `mdfind` and `open`. Approving a program
lets that version run it with any arguments, so be careful with shells and interpreters.

Starting a terminal needs the same approval, and lets that version of the extension type into it: in
a shell that means running anything, though only on a key or click of yours. Once edited, it has
to ask before typing again. Programs in a terminal cannot read or set the clipboard.

An extension's SQL reaches only its own database, up to 256 MB: it cannot open or write another
file. The database is not encrypted.

Code nobody asked for (watches, events, sources, previews, refreshes) can run approved commands,
notify, and change its own state. It cannot touch the input, prompt Claude, copy or open
anything. Claude can call only what an extension marks as a tool, but then without asking each
time. Opening a file never runs it: scripts and programs are shown in Finder instead. Text
selected in another app reaches an extension only when you run its action on it; reading it
needs Accessibility permission, which genie never asks for.

## Files and settings

Extensions live in `~/.config/genie/extensions`; the session and approvals in
`~/.local/state/genie`. What extensions store is in `data` there: `NAME.db` (SQLite) and
`NAME.json` (`persist`). That is outside this repository, so it is never committed, and not backed
up by it either. Removing an extension leaves its data; delete the files to start afresh. Environment: `GENIE_HOTKEY` (default `cmd+space`), `GENIE_MODEL`,
`GENIE_AUTO` (`0` stops Claude running commands),
`GENIE_CLAUDE` (path to the binary), `GENIE_HOME` (move all files), `GENIE_PIN` (stay visible
when focus is lost).
