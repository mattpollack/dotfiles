#!/usr/bin/env bash
# nvim-bridge-hook.sh (WezTerm side)
# Notify Neovim instances in a tab of a WezTerm layout event.
# Run by config/wezterm/nvim-bridge.lua via wezterm.background_child_process.
#
# Usage: nvim-bridge-hook.sh <event> <tty>...
#   event  pane:split | pane:killed | window:layout-changed
#   tty    /dev/ttysNNN of each pane in the tab (from pane:get_tty_name())

# WezTerm's own PATH may lack the package manager bins nvim lives in.
export PATH="/opt/homebrew/bin:$HOME/.nix-profile/bin:/usr/local/bin:$PATH"

DEBUG="${NVIM_BRIDGE_DEBUG:-0}"
DEBUG_LOG="/tmp/nvim-wezterm-bridge-hook.log"

debug_log() {
  if [ "$DEBUG" = "1" ]; then
    echo "[$(date '+%Y-%m-%d %H:%M:%S')] $*" >> "$DEBUG_LOG"
  fi
}

EVENT_TYPE="$1"
shift
debug_log "Hook triggered: EVENT_TYPE=$EVENT_TYPE ttys=$*"

# Only forward the low-frequency layout events the balancer cares about
case "$EVENT_TYPE" in
  pane:*|window:*) ;;
  *) exit 0 ;;
esac

if ! pgrep -q nvim 2>/dev/null; then
  debug_log "No nvim processes found, exiting"
  exit 0
fi

# nvim's server socket lives under stdpath('run'): $XDG_RUNTIME_DIR or
# $TMPDIR/nvim.$USER/<random>/nvim.<pid>.0. A GUI-spawned process may not
# have TMPDIR set, so ask launchd for the per-user temp dir as a fallback.
if [ -z "$TMPDIR" ]; then
  TMPDIR=$(getconf DARWIN_USER_TEMP_DIR 2>/dev/null)
fi

find_socket() {
  local pid=$1 socket=""
  local name="nvim.${pid}.0"
  if [ -n "$XDG_RUNTIME_DIR" ]; then
    socket=$(find "$XDG_RUNTIME_DIR" -maxdepth 3 -name "$name" -type s 2>/dev/null | head -1)
  fi
  if [ -z "$socket" ] && [ -n "$TMPDIR" ]; then
    socket=$(find "$TMPDIR" -maxdepth 3 -name "$name" -type s 2>/dev/null | head -1)
  fi
  if [ -z "$socket" ]; then
    socket=$(find /tmp -maxdepth 3 -name "$name" -type s 2>/dev/null | head -1)
  fi
  echo "$socket"
}

# Print $1 if it is an nvim process, then recurse into its children. Since
# nvim 0.11 the TUI on the tty is a thin client; the server that owns the
# socket is its child and has no controlling tty, so ps -t alone misses it.
collect_nvim() {
  local pid=$1
  if ps -p "$pid" -o comm= 2>/dev/null | grep -qE '(^|/)nvim$'; then
    echo "$pid"
  fi
  for child in $(pgrep -P "$pid" 2>/dev/null); do
    collect_nvim "$child"
  done
}

NOTIFIED=""

for tty in "$@"; do
  dev="${tty#/dev/}"
  # Every process attached to the pane's tty, then their nvim descendants.
  for root in $(ps -t "$dev" -o pid= 2>/dev/null); do
    for pid in $(collect_nvim "$root"); do
      socket=$(find_socket "$pid")
      debug_log "tty=$dev nvim pid=$pid socket=$socket"
      if [ -S "$socket" ] && ! echo "$NOTIFIED" | grep -q "$socket"; then
        NOTIFIED="$NOTIFIED $socket"
        nvim --server "$socket" --remote-send \
          "<Cmd>lua pcall(require('wezterm-bridge')._emit_from_hook, '$EVENT_TYPE')<CR>" \
          2>/dev/null &
      fi
    done
  done
done

debug_log "Hook complete, notified $(echo "$NOTIFIED" | wc -w | tr -d ' ') nvim instance(s)"
exit 0
