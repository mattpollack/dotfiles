# chrome

Unpacked Chrome extensions, linked to `~/.config/chrome`. Load each via
`chrome://extensions` → Developer mode → Load unpacked.

- `pr-folders/` — Arc-style live folders for GitHub PRs as tab groups.
- `theme/` — Kanagawa theme generator. Run `./gen.py`, then load
  `theme/kanagawa-wave` (matches Neovim) or `theme/kanagawa-dragon`.
  Chrome keeps one theme active at a time.
- `command-bar/` — Arc-style command bar as the New Tab page: tabs, bookmarks,
  history, commands; `Alt+Space` from anywhere.
- `single-new-tab/` — at most one empty New Tab page per window; ⌘T with one
  already open focuses it instead of creating another.
