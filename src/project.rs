//! The folder Hive works in and the documents opened from it: path
//! validation, file operations with typed errors, the buffers that are
//! open but not on screen, and noticing when files change behind our back.
//!
//! Free of GPUI, so all of it is testable with plain `cargo test`.

use std::{
    collections::HashMap,
    fmt, fs,
    io::{self, Write as _},
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

use thiserror::Error;

use crate::{buffer::Buffer, ui_text, workspace};

/// A path relative to the project root, normalized: `/`-separated, no `.`
/// segments, never empty, never leaving the root. `"./a.typ"` and
/// `"a.typ"` are the same `RelPath`.
///
/// Symlinks inside the root are followed on purpose (as any editor does);
/// only the typed path itself is kept from pointing outside.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RelPath(String);

#[derive(Debug, Error, PartialEq, Eq)]
pub enum PathError {
    #[error("{}", ui_text::NO_PATH)]
    Empty,
    #[error("{}", ui_text::outside_root(.0))]
    OutsideRoot(String),
}

impl RelPath {
    pub fn new(path: &str) -> Result<Self, PathError> {
        let trimmed = path.trim();
        let mut parts = Vec::new();
        for component in Path::new(trimmed).components() {
            match component {
                Component::Normal(part) => parts.push(part.to_string_lossy()),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err(PathError::OutsideRoot(trimmed.to_string()));
                }
            }
        }
        if parts.is_empty() {
            return Err(PathError::Empty);
        }
        Ok(Self(parts.join("/")))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_typst(&self) -> bool {
        self.has_extension(&["typ"])
    }

    pub fn is_markdown(&self) -> bool {
        self.has_extension(&["md", "markdown"])
    }

    fn has_extension(&self, extensions: &[&str]) -> bool {
        self.0.rsplit_once('.').is_some_and(|(_, ext)| {
            extensions
                .iter()
                .any(|wanted| ext.eq_ignore_ascii_case(wanted))
        })
    }
}

impl fmt::Display for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Error)]
pub enum FileError {
    #[error(transparent)]
    Path(#[from] PathError),
    #[error("{}", ui_text::already_exists(.0))]
    AlreadyExists(RelPath),
    /// The file was modified by someone else since we read or wrote it.
    #[error("{}", ui_text::changed_on_disk(.0))]
    ChangedOnDisk(RelPath),
    #[error("{}", ui_text::cannot_open(.path, .source))]
    Read { path: RelPath, source: io::Error },
    #[error("{}", ui_text::cannot_create(.path, .source))]
    Create { path: RelPath, source: io::Error },
    #[error("{}", ui_text::cannot_save(.path, .source))]
    Write { path: RelPath, source: io::Error },
    #[error("{}", ui_text::cannot_delete(.path, .source))]
    Delete { path: RelPath, source: io::Error },
}

/// A buffer and the file it belongs to.
#[derive(Default)]
pub struct Document {
    /// `None` for untitled text.
    pub path: Option<RelPath>,
    pub buffer: Buffer,
    /// Modification time of the file when we last read or wrote it; a
    /// different time on disk means someone else changed it.
    pub disk_version: Option<SystemTime>,
}

/// What [`Project::save`] may do to an existing file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveMode {
    /// The file must not exist yet (save as).
    New,
    /// Only if nobody changed it since the document last read or wrote it.
    Update,
    /// Regardless of what's on disk (the user confirmed).
    Overwrite,
}

/// How the file of an open document relates to it after a change on disk.
pub enum DiskChange {
    /// Same content; only the recorded version needs updating.
    Unchanged(Option<SystemTime>),
    /// Different content, no local changes: this is the fresh document.
    Reload(Document),
    /// Different content, but the buffer has unsaved changes too.
    Conflict,
    /// The file is gone.
    Removed,
}

pub struct Project {
    root: PathBuf,
    /// Open files that are not in the editor right now. Unsaved changes
    /// wait here until the file is opened again; nothing is saved behind
    /// the user's back.
    parked: HashMap<RelPath, Document>,
}

impl Project {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            parked: HashMap::new(),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The project path of an absolute `path` (as file watchers report
    /// them); `None` outside the root or in hidden and skipped folders.
    pub fn relative(&self, path: &Path) -> Option<RelPath> {
        let relative = path.strip_prefix(&self.root).ok()?;
        let parts: Vec<_> = relative
            .components()
            .map(|c| c.as_os_str().to_string_lossy())
            .collect();
        if parts.iter().any(|part| workspace::is_ignored(part)) {
            return None;
        }
        RelPath::new(&parts.join("/")).ok()
    }

    pub fn absolute(&self, path: &RelPath) -> PathBuf {
        let mut full = self.root.clone();
        full.extend(path.0.split('/'));
        full
    }

    /// Keeps a document that leaves the editor. Untitled documents can't
    /// be found again and are dropped; callers must not park unsaved ones.
    pub fn park(&mut self, document: Document) {
        if let Some(path) = document.path.clone() {
            self.parked.insert(path, document);
        }
    }

    /// Parked files with unsaved changes, sorted.
    pub fn unsaved(&self) -> Vec<&RelPath> {
        let mut paths: Vec<_> = self
            .parked
            .iter()
            .filter(|(_, doc)| doc.buffer.is_dirty())
            .map(|(path, _)| path)
            .collect();
        paths.sort();
        paths
    }

    /// Number of [`Project::unsaved`] files, without collecting them.
    pub fn unsaved_count(&self) -> usize {
        self.parked
            .values()
            .filter(|doc| doc.buffer.is_dirty())
            .count()
    }

    /// Forgets the parked buffer of `path` if it has no unsaved changes,
    /// so the next open reads the file again. Dirty buffers stay; saving
    /// them notices the conflict.
    pub fn forget_if_clean(&mut self, path: &RelPath) {
        if self
            .parked
            .get(path)
            .is_some_and(|doc| !doc.buffer.is_dirty())
        {
            self.parked.remove(path);
        }
    }

    /// The document for `path`: its parked buffer if it has one, otherwise
    /// freshly read from disk.
    pub fn open(&mut self, path: &RelPath) -> Result<Document, FileError> {
        if let Some(document) = self.parked.remove(path) {
            return Ok(document);
        }
        self.read(path)
    }

    fn read(&self, path: &RelPath) -> Result<Document, FileError> {
        let full = self.absolute(path);
        let error = |source| FileError::Read {
            path: path.clone(),
            source,
        };
        let disk_version = modified(&full).map_err(error)?;
        let contents = fs::read_to_string(&full).map_err(error)?;
        Ok(Document {
            path: Some(path.clone()),
            buffer: Buffer::from_file(&contents),
            disk_version,
        })
    }

    /// Compares `document` with its file after the file changed on disk.
    pub fn check_disk(&self, document: &Document) -> Result<DiskChange, FileError> {
        let Some(path) = &document.path else {
            return Ok(DiskChange::Unchanged(None));
        };
        let full = self.absolute(path);
        if !full.exists() {
            return Ok(DiskChange::Removed);
        }
        let version = modified(&full).ok().flatten();
        if version.is_some() && version == document.disk_version {
            return Ok(DiskChange::Unchanged(version));
        }
        let fresh = self.read(path)?;
        Ok(if fresh.buffer.text() == document.buffer.text() {
            DiskChange::Unchanged(fresh.disk_version)
        } else if document.buffer.is_dirty() {
            DiskChange::Conflict
        } else {
            DiskChange::Reload(fresh)
        })
    }

    /// Creates `path` as an empty file (and missing folders) and returns
    /// its document.
    pub fn create(&mut self, path: &RelPath) -> Result<Document, FileError> {
        let full = self.absolute(path);
        if full.exists() {
            return Err(FileError::AlreadyExists(path.clone()));
        }
        let error = |source| FileError::Create {
            path: path.clone(),
            source,
        };
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).map_err(error)?;
        }
        fs::File::create_new(&full).map_err(error)?;
        Ok(Document {
            path: Some(path.clone()),
            buffer: Buffer::default(),
            disk_version: modified(&full).map_err(error)?,
        })
    }

    /// Writes `document`'s text to `path` and returns the file's new
    /// version. Atomic: the text goes to a temporary file next to the
    /// target, which then replaces it, so a crash mid-write leaves the old
    /// file intact. `mode` says what to do about an existing file.
    pub fn save(
        &self,
        path: &RelPath,
        document: &Document,
        mode: SaveMode,
    ) -> Result<Option<SystemTime>, FileError> {
        save_to(&self.absolute(path), path, document, mode)
    }

    /// Saves every parked document with unsaved changes (never over
    /// changes made outside of Hive) and returns what failed.
    pub fn save_parked(&mut self) -> Vec<FileError> {
        let mut errors = Vec::new();
        for (path, document) in &mut self.parked {
            if !document.buffer.is_dirty() {
                continue;
            }
            let mut full = self.root.clone();
            full.extend(path.0.split('/'));
            match save_to(&full, path, document, SaveMode::Update) {
                Ok(version) => {
                    document.buffer.mark_saved();
                    document.disk_version = version;
                }
                Err(error) => errors.push(error),
            }
        }
        errors
    }

    /// Deletes `path` from disk and forgets its parked buffer.
    pub fn delete(&mut self, path: &RelPath) -> Result<(), FileError> {
        fs::remove_file(self.absolute(path)).map_err(|source| FileError::Delete {
            path: path.clone(),
            source,
        })?;
        self.parked.remove(path);
        Ok(())
    }
}

/// [`Project::save`] for the file at `full`, which is `path` in the project.
fn save_to(
    full: &Path,
    path: &RelPath,
    document: &Document,
    mode: SaveMode,
) -> Result<Option<SystemTime>, FileError> {
    let error = |source| FileError::Write {
        path: path.clone(),
        source,
    };
    match mode {
        SaveMode::New if full.exists() => {
            return Err(FileError::AlreadyExists(path.clone()));
        }
        SaveMode::Update if full.exists() => {
            let on_disk = modified(full).map_err(error)?;
            if document.disk_version.is_some() && on_disk != document.disk_version {
                return Err(FileError::ChangedOnDisk(path.clone()));
            }
        }
        _ => {}
    }
    write_atomic(full, document.buffer.file_contents().as_bytes()).map_err(error)?;
    modified(full).map_err(error)
}

/// Modification time of `path`; `None` where the platform has none.
fn modified(path: &Path) -> io::Result<Option<SystemTime>> {
    Ok(fs::metadata(path)?.modified().ok())
}

fn write_atomic(target: &Path, contents: &[u8]) -> io::Result<()> {
    let dir = target.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    // Hidden, so the file finder never lists it.
    let temp = dir.join(format!(".{name}.hive-save"));
    let written = (|| {
        let mut file = fs::File::create(&temp)?;
        file.write_all(contents)?;
        file.sync_all()
    })();
    // `rename` replaces the target on all platforms (MoveFileEx with
    // MOVEFILE_REPLACE_EXISTING on Windows).
    let result = written.and_then(|()| fs::rename(&temp, target));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rel_path_kinds() {
        let p = |s| RelPath::new(s).unwrap();
        assert!(p("a/b.typ").is_typst());
        assert!(p("B.MD").is_markdown());
        assert!(p("x.markdown").is_markdown());
        assert!(!p("a.typ").is_markdown());
        assert!(!p("md").is_markdown());
        assert!(!p("notes.txt").is_typst());
    }

    #[test]
    fn rel_path_normalizes_and_stays_inside() {
        let p = |s| RelPath::new(s).map(|p| p.0);
        assert_eq!(p("a/b.typ").unwrap(), "a/b.typ");
        assert_eq!(p("./a.typ").unwrap(), "a.typ");
        assert_eq!(p(" a//./b.typ ").unwrap(), "a/b.typ");
        assert_eq!(RelPath::new("./a.typ"), RelPath::new("a.typ"));
        if cfg!(windows) {
            assert_eq!(p(r"a\b.typ").unwrap(), "a/b.typ");
        }
        assert!(matches!(p("../a.typ"), Err(PathError::OutsideRoot(_))));
        assert!(p("a/../../b").is_err());
        assert!(p("/etc/passwd").is_err());
        assert_eq!(p("  "), Err(PathError::Empty));
        assert_eq!(p("."), Err(PathError::Empty));
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("hive-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn create_save_open_delete() {
        let dir = TempDir::new("project");
        let mut project = Project::new(dir.0.clone());
        let path = RelPath::new("sub/a.typ").unwrap();

        let mut doc = project.create(&path).unwrap();
        assert!(matches!(
            project.create(&path),
            Err(FileError::AlreadyExists(_))
        ));

        doc.buffer.insert("hallo");
        doc.disk_version = project.save(&path, &doc, SaveMode::Update).unwrap();
        assert_eq!(
            fs::read_to_string(project.absolute(&path)).unwrap(),
            "hallo"
        );
        assert!(matches!(
            project.save(&path, &doc, SaveMode::New),
            Err(FileError::AlreadyExists(_))
        ));
        // No temporary file left behind.
        assert_eq!(fs::read_dir(dir.0.join("sub")).unwrap().count(), 1);

        project.delete(&path).unwrap();
        assert!(matches!(project.open(&path), Err(FileError::Read { .. })));
    }

    #[test]
    fn parked_buffers_keep_unsaved_text() {
        let dir = TempDir::new("parked");
        let mut project = Project::new(dir.0.clone());
        let path = RelPath::new("a.typ").unwrap();
        fs::write(project.absolute(&path), "disk").unwrap();

        let mut doc = project.open(&path).unwrap();
        doc.buffer.insert("edited ");
        project.park(doc);
        // Changes on disk don't throw away unsaved text.
        project.forget_if_clean(&path);
        assert_eq!(project.unsaved(), vec![&path]);
        assert_eq!(fs::read_to_string(project.absolute(&path)).unwrap(), "disk");

        let doc = project.open(&RelPath::new("./a.typ").unwrap()).unwrap();
        assert_eq!(doc.buffer.text(), "edited disk");
        assert!(project.unsaved().is_empty());
    }

    #[test]
    fn crlf_files_keep_their_line_endings() {
        let dir = TempDir::new("crlf");
        let mut project = Project::new(dir.0.clone());
        let path = RelPath::new("w.typ").unwrap();
        fs::write(project.absolute(&path), "a\r\nb").unwrap();

        let mut doc = project.open(&path).unwrap();
        assert_eq!(doc.buffer.text(), "a\nb");
        doc.buffer.motion(crate::buffer::Motion::DocumentEnd, false);
        doc.buffer.insert("\nc");
        doc.disk_version = project.save(&path, &doc, SaveMode::Update).unwrap();
        assert_eq!(
            fs::read_to_string(project.absolute(&path)).unwrap(),
            "a\r\nb\r\nc"
        );
    }

    /// Makes the file's modification time differ from any recorded one,
    /// even on file systems with coarse timestamps.
    fn touch_externally(project: &Project, path: &RelPath, contents: &str) {
        let full = project.absolute(path);
        fs::write(&full, contents).unwrap();
        let file = fs::File::options().write(true).open(&full).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000))
            .unwrap();
    }

    #[test]
    fn saving_over_external_changes_needs_confirmation() {
        let dir = TempDir::new("conflict");
        let mut project = Project::new(dir.0.clone());
        let path = RelPath::new("a.typ").unwrap();
        fs::write(project.absolute(&path), "one").unwrap();

        let mut doc = project.open(&path).unwrap();
        doc.buffer.insert("mine ");
        touch_externally(&project, &path, "theirs");

        assert!(matches!(
            project.save(&path, &doc, SaveMode::Update),
            Err(FileError::ChangedOnDisk(_))
        ));
        assert!(matches!(project.check_disk(&doc), Ok(DiskChange::Conflict)));
        project.save(&path, &doc, SaveMode::Overwrite).unwrap();
        assert_eq!(
            fs::read_to_string(project.absolute(&path)).unwrap(),
            "mine one"
        );
    }

    #[test]
    fn clean_documents_reload_after_external_changes() {
        let dir = TempDir::new("reload");
        let mut project = Project::new(dir.0.clone());
        let path = RelPath::new("a.typ").unwrap();
        fs::write(project.absolute(&path), "one").unwrap();
        let doc = project.open(&path).unwrap();

        assert!(matches!(
            project.check_disk(&doc),
            Ok(DiskChange::Unchanged(_))
        ));
        touch_externally(&project, &path, "two");
        match project.check_disk(&doc) {
            Ok(DiskChange::Reload(fresh)) => assert_eq!(fresh.buffer.text(), "two"),
            _ => panic!("expected a reload"),
        }
        fs::remove_file(project.absolute(&path)).unwrap();
        assert!(matches!(project.check_disk(&doc), Ok(DiskChange::Removed)));
    }

    #[test]
    fn save_parked_saves_dirty_buffers_but_not_over_external_changes() {
        let dir = TempDir::new("save-parked");
        let mut project = Project::new(dir.0.clone());
        let (a, b) = (
            RelPath::new("a.typ").unwrap(),
            RelPath::new("b.typ").unwrap(),
        );
        fs::write(project.absolute(&a), "a").unwrap();
        fs::write(project.absolute(&b), "b").unwrap();
        for path in [&a, &b] {
            let mut doc = project.open(path).unwrap();
            doc.buffer.insert("new ");
            project.park(doc);
        }
        touch_externally(&project, &b, "theirs");

        let errors = project.save_parked();
        assert!(matches!(errors[..], [FileError::ChangedOnDisk(ref p)] if *p == b));
        assert_eq!(fs::read_to_string(project.absolute(&a)).unwrap(), "new a");
        assert_eq!(fs::read_to_string(project.absolute(&b)).unwrap(), "theirs");
        assert_eq!(project.unsaved(), vec![&b]);
    }

    #[test]
    fn watcher_paths_map_back_to_project_paths() {
        let project = Project::new(PathBuf::from("/work"));
        let rel = |p: &str| project.relative(&Path::new("/work").join(p));
        assert_eq!(rel("a/b.typ"), RelPath::new("a/b.typ").ok());
        assert_eq!(rel(".git/index"), None);
        assert_eq!(rel("a/.b.typ.hive-save"), None);
        assert_eq!(rel("target/debug/x"), None);
        assert_eq!(project.relative(Path::new("/elsewhere/a.typ")), None);
    }
}
