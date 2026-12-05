//! Color palette, as `0xRRGGBB` literals for [`gpui::rgb`].
//!
//! Keeping these in one place means a second (light) palette later is a matter
//! of swapping the struct this module hands out, not touching every view.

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
