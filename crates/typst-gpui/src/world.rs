//! The [`World`] Typst compiles in: project files from disk, the editor's
//! current text layered on top, packages from the usual system locations.

use std::{path::PathBuf, sync::Arc};

use typst::{
    Library, LibraryExt as _, World,
    diag::FileResult,
    foundations::{Bytes, Datetime, Duration, Smart},
    layout::{Abs, Celled, Margin, PageElem, Rel, Sides},
    model::TableElem,
    syntax::{FileId, RootedPath, Source, VirtualPath, VirtualRoot},
    text::{Font, FontBook, TextElem},
    utils::LazyHash,
    visualize::{Color, LineElem, Paint, Stroke},
};
use typst_kit::{
    datetime::Time,
    downloader::SystemDownloader,
    files::{FileLoader, FileStore, FsRoot},
    fonts::{self, FontStore},
    packages::SystemPackages,
};

/// Sent along when downloading packages from Typst Universe.
const USER_AGENT: &str = concat!("typst-gpui/", env!("CARGO_PKG_VERSION"));

/// Typst's bundled fonts plus everything installed on the system.
///
/// Scanning the system takes a while (up to seconds), so do this once, off
/// the UI thread.
pub fn load_fonts() -> FontStore {
    let mut store = FontStore::new();
    store.extend(fonts::embedded());
    store.extend(fonts::system());
    store
}

/// How the live editor compiles a document: one page as wide as the
/// editor's column and as long as the document, without margins, in the
/// editor's text color. The document's own `#set page(...)` and
/// `#set text(...)` win: these are only the defaults.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Inline {
    /// Page width in pt.
    pub width: f64,
    /// Text and line color, `0xRRGGBB`.
    pub foreground: u32,
}

/// The standard library, with the defaults for `inline` if given.
fn library(inline: Option<Inline>) -> Library {
    let mut library = Library::builder().build();
    if let Some(inline) = inline {
        let [_, r, g, b] = inline.foreground.to_be_bytes();
        let foreground = Paint::Solid(Color::from_u8(r, g, b, 255));
        let styles = &mut library.styles;
        styles.set(PageElem::width, Smart::Custom(Abs::pt(inline.width).into()));
        styles.set(PageElem::height, Smart::Auto);
        styles.set(
            PageElem::margin,
            Smart::Custom(Margin::splat(Some(Smart::Custom(Rel::zero())))),
        );
        styles.set(PageElem::fill, Smart::Custom(None));
        styles.set(TextElem::fill, foreground.clone());
        // Lines and table rules are black by default, which the dark
        // editor would swallow.
        let stroke = Stroke {
            paint: Smart::Custom(foreground),
            ..Stroke::default()
        };
        styles.set(LineElem::stroke, stroke.clone());
        styles.set(
            TableElem::stroke,
            Celled::Value(Sides::splat(Some(Some(std::sync::Arc::new(stroke))))),
        );
    }
    library
}

pub struct PreviewWorld {
    library: LazyHash<Library>,
    inline: Option<Inline>,
    fonts: Arc<FontStore>,
    files: FileStore<Files>,
    now: Time,
}

struct Files {
    project: FsRoot,
    packages: SystemPackages,
    main: FileId,
    /// The editor's text for `main`; wins over what's on disk, so unsaved
    /// changes show up immediately.
    overlay: Option<(FileId, Bytes)>,
}

impl FileLoader for Files {
    fn load(&self, id: FileId) -> FileResult<Bytes> {
        if let Some((overlay_id, bytes)) = &self.overlay
            && *overlay_id == id
        {
            return Ok(bytes.clone());
        }
        match id.root() {
            VirtualRoot::Project => self.project.load(id.vpath()),
            VirtualRoot::Package(spec) => self.packages.obtain(spec)?.load(id.vpath()),
        }
    }
}

impl PreviewWorld {
    /// A world rooted at `root`: the main file and everything it imports
    /// must live inside.
    pub fn new(root: PathBuf, fonts: Arc<FontStore>) -> Self {
        let placeholder = RootedPath::new(
            VirtualRoot::Project,
            VirtualPath::new("main.typ").expect("valid path"),
        );
        let files = Files {
            project: FsRoot::new(root),
            packages: SystemPackages::new(SystemDownloader::new(USER_AGENT)),
            main: FileId::unique(placeholder),
            overlay: None,
        };

        Self {
            library: LazyHash::new(library(None)),
            inline: None,
            fonts,
            files: FileStore::new(files),
            now: Time::system(),
        }
    }

    /// Makes `path` (relative to the root, `/`-separated) the main file with
    /// `text` as its content, and marks everything else as possibly stale.
    pub fn set_main(&mut self, path: &str, text: String) -> Result<(), String> {
        let vpath = VirtualPath::new(path).map_err(|e| e.to_string())?;
        let id = RootedPath::new(VirtualRoot::Project, vpath).intern();

        let files = self.files.loader_mut();
        files.main = id;
        files.overlay = Some((id, Bytes::new(text.into_bytes())));

        // Edits sources in place on next access, which keeps compilation
        // incremental.
        self.files.reset();
        self.now.reset();
        Ok(())
    }

    pub fn inline(&self) -> Option<Inline> {
        self.inline
    }

    /// Compiles documents `inline` from now on, or as they are if `None`.
    pub fn set_inline(&mut self, inline: Option<Inline>) {
        if self.inline != inline {
            self.inline = inline;
            // Invalidates every cached result: changes rarely (the column
            // was resized, the view switched).
            self.library = LazyHash::new(library(inline));
        }
    }
}

impl World for PreviewWorld {
    fn library(&self) -> &LazyHash<Library> {
        &self.library
    }

    fn book(&self) -> &LazyHash<FontBook> {
        self.fonts.book()
    }

    fn main(&self) -> FileId {
        self.files.loader().main
    }

    fn source(&self, id: FileId) -> FileResult<Source> {
        self.files.source(id)
    }

    fn file(&self, id: FileId) -> FileResult<Bytes> {
        self.files.file(id)
    }

    fn font(&self, index: usize) -> Option<Font> {
        self.fonts.font(index)
    }

    fn today(&self, offset: Option<Duration>) -> Option<Datetime> {
        self.now.today(offset)
    }
}
