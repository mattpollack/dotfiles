#!/usr/bin/env python3
"""Generate Chrome theme extensions from the Kanagawa palette.

Mirrors config/nvim/lua/theme.lua: palette values come from rebelot/kanagawa.nvim,
and the mapping below assigns them to Chrome UI roles. Run after editing:

    ./gen.py            # writes kanagawa-wave/manifest.json and kanagawa-dragon/manifest.json

Load one of the output folders via chrome://extensions → Load unpacked.
Chrome allows a single active theme, so loading one replaces the other.
"""
import json
import pathlib
import re

PALETTE = {
    # Wave / shared
    "sumiInk0": "#16161D", "sumiInk1": "#181820", "sumiInk2": "#1a1a22",
    "sumiInk3": "#1F1F28", "sumiInk4": "#2A2A37", "sumiInk5": "#363646", "sumiInk6": "#54546D",
    "waveBlue1": "#223249", "waveBlue2": "#2D4F67",
    "fujiWhite": "#DCD7BA", "oldWhite": "#C8C093", "fujiGray": "#727169",
    "springViolet1": "#938AA9", "crystalBlue": "#7E9CD8", "springBlue": "#7FB4CA",
    "carpYellow": "#E6C384", "waveRed": "#E46876",
    # Dragon
    "dragonBlack0": "#0d0c0c", "dragonBlack1": "#12120f", "dragonBlack2": "#1D1C19",
    "dragonBlack3": "#181616", "dragonBlack4": "#282727", "dragonBlack5": "#393836",
    "dragonBlack6": "#625e5a", "dragonWhite": "#c5c9c5", "dragonGray": "#a6a69c",
    "dragonGray2": "#9e9b93", "dragonGray3": "#7a8382", "dragonBlue2": "#8ba4b0",
    "dragonViolet": "#8992a7", "dragonYellow": "#c4b28a",
}

# Chrome role -> palette name. Roles follow the kanagawa "ui" theme table:
#   frame     ≈ bg_m3 (float/sidebar background, darkest)
#   toolbar   ≈ bg     (editor background; also the active tab)
#   omnibox   ≈ bg_search / pmenu
VARIANTS = {
    "wave": {
        "name": "Kanagawa Wave",
        "colors": {
            "frame": "sumiInk0",
            "frame_inactive": "sumiInk1",
            "toolbar": "sumiInk3",
            "tab_text": "fujiWhite",
            "tab_background_text": "oldWhite",
            "tab_background_text_inactive": "fujiGray",
            "bookmark_text": "oldWhite",
            "toolbar_button_icon": "oldWhite",
            "omnibox_background": "waveBlue1",
            "omnibox_text": "fujiWhite",
            "ntp_background": "sumiInk3",
            "ntp_text": "fujiWhite",
            "ntp_link": "crystalBlue",
            "button_background": "sumiInk4",
        },
    },
    "dragon": {
        "name": "Kanagawa Dragon",
        "colors": {
            "frame": "dragonBlack0",
            "frame_inactive": "dragonBlack1",
            "toolbar": "dragonBlack3",
            "tab_text": "dragonWhite",
            "tab_background_text": "dragonGray",
            "tab_background_text_inactive": "dragonGray3",
            "bookmark_text": "dragonGray",
            "toolbar_button_icon": "dragonGray",
            "omnibox_background": "dragonBlack4",
            "omnibox_text": "dragonWhite",
            "ntp_background": "dragonBlack3",
            "ntp_text": "dragonWhite",
            "ntp_link": "dragonBlue2",
            "button_background": "dragonBlack5",
        },
    },
}


def rgb(hex_color):
    h = hex_color.lstrip("#")
    return [int(h[i:i + 2], 16) for i in (0, 2, 4)]


def build(variant, spec):
    out = pathlib.Path(__file__).parent / f"kanagawa-{variant}"
    out.mkdir(exist_ok=True)
    manifest = {
        "manifest_version": 3,
        "name": spec["name"],
        "version": "1.0",
        "description": f"{spec['name']} palette for the Chrome frame, generated from dotfiles/config/chrome/theme/gen.py",
        "theme": {
            "colors": {role: rgb(PALETTE[name]) for role, name in spec["colors"].items()},
            "properties": {"ntp_logo_alternate": 1},
        },
    }
    text = json.dumps(manifest, indent=2)
    # Keep each [r, g, b] on one line.
    text = re.sub(r"\[\s+(\d+),\s+(\d+),\s+(\d+)\s+\]", r"[\1, \2, \3]", text)
    (out / "manifest.json").write_text(text + "\n")
    print(f"wrote {out / 'manifest.json'}")


if __name__ == "__main__":
    for variant, spec in VARIANTS.items():
        build(variant, spec)
