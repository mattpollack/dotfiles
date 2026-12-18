#!/usr/bin/env bash
# Claude Code MCP resolver for the Neovim bridge.
#
# Computes the per-tmux-session nvim socket path (the SAME scheme that
# config/nvim/lua/nvim-mcp.lua uses on the editor side), exports it, and
# hands off to mcp-neovim-server.
#
#   /tmp/nvim-<session>.sock   when running inside tmux
#   /tmp/nvim                  fallback outside tmux
#
# NOTE: Claude Code spawns this once per session and keeps mcp-neovim-server
# alive, so the socket is resolved at connect time. Switching to a different
# tmux session mid-session requires reconnecting MCP (/mcp) or restarting Claude.
set -euo pipefail

sock="/tmp/nvim"

if [ -n "${TMUX:-}" ] && [ -n "${TMUX_PANE:-}" ]; then
  session="$(tmux display-message -p -t "$TMUX_PANE" '#{session_name}' 2>/dev/null || true)"
  if [ -n "$session" ]; then
    sock="/tmp/nvim-${session}.sock"
  fi
fi

export NVIM_SOCKET_PATH="$sock"
exec npx -y mcp-neovim-server
