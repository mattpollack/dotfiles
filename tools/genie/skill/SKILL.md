---
name: extensions
description: Write, change or fix genie extensions, the Lua files that make up this launcher's interface. Use whenever someone asks for a tool, view, list, launcher, shortcut or any change to what genie shows or how its input behaves.
---

# genie extensions

Each `*.lua` file in the working directory is one extension, written in Luau. Saving a file
hot-reloads it, and a new or changed one opens on screen while you are working. Modes (below)
are the exception: they reload in place and are reached with the toggle.

1. Read existing extensions first; change one rather than making a near-duplicate.
2. Write the file. The name is its identity: short, lowercase, `like-this.lua`.
3. To change several places in a working file, write the whole file once rather than editing it
   in steps: every save is loaded, and a half-made change shows as an error.
4. Run `genie check like-this.lua` (exactly that form). It loads and draws the extension once.
   It does not run handlers, so re-read those yourself.
5. Say in a sentence what it does and what enter does. Don't paste the code.

## Choosing the parts

An extension is any mix of these, and needs at least one. Prefer parts that combine with other
extensions over a private view.

| To | Use |
|---|---|
| Make things findable in search | `source` |
| Do something with a PR, file, link... from anywhere | `actions` |
| Show details beside a selected item | `preview` |
| Run something by name | `commands` |
| Give something a keyboard shortcut | `key` on an action or command, or `keys` for a view; see Shortcuts |
| Show a screen of its own | `view` |
| Run an interactive program, or several side by side | `ui.terminal` in a `view`; see Terminals |
| Keep something always visible | `widget` |
| Show a list above the search bar | `widget` with `place = "top"` |
| Answer a question with something interactive or live | `view` with `inline = true` |
| Answer a question with a chart, table or list | no extension: draw it in your reply |
| Tell someone when something happens | `watch` and `genie.notify` |
| React to what they are doing | `on` |

`genie ctl list` shows what installed extensions already offer you.

## Shape

```lua
return {
  title = "Pull requests",
  mode = false,                           -- true makes it a text mode, see below
  collapse = true,                        -- false keeps the results area when it is empty
  animate = true,                         -- false makes changes to the view jump; see Movement
  state = { prs = {}, query = "" },      -- plain data only; survives reloads
  persist = { "query" },                  -- state keys that also survive quitting; not for secrets
  schema = { "create table ..." },        -- a database of its own; see Storage
  on_open = function(state) end,          -- optional
  view = function(state)                  -- required unless there is a widget; returns one element
    return ui.list { items = state.prs }
  end,
  input = {                               -- optional
    label = "Filter", icon = "⌕", color = "green", -- the mode toggle; violet is yours alone
    placeholder = "Filter pull requests…",
    submit_label = "Open",                -- shown in the footer
    on_change = function(state, text) state.query = text end,
    on_submit = function(state, text, selected, item) return false end,
    on_arrow = function(state, way) end,  -- "left" or "right"; only while the input is empty
    context = function(state) return "what you should know about the screen" end,
  },
}
```

Change `state` in place inside handlers; the view redraws after each one. `view` must only
read. Because state survives reloads, a changed default for an existing key has no effect:
use a new key if its meaning changes.

## The input

The text input is the main input, always: it exists in every view, keeps the focus, and everything
typed goes to it. There are no other text fields and nothing to tab between. An extension doesn't
add inputs, it changes what this one does while its view is in front: what typing filters
(`on_change`), what enter does (`on_submit`), and what it is for (`label`, `placeholder`). To ask
for a value, change the placeholder and read it in `on_submit`.

By default it prompts you. `on_submit` can redirect it:

- `return true`: handled, nothing is sent.
- `return "text"`: send this prompt instead.
- anything else: send what was typed.

`on_arrow` suits moving between pages, but **left and right only reach it while the input is
empty**. Once anything is typed they move the cursor in the text. So never make it the only way to
do something: add a shortcut, such as cmd-] and cmd-[, that works while typing too. It works in AI
mode, but not while a reply covers the view. Up and down always belong to the list, and move in
the text instead when it has several lines.

`selected` is the highlighted list item's `id`, or nil, and `item` is all of it. With no
`on_submit` and no text, enter runs the item's first action. When nothing matches, return false so
the text still reaches you. cmd-enter always reaches you and cannot be intercepted. Text
starting with `!` is a shell command, which only a person can run: suggest one if it helps. Leave out
`on_submit` unless enter has an obvious meaning. Provide `context` when someone might ask
about what is on screen.

## Items, sources and actions

An item is `{ id, title, subtitle, icon, accessory, kind, value, url, action }`. Give it a
`kind` and every action and preview for that kind works on it, whoever wrote them.

- Kinds genie knows: `file` and `app` (`value` is a path), `url` (`value` is the address),
  `text` (`value` is the text). They can already be opened, revealed or copied.
- Otherwise choose a short noun such as `pr`, `issue` or `branch`, and check whether an
  existing extension already uses one. `value` is what actions need, defaulting to `id`.
  Set `url` whenever there is a web page: opening and copying it then come free.
- Enter opens the item (or copies it, for `text`). To make it do something else, set
  `action = "review"` for an action in this file, or `"other-ext/review"`. Without a `url` or a
  kind genie can open, enter runs the first action in this file.

```lua
source = {
  on_query = function(state, query) end,        -- optional: start a genie.run, or nothing
  items = function(state, query) return {} end, -- reads state only
  filtered = false,                             -- true if items already match the query, in order
},
actions = {
  { name = "review", title = "Review", kinds = { "pr" }, run = function(state, item) end },
},
preview = {
  kinds = { "pr" },
  load = function(state, item) end,             -- optional: genie.run for the details
  view = function(state, item) return ui.text(state.body[item.id] or "") end, -- blank hides it
},
```

Search asks every source on every keystroke, so fetch a list now and then (from `watch`, or when
it is old) and let genie filter it. Only query a service per keystroke if it must do the
matching, with `latest`. In `load`, use `latest` and store results by item id. cmd-k lists every
action for the selected item. `genie.act(item, "name")` runs one; without a name, the first.

## Commands, and tools for you

```lua
commands = {
  { name = "start", title = "Start work", key = "cmd-shift-s",
    tool = "Creates a branch and tmux session. arg: the issue id",
    run = function(state, arg) return "started " .. arg end },
},
```

A command appears in search and `/`. A person gives `arg` by typing `/start ENG-12`; it is nil
if they leave it out or use the key, so handle that. `key` is under
Shortcuts. `tool` describes a command or action for you, and lets you call it with
`genie ctl run ext/start ENG-12`; for an action, pass an item from `genie ctl query` as JSON.
Returned text is the reply, which a person
sees as a notification. Or call `genie.reply(text)` later from a `genie.run` callback. Only
add `tool` to things that are safe for you to run unasked: prefer reading over changing, and say
in the description what it changes.

## Shortcuts

Shortcuts are there so that people never leave what they are doing: hands stay on the keyboard,
focus stays in the text input, and nobody has to reach for the mouse, open another view or
switch app for a common step. They work while something is half typed, and leave it alone.

**Use them often.** Whenever you build or change a view, give a shortcut to each thing people will do
repeatedly: refresh, open, copy, approve, next page, mark done. Anything with a button should
usually have one. Prefer a shortcut that acts on the selected item in place to opening a view for it.

**Make them plain to see.** Genie shows every shortcut that works right now in a strip under the
results, with its `title`, and in cmd-k. So write titles as short verbs, "Refresh" or "Copy link",
keep to about five at a time so that the strip is easy to read, and use `when` to hide the ones that do
nothing. On a button for the same thing, put the key in its label: `"Refresh ⌘R"`. When you finish,
tell the person the shortcuts you added.

Where a shortcut is declared decides where it works. Use the narrowest place that fits:

| Works | Declare it as |
|---|---|
| While this extension's view is in front | `keys`, below |
| While an item of some kind is selected, in any view | `key = "cmd-m"` on the action |
| Everywhere in genie | `key = "cmd-shift-s"` on the command |

```lua
keys = {
  { key = "cmd-r", title = "Refresh", run = function(state, item) end },
  { key = "cmd-backspace", title = "Delete note",
    when = function(state, item) return item ~= nil end,   -- optional; only reads
    run = function(state, item) end },
},
```

`item` is the selected list item, or nil. Use `when` if a shortcut only makes sense on one page or
for some items: while it is false the key is free for the next in line. Two entries may share a key
if their `when`s differ; the first that is true runs.

One thing runs per press: the view in front, else the selected item's action, else the command. So
the same key in different places is fine, and a view behind another has none. Two extensions
wanting one key in the same place is reported as a problem. `genie ctl list` shows every key in
use: check it first, and don't reuse an everywhere key in a view without a reason.

- Every key needs cmd or ctrl, since the rest is typing. Genie keeps cmd with q . n k t a c v x z,
  enter and the arrows, cmd-shift-l, ctrl-a and ctrl-e. `genie check` reports these. Only a view's
  `keys` may take cmd with an arrow, which otherwise moves the cursor in the text: use `when`, and
  keep it for moving between panes or the like.
- Enter, escape, tab and plain arrows are not available here; see `on_submit` and `on_arrow`.
- Holding a key runs it once. Give one to something destructive only if asked.
- Everywhere keys are scarce: use one only for something worth doing from any view.

## Inline views

With `inline = true`, a view you create appears in the conversation instead of opening. Use it to
answer with something to click. Name it `card-something.lua`, fill `state` with what you found,
keep it small, and give it a Done button that calls `genie.remove()`. Its lists show 12 rows.
`genie ctl show name` puts any extension's view in the conversation.

## Watches and events

```lua
watch = { every = 60, run = function(state) end }, -- at least 15 seconds; runs while hidden too
on = {
  shown = function(state, e) end,        -- e.app, e.bundle: the app being used behind genie
  hidden = function(state, e) end,
  app_changed = function(state, e) end,
  claude_done = function(state) end,
},
```

For "tell me when X", watch for it, `genie.notify("...")` once, then `genie.remove()`. Removing
moves the file aside rather than deleting it.

## Background code

Watches, events, sources, previews, widget refreshes and their callbacks run without anyone
asking, so they may only use `genie.run`, `genie.cancel`, `genie.notify` and `genie.remove`. If
someone declines a command, this code cannot ask again until the file changes. Code run through
a tool may use `genie.run`, `cancel`, `notify`, `reply` and `open_extension`.

## Storage

`persist` suits a few settings. For records that accumulate, such as notes, history or bookmarks,
give the extension a `schema` and use SQLite:

```lua
schema = {
  [[create table notes (id integer primary key, body text not null, at integer not null);
    create index notes_at on notes (at)]],
  "alter table notes add column done integer not null default 0",
},
commands = { { name = "note", title = "Add note", run = function(state, arg)
  local changed, id = genie.db.exec("insert into notes (body, at) values (?, ?)", arg, os.time())
end } },
view = function(state)
  local rows = genie.db.query("select id, body from notes where done = :done order by at desc limit 50", { done = false })
  ...
end,
```

- `schema` steps run once each, in order. Never edit, reorder or remove one, even while still
  working on the file: once it has loaded, it has run. Add a step at the end instead.
- `genie.db.query(sql, ...)` returns a list of rows keyed by column, with nulls absent, 10,000 at
  most. It works anywhere, `view` included; since `view` runs on every change, use `limit` and
  indexes. `genie.db.exec(sql, ...)` returns rows changed and the last new id, and works only in
  handlers, background ones included. One statement per call.
- Pass values for `?` one by one, or one table for `:name`. Never build SQL by joining strings.
  Booleans are stored as 0 and 1. Store a table as its fields, or as text from a command.
- Each handler is one transaction: if it fails, none of its writes are kept. A callback from
  `genie.run` is a handler of its own. `attach`, `pragma`, `vacuum` and transactions are refused.
- Full-text search works: `create virtual table ... using fts5(...)`.
- The database is private to this extension, named after its file, and stays when the extension is
  removed or rewritten. Offer others the data through a `source` or a command. No passwords or
  tokens: it is not encrypted.
- `genie check` uses an empty database, so `view` must cope with no rows.

## Shared modules

`local util = require "util"` loads `lib/util.lua`, at the top of a file only. Editing a module
reloads everything that uses it and resets their approvals, so keep modules small and stable.

## Modes

The button left of the input (or tab) switches what typing does. AI, which sends text to you,
is always one choice and cannot be removed or restyled.

- With an extension open, the toggle is between its own text handling and AI. One without
  `on_change` or `on_submit` is always in AI.
- At home, the toggle goes through every extension with `mode = true`, then AI. Make something
  a mode only when it is a general way of using the input, such as a dictionary or a clipboard
  search; a tool for one job should be an ordinary extension. A mode must handle text.
- `search.lua` is the default mode. To make something findable, write a `source`; do not edit
  search. Edit it only to change ranking or layout, and mention that its file search then
  needs approving again.
- A mode shows what sources found by calling `genie.query(text)` from `on_change` and
  `genie.results()` in `view`.

When the view is blank (an empty list, no text) the window shrinks to the input. A mode should
return an empty list until something is typed.

## Terminals

`ui.terminal` shows a real terminal: a shell, `tmux attach`, `claude`, vim, a log. Start it in a
handler, then place it in the view like any element:

```lua
on_open = function(state)                     -- starting one that is running does nothing
  genie.terminal.start("shell", nil, { cwd = genie.home .. "/dotfiles" })  -- nil: their login shell
  genie.terminal.start("log", { "tail", "-f", "/tmp/app.log" })
end,
view = function(state)
  return ui.row {
    ui.terminal { "shell", grow = 2 },        -- twice the width of the column
    ui.column { ui.text "Log", ui.terminal "log", ui.terminal { "tests", rows = 8 } },
  }, { width = 1300, height = 800 }
end,
input = {
  placeholder = "Run in the shell…", submit_label = "Run",
  on_submit = function(state, text)
    genie.terminal.send("shell", text .. "\n")
    genie.set_input("")
    return true
  end,
},
keys = {
  { key = "cmd-r", title = "Run tests", run = function(state)
    genie.terminal.start("tests", { "cargo", "test" }, { cwd = state.repo })
  end },
},
on = { terminal_ended = function(state, e) end },   -- e.id, e.code; only its own
```

- Arrange them with `row`, `column` and `grid`. They share the space there is, `grow` giving one more
  than others, or take `rows` lines. Give the window a size: text is about 7 points wide and 14
  tall, so 80 columns need about 590. Each id can be shown once, and only in the main view.
- **The text input is still the main input**: send what is typed with `on_submit`, and give common
  steps a shortcut. For programs that need every key, such as vim, cmd-t or a click puts the keys
  straight into a terminal and cmd-t takes them back; genie shows this, so don't explain it.
  `genie.terminal.focus(id)` does the same from a handler. Use it only when the person has just asked
  to be in that program.
- While keys go to a terminal, only shortcuts with cmd work. Prefer those in a view that has one.
- `send(id, text)` types text, with `"\n"` for enter. `select(id)` chooses which one cmd-t goes to,
  and takes the keys along if they are going to another.
  `stop(id)` ends and removes it. `list()` gives `{ id, title, running, code, current }`, and
  `read(id, lines)` the text on screen, or the last `lines` lines; both work anywhere. What `read`
  returns in `view` is only as new as the last redraw.
- The person approves the program, as with `genie.run`, and again before changed code types into
  it. Starting, typing and stopping need a key or click, so not background code or tools.
- They keep running when the view closes, the file is edited or genie hides, and end when genie
  quits. For work that must survive that, run tmux inside. Twelve at most.
- Use `genie.run` when only the output matters: a terminal is for watching or interacting.
- If someone may ask about what is in one, return `genie.terminal.read(id)` from `input.context`,
  unless it could show secrets.

## Window layout

`view` can return a second value saying how the window should be arranged while it is in front:

```lua
view = function(state)
  return ui.table { ... }, { width = 1100, height = "fit" }
end,
```

- `width`: 560 to 1600, usually 760. `height`: 240 to 1200, usually 480, or `"fit"` to be as tall
  as the content; a view with a `ui.list` cannot fit, so give it a number.
- `anchor`: where on the screen: `center` (the default), `top`, `bottom`, `left`, `right`,
  `top-left`, `top-right`, `bottom-left` or `bottom-right`.
- `input = "bottom"` puts the text area under the results, as a chat or terminal has it. The text
  area keeps its place on screen while results grow and shrink away from it. It cannot be hidden.

Leave the layout out unless the content needs it: a window that moves between views is harder to
use. Good reasons are a wide table, a dashboard, a log, or a panel to keep beside other work.

Only the view in front decides. Nothing is combined: when another view opens over yours, its
layout applies, and yours returns when the person goes back with escape. So do not try to restore
anything yourself. Widgets, previews and inline views cannot ask for a layout, and a change made
by background code waits until the person next does something. Everything is kept on screen, and
the person can turn layouts off, so never depend on one.

## Widgets

A widget is a small second view that stays on screen in every mode. Use one for something worth
glancing at, such as a count, a status or a running timer, or when someone asks for UI that is
always there. An extension may have both a `view` and a `widget`, or only a `widget`; they share
`state`.

```lua
widget = {
  place = "bar",                   -- or "top", "footer", "float", "menubar"; see below
  every = 60,                      -- optional, seconds, at least 1
  refresh = function(state)        -- runs once on load, then every `every` seconds
    genie.run({ "gh", "api", "notifications" }, function(state, r) state.ok = r.ok end)
  end,
  view = function(state)
    return ui.row { ui.icon "✉", ui.text(state.count), ui.button { "Open", on_click = open } }
  end,
}
```

- `top` sits above the input, full width, up to 150 points tall before it scrolls; `height = 300`
  in the widget changes that, from 60 to 400. With a `ui.list`, only the list scrolls and whatever
  is above it stays as a header, so keep that short. It is the only place that may hold a
  `ui.list`: give the items a `kind` and `url` and clicking opens them.
  At home with nothing typed, up and down move through its list and enter does what a click does;
  once there are results, the arrow keys are theirs. Leave it blank when there is nothing to show.
- Elsewhere it is one row, about 260 points wide in the bar and 160 in the footer; the rest is cut off.
  Use a `ui.row` or a single element. `ui.list` is not allowed there: open the full view instead with
  `genie.open_extension("this-file")` from a button.
- Match `every` to the need: 1 for a visible clock, 60 or more for anything that runs a command.
- A blank view (`ui.text ""`) takes no space, which suits "nothing to report".
- `float` is a small window of its own, 260 by 130 points, that stays when genie hides: for a
  timer or a build. `menubar` shows only the view's text, so keep it to a few characters.
- `refresh` is background code. In the bar and footer it is not called while genie is hidden, so
  compute elapsed time from `os.time()` rather than counting refreshes.
- If the person declines its command, refreshing stops until the file changes. The person can
  turn any widget off from the ⋯ button in the footer.

## Elements

- `ui.column { gap = 8, pad = 0, grow = false, child, child }` (`grow` is true, or a number to take more than others), `ui.row { ... }`.
  `cond and ui.text "x"` is fine: false and nil children are skipped, but nil ends the list
  early, so prefer false.
- `ui.text "hi"` or `ui.text { "hi", size = 14, color = "muted", mono = true, bold = true }`.
  Colors: fg, muted, accent, green, yellow, orange, red, violet, aqua.
- `ui.button { "Save", on_click = function(state) end }`
- `ui.list { items = { { id = "1", title = "One", subtitle = "more", accessory = "File", icon = "/path" } }, on_select = function(state, id) end }`.
  At most one per view. Arrow keys move the selection, clicking calls `on_select`, and enter
  calls `input.on_submit`, so set both.
- `ui.icon { "/Applications/Notes.app", size = 48 }`, size 20 by default.
- `ui.terminal "id"`: see Terminals.
- `ui.divider {}`

An icon, here or as an item's `icon`, is either an absolute path, which draws what Finder shows
for that app, file or folder, or one symbol or emoji such as `"✦"`. For an app use the `path`
from `genie.apps()`. The icon itself is not readable from Lua. If code copies items field by
field, copy `icon` too.

Charts, tables, stats and more are under "Showing information" below. There is nothing else: no
other images, colors outside that list or network. If a request
needs more, say so instead of imitating it.

## Movement

Changes animate by themselves: elements glide to where they go next, new ones fade in, bars and
charts grow to their values, and the window slides to a new size. Just return the new view; never
fake movement with timers or state.

- Genie has to know which element is which. It goes by a card's title, a button's label or a
  terminal's id, and otherwise by order. When rows or cards are made from data that can be added
  to, removed or reordered, give each a `key`: `ui.row { key = pr.id, ... }`. Without one they change
  in place instead of moving. Any element can have a `key`.
- Text that changes does so in place, so counters and clocks are fine. A changing card title or
  button label looks like a new element: give it a `key`.
- Rows of a `ui.list` change at once, to keep up with typing; only the highlight moves.
- `animate = false` turns it off for one extension, for something that changes many times a
  second. People who ask macOS to reduce motion get none.

## Actions (only inside handlers)

- `genie.run({ "gh", "pr", "list" }, function(state, r) end)`: `r.ok`, `r.stdout`, `r.stderr`.
  Runs from the home directory with no shell. The person approves each program, and again
  after every edit to the file, so use few programs and never wrap things in `sh -c`. Always
  handle `r.ok == false`, which is also what a refusal looks like.
  An optional third argument takes `{ latest = "key", max_lines = 500 }`. `latest` cancels the
  previous run with that key, whose callback is never called: use it for anything run from
  `on_change`. `max_lines` stops a command that prints a lot. `genie.cancel(key)` cancels.
- `genie.open(target)`: an http(s) URL or a path from `genie.apps()`.
- `genie.copy(text)`, `genie.set_input(text)`, `genie.ask(prompt)`, `genie.close()`, `genie.hide()`.
  `set_input` does not call `on_change`.
- `genie.new_chat()`: drops the conversation and starts another, like cmd-n. Only from a key or click.
- `genie.notify(text)`: a macOS notification, at most one every 5 seconds.
- `genie.act(item, name)`, `genie.remove()`, `genie.reply(text)`: see above.
- `genie.open_extension(name)` (over this one; escape comes back here), `genie.set_mode("ai" or "text")`.

`genie.apps()` returns `{ { name, path } }`, `genie.extensions()` returns `{ { name, title } }`
`genie.frontmost()` is `{ app, bundle }`, and `genie.home` is the home directory; all work
anywhere. `genie.json(text)` decodes
JSON and also works anywhere; it raises an error on bad input. Each call into an extension
has 250ms. There is no `io` or `os.execute`.
