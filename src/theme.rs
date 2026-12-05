//! Color palette, as `0xRRGGBB` literals for [`gpui::rgb`] (`SELECTION` and
//! `MATCH*` are `0xRRGGBBAA` for [`gpui::rgba`]).
//!
//! The only place colors are defined: views use these constants, and the
//! Typst preview gets them through [`preview_colors`].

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
/// Highlight behind selected text: the accent, translucent.
pub const SELECTION: u32 = (ACCENT << 8) | 0x40;
/// Behind every find match: the secondary text, translucent.
pub const MATCH: u32 = (TEXT_MUTED << 8) | 0x38;
/// Behind the find match Enter goes to next, while it isn't selected.
pub const MATCH_ACTIVE: u32 = (ACCENT << 8) | 0x28;

/// Comb tiles holding a module: a small step lighter than the background,
/// enough to stand apart from the decorative grid around them.
pub const TILE: u32 = 0x1a1c24;
pub const TILE_BORDER: u32 = 0x363a4a;

// Each module's own color, for its icon and its tile's tint and glow.
pub const TINT_NOTES: u32 = ACCENT;
pub const TINT_CALENDAR: u32 = 0x6ea8fe;
pub const TINT_GITHUB: u32 = 0xa98bf5;
pub const TINT_SETTINGS: u32 = 0x5fc4b0;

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
