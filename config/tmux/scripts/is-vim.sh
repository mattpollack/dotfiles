#!/bin/sh
# vim-tmux-navigator check: is an interactive vim/nvim/fzf running on this pane's tty?
# Same as the plugin's default pattern, but ignores non-interactive nvim instances
# (e.g. MCP servers launched as `nvim --clean -l server.lua` under Claude Code),
# which otherwise make the pane look like vim and swallow C-h/j/k/l.
# Usage: is-vim.sh <pane_tty>
ps -o state= -o args= -t "$1" \
  | grep -vE -- ' (-l|--headless|--embed|-es|-Es)( |$)' \
  | awk '$1 !~ /^[TXZ]/ { print $2 }' \
  | grep -iqE '^(\S+/)?g?\.?(view|l?n?vim?x?|fzf)(diff)?(-wrapped)?$'
