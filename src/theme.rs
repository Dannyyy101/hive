//! Color palette, as `0xRRGGBB` literals for [`gpui::rgb`] (`SELECTION` and
//! `MATCH*` are `0xRRGGBBAA` for [`gpui::rgba`]).
//!
//! The only place colors are defined: views use these constants, and the
//! previews get them through [`preview_colors`] and [`markdown_colors`].

use crate::editor::Syntax;

/// Window background.
pub const BG: u32 = 0x12131a;
/// Raised areas: sidebar, buttons, bars.
pub const SURFACE: u32 = 0x191b24;
/// Hairlines between surfaces.
pub const BORDER: u32 = 0x282b38;
/// Primary text.
pub const TEXT: u32 = 0xe6e8f0;
/// Secondary text: labels, hints, status.
pub const TEXT_MUTED: u32 = 0x8b90a3;
/// Accent used sparingly for emphasis.
pub const ACCENT: u32 = 0xf5b544;
/// Errors.
pub const ERROR: u32 = 0xf2706a;
/// Over a rendered block with an error in its source.
pub const ERROR_MARK: u32 = (ERROR << 8) | 0x30;
/// Highlight behind selected text: the accent, translucent.
pub const SELECTION: u32 = (ACCENT << 8) | 0x40;
/// Behind every find match: the secondary text, translucent.
pub const MATCH: u32 = (TEXT_MUTED << 8) | 0x38;
/// Behind the find match Enter goes to next, while it isn't selected.
pub const MATCH_ACTIVE: u32 = (ACCENT << 8) | 0x28;

/// Filled comb tiles (working modules, "+"): a step lighter than the
/// background.
pub const TILE: u32 = 0x1c1f26;
/// Outlines of the decorative grid, faded further out.
pub const TILE_BORDER: u32 = 0x363a4a;

/// Syntax highlighting in the editor, by what the source is. Muted enough
/// that prose in the default text color stays what the eye follows.
pub fn syntax(syntax: Syntax) -> u32 {
    match syntax {
        Syntax::Markup => ACCENT,
        Syntax::Keyword => 0xc49bf0,
        Syntax::Function => 0x7fb4f5,
        Syntax::String => 0x9fd18b,
        Syntax::Number => 0xf09a6c,
        Syntax::Constant => 0x6fd3d6,
        Syntax::Math => 0x6fd3d6,
        Syntax::Comment => TEXT_MUTED,
        Syntax::Error => ERROR,
    }
}

/// The notes' own color, for their icon, outline and glow.
pub const TINT_NOTES: u32 = ACCENT;

/// The palette in the shape the Typst preview takes it.
pub fn preview_colors() -> typst_gpui::Colors {
    typst_gpui::Colors {
        background: BG,
        surface: SURFACE,
        border: BORDER,
        text: TEXT,
        muted: TEXT_MUTED,
        error: ERROR,
        warning: ACCENT,
        selection: SELECTION,
    }
}

/// The palette in the shape the Markdown preview takes it.
pub fn markdown_colors() -> markdown_gpui::Colors {
    markdown_gpui::Colors {
        background: BG,
        surface: SURFACE,
        border: BORDER,
        text: TEXT,
        muted: TEXT_MUTED,
        link: ACCENT,
        code: BORDER,
    }
}
