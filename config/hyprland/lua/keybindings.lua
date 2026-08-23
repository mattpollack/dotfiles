-- Keybindings. Mirrors the long-standing Qtile/Sway muscle memory.

local mod = "SUPER"
local alt = "ALT"

local binds = {}

local function add(kind, mods, key, action)
  binds[#binds + 1] = { kind, ("%s, %s, %s"):format(mods, key, action) }
end

--- bind = MODS, KEY, DISPATCHER[, ARGS]
local function bind(mods, key, action)
  add("bind", mods, key, action)
end

--- bindm = MODS, KEY, DISPATCHER  (mouse drag)
local function bindm(mods, key, action)
  add("bindm", mods, key, action)
end

-- Directions shared by focus / move / resize binds.
local motions = {
  { key = "h", arrow = "left", dir = "l", resize = "-40 0" },
  { key = "l", arrow = "right", dir = "r", resize = "40 0" },
  { key = "k", arrow = "up", dir = "u", resize = "0 -40" },
  { key = "j", arrow = "down", dir = "d", resize = "0 40" },
}

---------------
-- Core actions
---------------

bind(mod, "Return", "exec, wezterm")

-- Launcher (noctalia). v5 renamed the binary and moved IPC under `msg`.
local launcher = "exec, noctalia msg panel-toggle launcher"
bind(mod, "space", launcher)
bind(mod, "d", launcher)

bind(mod, "q", "killactive")

bind(mod .. " CTRL", "r", "exec, hyprctl reload")
bind(mod .. " SHIFT", "c", "exec, hyprctl reload")

bind(mod .. " SHIFT", "e", "exit")

---------------
-- Window focus
---------------

for _, m in ipairs(motions) do
  bind(mod, m.key, "movefocus, " .. m.dir)
end
for _, m in ipairs(motions) do
  bind(mod, m.arrow, "movefocus, " .. m.dir)
end

------------------
-- Window movement
------------------

for _, m in ipairs(motions) do
  bind(mod .. " SHIFT", m.key, "movewindow, " .. m.dir)
end
for _, m in ipairs(motions) do
  bind(mod .. " SHIFT", m.arrow, "movewindow, " .. m.dir)
end

----------------
-- Window resize
----------------

for _, m in ipairs(motions) do
  bind("ALT CTRL", m.key, "resizeactive, " .. m.resize)
end

----------------
-- Window states
----------------

bind(mod, "f", "fullscreen, 0")

bind(mod, "t", "togglefloating")
bind(mod .. " SHIFT", "space", "togglefloating")

bind(mod, "a", "changegroupactive")

bind(mod, "e", "layoutmsg, togglesplit")

-------------
-- Workspaces
-------------

for i = 1, 10 do
  local key = i == 10 and "0" or tostring(i)
  bind(alt, key, "workspace, " .. i)
end

for i = 1, 10 do
  local key = i == 10 and "0" or tostring(i)
  bind(alt .. " SHIFT", key, "movetoworkspace, " .. i)
end

bind(mod, "mouse_down", "workspace, e+1")
bind(mod, "mouse_up", "workspace, e-1")

-- Scratchpad (Sway-style)
bind(mod .. " SHIFT", "minus", "movetoworkspacesilent, special")
bind(mod, "minus", "togglespecialworkspace")

--------------
-- Screenshots
--------------

for _, shot in ipairs({ { "3", "output" }, { "4", "region" }, { "5", "window" } }) do
  bind(mod .. " SHIFT", shot[1], ("exec, hyprshot -m %s --clipboard-only"):format(shot[2]))
end

--------------
-- Mouse binds
--------------

bindm(mod, "mouse:272", "movewindow")
bindm(mod, "mouse:273", "resizewindow")

-----------------
-- Media controls
-----------------

bind("", "XF86AudioRaiseVolume", "exec, pamixer -i 5")
bind("", "XF86AudioLowerVolume", "exec, pamixer -d 5")
bind("", "XF86AudioMute", "exec, pamixer -t")

bind("", "XF86AudioPlay", "exec, playerctl play-pause")
bind("", "XF86AudioPause", "exec, playerctl play-pause")
bind("", "XF86AudioNext", "exec, playerctl next")
bind("", "XF86AudioPrev", "exec, playerctl previous")

return binds
