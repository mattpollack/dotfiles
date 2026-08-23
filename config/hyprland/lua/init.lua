-- Top-level Hyprland config. Assembled from the modules below and rendered
-- into a single hyprland.conf by build.lua — no `source =` chaining needed.

local hyprlang = require("hyprlang")

return hyprlang.concat(
  require("settings"),
  require("keybindings"),
  require("window_rules"),
  require("autostart")
)
