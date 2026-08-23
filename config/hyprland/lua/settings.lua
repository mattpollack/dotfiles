-- Monitors, environment, look and feel, input.
-- https://wiki.hyprland.org/Configuring/Variables/

local c = require("colors")

local activeBorder = c.rgba(c.blue, 0xe6)
local inactiveBorder = c.rgba(c.surface0, 0xe6)

local scale = 1.5
local cursorSize = 24

return {
  -- https://wiki.hyprland.org/Configuring/Monitors/
  { "monitor", ",3840x2160@120,auto," .. scale },

  -- https://wiki.hyprland.org/Configuring/Environment-variables/
  { "env", {
    -- Session type for proper input device access
    "XDG_SESSION_TYPE,wayland",
    "XDG_CURRENT_DESKTOP,Hyprland",
    "XDG_SESSION_DESKTOP,Hyprland",

    -- Scaling for HiDPI displays
    "GDK_SCALE," .. scale,
    "QT_AUTO_SCREEN_SCALE_FACTOR,1",
    "ELECTRON_OZONE_PLATFORM_HINT,wayland",

    "XCURSOR_SIZE," .. cursorSize,
    "HYPRCURSOR_SIZE," .. cursorSize,
    "HYPRCURSOR_THEME,rose-pine-hyprcursor",
  } },

  { "general", {
    gaps_in = 2,
    gaps_out = 4,

    border_size = 1,
    ["col.active_border"] = activeBorder,
    ["col.inactive_border"] = inactiveBorder,

    -- Set to true to enable resizing windows by clicking and dragging on borders and gaps
    resize_on_border = false,

    -- See https://wiki.hyprland.org/Configuring/Tearing/ before turning this on
    allow_tearing = false,

    layout = "dwindle",
  } },

  { "decoration", {
    rounding = 4,
    rounding_power = 2,

    -- Transparency of focused and unfocused windows
    active_opacity = 1.0,
    inactive_opacity = 1.0,

    shadow = {
      enabled = true,
      range = 4,
      render_power = 3,
      color = c.rgba(c.shadow, 0xee),
    },

    -- https://wiki.hyprland.org/Configuring/Variables/#blur
    blur = {
      enabled = true,
      size = 6,
      passes = 2,
      vibrancy = 0.1696,
    },
  } },

  -- https://wiki.hyprland.org/Configuring/Animations/
  -- Ordered: beziers must be defined before the animations that reference them.
  { "animations", {
    { "enabled", true },

    { "bezier", {
      "easeOutQuint,0.23,1,0.32,1",
      "easeInOutCubic,0.65,0.05,0.36,1",
      "linear,0,0,1,1",
      "almostLinear,0.5,0.5,0.75,1.0",
      "quick,0.15,0,0.1,1",
    } },

    { "animation", {
      "global, 1, 0.3, default",
      "border, 1, 0.2, easeOutQuint",
      "windows, 1, 0.2, easeOutQuint",
      "windowsIn, 1, 0.2, easeOutQuint, popin 87%",
      "windowsOut, 1, 0.15, linear, popin 87%",
      "fadeIn, 1, 0.15, almostLinear",
      "fadeOut, 1, 0.15, almostLinear",
      "fade, 1, 0.2, quick",
      "layers, 1, 0.2, easeOutQuint",
      "layersIn, 1, 0.2, easeOutQuint, fade",
      "layersOut, 1, 0.15, linear, fade",
      "fadeLayersIn, 1, 0.15, almostLinear",
      "fadeLayersOut, 1, 0.15, almostLinear",
      "workspaces, 1, 0.2, almostLinear, fade",
      "workspacesIn, 1, 0.15, almostLinear, fade",
      "workspacesOut, 1, 0.2, almostLinear, fade",
    } },
  } },

  -- https://wiki.hyprland.org/Configuring/Dwindle-Layout/
  { "dwindle", {
    preserve_split = true,
  } },

  -- https://wiki.hyprland.org/Configuring/Master-Layout/
  { "master", {
    new_status = "master",
  } },

  { "misc", {
    force_default_wallpaper = -1, -- -1 disables the default wallpapers completely
    disable_hyprland_logo = true,
  } },

  { "group", {
    ["col.border_active"] = activeBorder,
    ["col.border_inactive"] = inactiveBorder,

    groupbar = {
      enabled = true,
      font_size = 10,
      height = 16,
      gradients = true,
      render_titles = true,
      text_offset = 0,

      rounding = 3,
      indicator_height = 3,
      indicator_gap = 2,

      gaps_in = 2,
      gaps_out = 4,

      ["col.active"] = c.rgba(c.overlay0, 0xe6),
      ["col.inactive"] = inactiveBorder,
      text_color = c.rgb(c.text),
    },
  } },

  { "input", {
    kb_layout = "us",
    kb_variant = "",
    kb_model = "",
    kb_options = "",
    kb_rules = "",

    follow_mouse = 1,
    accel_profile = "flat",

    sensitivity = 0, -- -1.0 - 1.0, 0 means no modification

    repeat_delay = 250,
    repeat_rate = 40,
  } },

  -- Gestures were deprecated in newer Hyprland versions:
  -- { "gestures", { workspace_swipe = true } },
}
