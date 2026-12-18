# dotfiles

Portable dotfiles for macOS. Used standalone via `quick-setup.sh`, or as a git submodule inside the private `home-manager` repo for Nix-managed hosts.

## Structure

```
home/       → symlinked to ~/           (.zshrc, .tmux.conf)
config/     → symlinked to ~/.config/   (nvim/, tmux/, wezterm/, git/, ...)
tools/      → standalone programs, built by quick-setup.sh and linked into ~/.local/bin
              (pr-tour/: Rust + gpui PR review tour driven by Claude Code; see its README)
```

## Quick setup (macOS, no Nix)

```bash
./quick-setup.sh
```

Installs Homebrew (if absent), runs `brew bundle`, symlinks dotfiles, and sets up tmux plugins. After running: `source ~/.zshrc`, then in Neovim `:Lazy sync`.

## Hyprland

`config/hyprland/lua/` is the source of truth — Hyprland only reads hyprlang
(`.conf`), so the Lua is rendered to a single `hyprland.conf` at nix build time
by `modules/hyprland.nix` in the parent repo. Never edit a generated `.conf`.

```
lua/init.lua          assembles the modules below in order
lua/settings.lua      monitors, env, look and feel, input
lua/keybindings.lua   bind / bindm
lua/window_rules.lua  windowrule
lua/autostart.lua     exec-once
lua/colors.lua        Catppuccin Mocha palette
lua/hyprlang.lua      Lua table -> hyprlang serialiser
lua/build.lua         entry point: `lua build.lua > hyprland.conf`
```

A module returns an ordered list of `{ key, value }` pairs. A value is a scalar
(`key = value`), a list of scalars (the key repeats — `bind`, `env`,
`exec-once`), or a nested table (a `key { ... }` section). Within a section, the
array part is emitted in order and the remaining keys are sorted, so use the
array part only where order matters (beziers before the animations using them).

## Nix users

This repo is consumed as a submodule in the private `home-manager` repo. Nix modules reference files here via relative paths — no duplication. Tmux plugins are nix-managed there instead of TPM.
