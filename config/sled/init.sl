# Sled config, ported from ../nvim (options.lua, keymaps.lua, commands.lua, autocmds.lua).
# Symlinked to ~/.config/sled. Plugins with no Sled equivalent are listed at the end.

# --- Commands (commands.lua) ---------------------------------------------------------

# :SearchToQF: every match of the last search in this buffer into the quickfix list.
fn searchToQf() ! editor = match editor.register("/") {
  none => editor.message("No active search pattern.")
  reg => do {
    let pattern = reg.text
    let path = editor.path() ?? ""
    let hits = editor.search(pattern)
    if hits.count == 0 {
      editor.message("No matches found for pattern: ${pattern}")
    } else {
      editor.setQuickfix("Search: ${pattern}", hits.map(h => {
        path: path, line: h.line, col: h.col, text: editor.line(h.line) ?? ""
      }))
      editor.ex("copen")
    }
  }
}

# :YankFilePath: the buffer's path into the clipboard.
fn yankFilePath() ! {read(editor.buffers), editor.registers, editor.messages} = match editor.path() {
  none => editor.message("buffer has no file")
  p => editor.setRegister("+", p, false)
}

fn stripEnd(s: String) -> String =
  if s.endsWith(" ") or s.endsWith("\t") { stripEnd(s.substring(0, s.length - 1)) } else { s }

# :Trim: strip trailing whitespace (autocmds.lua does this on BufWritePre; Sled has no
# pre-write hook, so it is a command, run by <leader>w before writing).
fn trim() ! editor.buffers = do {
  let lines = editor.lines()
  let trimmed = lines.map(l => stripEnd(l))
  if trimmed != lines { editor.replaceLines(0, lines.count - 1, trimmed) }
}

# --- Options (options.lua) -----------------------------------------------------------

do {
  editor.ex("set nu rnu ts=2 sw=2 et nowrap hls is ic so=20 mapleader=<Space>")
}

# --- Keymaps (keymaps.lua) -----------------------------------------------------------

do {
  # Keep the cursor centred after big moves and search jumps.
  editor.ex("nnoremap <C-d> <C-d>zz")
  editor.ex("nnoremap <C-u> <C-u>zz")
  editor.ex("nnoremap <C-f> <C-f>zz")
  editor.ex("nnoremap <C-b> <C-b>zz")
  editor.ex("nnoremap n nzz")
  editor.ex("nnoremap N Nzz")
  editor.ex("nnoremap <C-o> <C-o>zz")
  editor.ex("nnoremap <C-i> <C-i>zz")

  # Project: <leader>pf/pg/pl were Telescope and Oil.
  editor.ex("nnoremap <leader>pf :find ")
  editor.ex("nnoremap <leader>pg :grep ")
  editor.ex("nnoremap <leader>pl :e .<CR>")

  # LSP
  editor.bind("normal", "<leader>lr", "lsp.rename")
  editor.bind("normal", "<leader>lf", "lsp.format")
  editor.bind("normal", "<leader>lh", "lsp.hover")
  editor.bind("normal", "<leader>le", "lsp.hover")
  editor.bind("normal", "<leader>lgd", "lsp.definition")
  editor.bind("normal", "<leader>lgr", "lsp.references")

  # Diagnostics
  editor.bind("normal", "<leader>dn", "lsp.next_diagnostic")
  editor.bind("normal", "<leader>dp", "lsp.prev_diagnostic")

  # Quickfix
  editor.ex("nnoremap <leader>qq :copen<CR>")
  editor.ex("nnoremap <leader>qn :cnext<CR>")
  editor.ex("nnoremap <leader>qp :cprev<CR>")
  editor.ex("nnoremap <leader>qd :Diagnostics<CR>")
  editor.ex("nnoremap <leader>qs :SearchToQF<CR>")
  editor.bind("normal", "<leader>qc", () => editor.setQuickfix("", []))

  # Tabs
  editor.ex("nnoremap <leader>tn :tabnew<CR>")
  editor.ex("nnoremap <leader>tc :tabclose<CR>")
  editor.ex("nnoremap <leader>to :tabonly<CR>")
  editor.ex("nnoremap <leader>th gT")
  editor.ex("nnoremap <leader>tl gt")
  range(1, 10).map(n => editor.ex("nnoremap <leader>t${n} ${n}gt"))

  # Write, trimming trailing whitespace first.
  editor.bind("normal", "<leader>w", () => do {
    trim()
    editor.ex("w")
  })

  editor.defineCommand("SearchToQF", () => searchToQf(), "search matches into the quickfix list")
  editor.defineCommand("YankFilePath", () => yankFilePath(), "yank the file path to the clipboard")
  editor.defineCommand("Trim", () => trim(), "strip trailing whitespace")
  editor.ex("command! -nargs=1 Google !open 'https://google.com/search?q=<args>'")
  editor.ex("command! -nargs=1 Godoc !open 'https://pkg.go.dev/search?q=<args>'")
  editor.ex("command! Open !open -R %")
}

# Not ported (no Sled equivalent yet):
# - Plugins: Telescope (fuzzy finding; :find and :grep stand in), Oil, fugitive and
#   diffview (<leader>g…), harpoon, DAP (<leader>b…), zen mode, Copilot, blink.cmp,
#   mini.diff, the kanagawa theme.
# - LSP: code action, type definition, implementation, :LspInfo; servers other than Slang.
# - Options: softtabstop, smartindent, cursorcolumn, clipboard=unnamed, winborder.
# - Commands: Blame, Cursor, PrettierFormat, Mockoon*, BufCleanup, Godot.
# - Autocmds: trim on save (see :Trim), auto-nohlsearch, auto-closing buffers with
#   their window, the markdown status line, the Godot server.
