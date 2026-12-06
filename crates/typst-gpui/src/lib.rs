//! Typst → GPUI.
//!
//! Compiles a Typst document on a background thread and shows the result in
//! a GPUI view. The flow:
//!
//! ```text
//! Preview::set_source ──Update──▶ compile thread ──Event──▶ Preview (re-render)
//!                                 PreviewWorld + typst::compile
//!                                 → Arc<PagedDocument>
//! ```
//!
//! Pages are painted natively: the preview walks Typst's laid-out frames and
//! draws text, shapes and images with GPUI primitives. Items GPUI can't draw
//! (rotated text, curved clips, gradients, SVG images, …) are rasterized
//! with `typst-render` one by one and painted as images. Unsaved text is
//! compiled as-is: the main file's content comes from the caller,
//! everything else (imports, images, packages) from disk.

mod compile;
pub mod live;
mod preview;
mod render;
mod selection;
mod service;
mod slices;
mod world;

pub use compile::{Diagnostic, Severity};
pub use preview::{Colors, Diagnosed, Preview, bind_keys};
pub use slices::BlockMap;
