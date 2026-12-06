//! One compile: Typst source → laid out document. Painting happens on the
//! UI thread (see `render`).

use std::{
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

use typst::{
    World, WorldExt as _,
    diag::{self, SourceDiagnostic, Warned},
};
use typst_layout::PagedDocument;

use crate::{selection::TextIndex, slices::BlockMap, world::PreviewWorld};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

/// A compiler message, already resolved to a human-readable location.
#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub severity: Severity,
    pub message: String,
    /// `path:line:column` (1-based), if the message points into a file.
    pub location: Option<String>,
    /// Where in the main file the message points, if it does.
    pub range: Option<Range<usize>>,
}

/// A laid out document and its text index (or its blocks, compiled
/// inline), built on the compile thread so the UI only has to swap them
/// in.
pub struct Compiled {
    pub document: Arc<PagedDocument>,
    /// Empty when compiled inline: only the preview selects text.
    pub text: TextIndex,
    /// When compiled inline.
    pub blocks: Option<Arc<BlockMap>>,
}

pub struct Outcome {
    /// `None` if compilation failed; the previous document should stay
    /// visible.
    pub compiled: Option<Compiled>,
    pub diagnostics: Vec<Diagnostic>,
    pub duration: Duration,
    /// The main file's text that was compiled, which the diagnostics'
    /// ranges point into.
    pub source: String,
}

pub fn compile(world: &PreviewWorld) -> Outcome {
    let start = Instant::now();
    let Warned { output, warnings } = typst::compile::<PagedDocument>(world);

    let mut diagnostics = Vec::new();
    let compiled = match output {
        Ok(document) => {
            let document = Arc::new(document);
            Some(match world.inline() {
                Some(_) => Compiled {
                    text: TextIndex::default(),
                    blocks: Some(Arc::new(BlockMap::new(world, document.clone()))),
                    document,
                },
                None => Compiled {
                    text: TextIndex::new(&document),
                    blocks: None,
                    document,
                },
            })
        }
        Err(errors) => {
            diagnostics.extend(errors.iter().map(|d| convert(world, d)));
            None
        }
    };
    diagnostics.extend(warnings.iter().map(|d| convert(world, d)));

    let source = world
        .source(world.main())
        .map(|source| source.text().to_string())
        .unwrap_or_default();
    Outcome {
        compiled,
        diagnostics,
        duration: start.elapsed(),
        source,
    }
}

fn convert(world: &PreviewWorld, diagnostic: &SourceDiagnostic) -> Diagnostic {
    let location = diagnostic.span.id().and_then(|id| {
        let source = world.source(id).ok()?;
        let range = world.range(diagnostic.span)?;
        let (line, column) = source.lines().byte_to_line_column(range.start)?;
        let path = id.vpath().get_without_slash();
        Some(format!("{path}:{}:{}", line + 1, column + 1))
    });

    let mut message = diagnostic.message.to_string();
    for hint in &diagnostic.hints {
        message.push_str("\nHinweis: ");
        message.push_str(&hint.v);
    }

    let range = diagnostic
        .span
        .id()
        .filter(|id| *id == world.main())
        .and_then(|_| world.range(diagnostic.span));
    Diagnostic {
        range,
        severity: match diagnostic.severity {
            diag::Severity::Error => Severity::Error,
            diag::Severity::Warning => Severity::Warning,
        },
        message,
        location,
    }
}

#[cfg(test)]
mod tests {
    use std::{path::PathBuf, sync::Arc};

    use typst_kit::fonts::{self, FontStore};

    use super::*;

    /// A world with only the bundled fonts: skips the slow system scan.
    fn world() -> PreviewWorld {
        let mut store = FontStore::new();
        store.extend(fonts::embedded());
        PreviewWorld::new(PathBuf::from("."), Arc::new(store))
    }

    #[test]
    fn compiles_pages() {
        let mut world = world();
        world
            .set_main("main.typ", "= Hallo\nEine Seite.#pagebreak()Zwei.".into())
            .unwrap();
        let outcome = compile(&world);

        assert!(outcome.diagnostics.is_empty(), "{:?}", outcome.diagnostics);
        let document = outcome.compiled.expect("document").document;
        let pages = document.pages();
        assert_eq!(pages.len(), 2);
        // A4 portrait by default.
        let size = pages[0].frame.size();
        assert!((size.x / size.y - 210.0 / 297.0).abs() < 0.01);
    }

    #[test]
    fn reports_errors_with_location() {
        let mut world = world();
        world.set_main("doc.typ", "Text\n#nope(1)".into()).unwrap();
        let outcome = compile(&world);

        assert!(outcome.compiled.is_none());
        let error = &outcome.diagnostics[0];
        assert_eq!(error.severity, Severity::Error);
        assert_eq!(error.location.as_deref(), Some("doc.typ:2:2"));
        assert_eq!(error.range, Some(6..10), "nope in the main file");
    }
}
