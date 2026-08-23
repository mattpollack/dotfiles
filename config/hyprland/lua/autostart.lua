-- Programs launched with the session. Order is preserved.

return {
  { "exec-once", {
    -- Import systemd environment to fix input device access on first login
    "systemctl --user import-environment XDG_SESSION_TYPE XDG_CURRENT_DESKTOP",
    "dbus-update-activation-environment --systemd WAYLAND_DISPLAY XDG_CURRENT_DESKTOP",

    -- noctalia (launcher, wallpapers; no bar) is started by its systemd user
    -- service — see programs.noctalia.systemd in modules/hyprland.nix.

    -- Notification daemon
    "mako",

    -- Optional, uncomment to enable:
    -- "wl-paste --watch cliphist store",   -- clipboard manager
    -- "hypridle",                          -- idle management
    -- "waybar",                            -- status bar, if you want one back
    -- "nm-applet --indicator",             -- network manager applet
    -- "blueman-applet",                    -- bluetooth manager
  } },
}
