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
    muted = 0x727169;
    faint = 0x54546D;
    accent = 0x7E9CD8;
    violet = 0x957FB8;
    green = 0x98BB6C;
    yellow = 0xE6C384;
    orange = 0xFFA066;
    red = 0xE46876;
    aqua = 0x7AA89F;
    del_bg = 0x43242B;
    select_bg = 0x223249;
    select_border = 0x2D4F67;
}

/// A colour at part strength, for backgrounds and lines.
pub fn tint(color: Rgba, strength: f32) -> Rgba {
    Rgba { a: strength, ..color }
}

/// Colours for the series of a chart, in this order. The palette above is made
/// for text and too close together for this; these were checked against
/// `bg_dark` for contrast and for colour-blind readers.
pub fn series(index: usize) -> Rgba {
    const SERIES: [u32; 6] = [0x338CED, 0xE76624, 0x00A888, 0xD28E05, 0xE24D8B, 0x0AAC23];
    rgb(SERIES[index % SERIES.len()])
}

/// Each kind of item keeps one colour everywhere it appears.
pub fn kind(kind: &str) -> Rgba {
    match kind {
        "" => muted(),
        "app" => accent(),
        "file" => aqua(),
        "url" => green(),
        "text" => yellow(),
        "command" => orange(),
        "extension" => violet(),
        other => {
            let palette = [accent(), aqua(), green(), yellow(), orange(), violet()];
            palette[other.bytes().map(usize::from).sum::<usize>() % palette.len()]
        }
    }
}

pub const UI_FONT: &str = ".SystemUIFont";
pub const MONO_FONT: &str = "Menlo";

