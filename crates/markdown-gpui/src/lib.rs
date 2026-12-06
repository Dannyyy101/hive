//! Markdown → GPUI.
//!
//! Parses Markdown on a background thread and shows it in a GPUI view as
//! one scrolling column. The flow:
//!
//! ```text
//! Preview::set_source ──▶ background: pulldown-cmark → Document ──▶ Preview (re-render)
//!                                     links and images resolved
//! ```
//!
//! Supported: CommonMark plus GitHub's tables, task lists and
//! strikethrough, and Obsidian-style wiki links (`[[Note]]`,
//! `[[Note|label]]`, `[[#Heading]]`, `![[image.png]]`). Images and links
//! resolve against the document's folder and never leave the root.
//! Clicking a link to a file asks the app to open it ([`PreviewEvent`]).

mod document;
mod links;
pub mod live;
mod preview;
mod render;

pub use preview::{Colors, Preview, PreviewEvent};
pub use render::MONO;
