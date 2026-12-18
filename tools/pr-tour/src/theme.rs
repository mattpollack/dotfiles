//! Kanagawa (wave) palette, matching the rest of the dotfiles.

use gpui::{Rems, Rgba, rems, rgb};

/// A size in design pixels at 100% zoom. Sizes are expressed in rems so the
/// whole interface scales when the window's rem size changes (cmd-+ / cmd--).
pub fn sz(pixels: f32) -> Rems {
    rems(pixels / 16.)
}

macro_rules! palette {
    ($($name:ident = $hex:expr;)*) => {
        $(pub fn $name() -> Rgba { rgb($hex) })*
    };
}

palette! {
    bg = 0x1F1F28;
    bg_dark = 0x16161D;
    bg_raised = 0x2A2A37;
    bg_hover = 0x363646;
    border = 0x363646;
    fg = 0xDCD7BA;
    fg_dim = 0xC8C093;
    muted = 0x727169;
    faint = 0x54546D;
    accent = 0x7E9CD8;
    violet = 0x957FB8;
    green = 0x98BB6C;
    yellow = 0xE6C384;
    orange = 0xFFA066;
    red = 0xE46876;
    aqua = 0x7AA89F;
    add_bg = 0x2B3328;
    del_bg = 0x43242B;
    add_fg = 0x76946A;
    del_fg = 0xC34043;
    select_bg = 0x223249;
    select_border = 0x2D4F67;
}

pub const UI_FONT: &str = ".SystemUIFont";
pub const MONO_FONT: &str = "Menlo";

/// Tree-sitter capture names we recognise, most specific first is not
/// required: tree-sitter-highlight picks the longest matching prefix.
pub const CAPTURES: &[(&str, u32)] = &[
    ("attribute", 0xE6C384),
    ("boolean", 0xFFA066),
    ("comment", 0x727169),
    ("constant", 0xFFA066),
    ("constant.builtin", 0xFFA066),
    ("constructor", 0x7AA89F),
    ("embedded", 0xDCD7BA),
    ("escape", 0xC0A36E),
    ("function", 0x7E9CD8),
    ("function.builtin", 0x7FB4CA),
    ("function.macro", 0xE46876),
    ("function.method", 0x7E9CD8),
    ("keyword", 0x957FB8),
    ("label", 0x7FB4CA),
    ("module", 0xE6C384),
    ("number", 0xD27E99),
    ("operator", 0xC0A36E),
    ("property", 0xE6C384),
    ("punctuation", 0x9CABCA),
    ("punctuation.bracket", 0x9CABCA),
    ("punctuation.delimiter", 0x9CABCA),
    ("punctuation.special", 0x7FB4CA),
    ("string", 0x98BB6C),
    ("string.escape", 0xC0A36E),
    ("string.special", 0xC0A36E),
    ("tag", 0xE6C384),
    ("type", 0x7AA89F),
    ("type.builtin", 0x7AA89F),
    ("variable.builtin", 0xE46876),
    ("variable.parameter", 0xB8B4D0),
    ("variable.member", 0xE6C384),
];
