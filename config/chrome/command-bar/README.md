# Command Bar

Arc-style command bar as Chrome's New Tab page. Open a tab, start typing.

- Results mix **open tabs** (switch to them), **bookmarks**, **recently closed**
  tabs (restore), **history**, and built-in **commands**. Anything that looks
  like a URL opens directly; anything else goes to your default search engine.
- Prefix with `>` to search only commands (close others, clear loose tabs,
  collapse groups, open chrome:// pages, …).
- Empty query shows top sites and recently closed tabs.
- `↑↓` or `ctrl-n/p` move, `⏎` opens, `⌘⏎` opens in a background tab,
  `esc` clears then closes.
- `Alt+Space` opens the bar from any page. Change it at
  `chrome://extensions/shortcuts`.

Styling uses the Kanagawa Wave palette from `../theme/gen.py`.

## Why it redirects

Chrome always focuses the omnibox on a New Tab page and the page cannot take
focus back. `newtab.html` therefore redirects to `palette.html`, a normal
extension URL, where the input can focus itself. The cost is that the address
bar shows the extension URL instead of being empty.

## Install

`chrome://extensions` → Developer mode → Load unpacked → `~/.config/chrome/command-bar`.
Chrome will ask to confirm the New Tab replacement the first time.
