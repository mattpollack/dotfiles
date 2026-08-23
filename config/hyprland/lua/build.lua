-- Render init.lua to hyprland.conf on stdout.
--
--   lua build.lua > hyprland.conf
--
-- Run from this directory (or set LUA_PATH). Nix does this at build time; see
-- modules/hyprland.nix.

local here = arg[0]:match("^(.*)[/\\][^/\\]*$") or "."
package.path = ("%s/?.lua;%s"):format(here, package.path)

local hyprlang = require("hyprlang")

io.write("# Generated from dotfiles/config/hyprland/lua — do not edit by hand.\n")
io.write("# https://wiki.hyprland.org/Configuring/\n\n")
io.write(hyprlang.render(require("init")))
