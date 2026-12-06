//! Where links and images in a document point: web addresses, files in the
//! workspace (relative to the document's folder), headings in the same
//! document, and Obsidian-style `[[wiki links]]` looked up by note name.
//!
//! Paths are relative to the workspace root and `/`-separated, like the
//! paths the app hands in. Nothing here may point outside the root.

use std::collections::HashMap;

/// What a link leads to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A web or mail address, opened by the system.
    Web(String),
    /// A file in the workspace.
    File(String),
    /// A heading in the same document, by [`slug`].
    Heading(String),
    /// A wiki link to a note that doesn't exist yet: following it creates
    /// the note at this path.
    NewNote(String),
    /// Nothing to follow: an unresolved wiki link to a non-note file, an
    /// unsupported scheme, a path leaving the root.
    None,
}

/// Where an image comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImageSource {
    /// A file in the workspace.
    File(String),
    /// A web address.
    Web(String),
    /// Not found; holds what the document asked for, for showing.
    Missing(String),
}

/// Schemes handed to the system. A document shouldn't be able to launch
/// arbitrary URL handlers (`file:`, custom app schemes, …).
const WEB_SCHEMES: &[&str] = &["http", "https", "mailto"];

/// Resolves a Markdown link destination (`[text](url)`) found in the
/// document at `current`.
pub fn resolve_url(url: &str, current: &str) -> Target {
    let url = url.trim();
    if url.is_empty() {
        return Target::None;
    }
    if let Some(fragment) = url.strip_prefix('#') {
        return Target::Heading(slug(&percent_decode(fragment)));
    }
    if let Some(scheme) = scheme(url) {
        return if WEB_SCHEMES.contains(&scheme.to_ascii_lowercase().as_str()) {
            Target::Web(url.to_string())
        } else {
            Target::None
        };
    }
    local_path(url, current).map_or(Target::None, Target::File)
}

/// Resolves the source of a Markdown image (`![alt](src)`).
pub fn resolve_image(src: &str, current: &str) -> ImageSource {
    let src = src.trim();
    match scheme(src) {
        Some(scheme) if matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") => {
            ImageSource::Web(src.to_string())
        }
        Some(_) => ImageSource::Missing(src.to_string()),
        None => local_path(src, current)
            .map_or_else(|| ImageSource::Missing(src.to_string()), ImageSource::File),
    }
}

/// The scheme of an absolute URL (`https` in `https://…`). Single letters
/// are Windows drive letters, not schemes.
fn scheme(url: &str) -> Option<&str> {
    let (scheme, _) = url.split_once(':')?;
    let mut chars = scheme.chars();
    let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    (valid && scheme.len() > 1).then_some(scheme)
}

/// A relative URL as a root-relative path: query and fragment dropped,
/// `%20` and friends decoded, relative to `current`'s folder (or the root,
/// with a leading `/`).
fn local_path(url: &str, current: &str) -> Option<String> {
    let end = url.find(['?', '#']).unwrap_or(url.len());
    let path = percent_decode(&url[..end]);
    if path.is_empty() {
        return None;
    }
    match path.strip_prefix('/') {
        Some(from_root) => normalize("", from_root),
        None => normalize(folder(current), &path),
    }
}

/// The folder of a root-relative path; `""` for the root itself.
fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(folder, _)| folder)
}

/// `path` joined onto `base`, with `.` and `..` resolved. `None` if it
/// climbs out of the root, names nothing, or holds a `:`: on Windows,
/// `C:/…` and `C:x` name another drive, and joining them onto the root
/// would replace it.
fn normalize(base: &str, path: &str) -> Option<String> {
    let mut parts: Vec<&str> = base.split('/').filter(|part| !part.is_empty()).collect();
    for part in path.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part if part.contains(':') => return None,
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Decodes `%XX` escapes; text that doesn't decode to UTF-8 stays as it
/// was.
fn percent_decode(text: &str) -> String {
    if !text.contains('%') {
        return text.to_string();
    }
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| (b as char).to_digit(16);
        if bytes[i] == b'%'
            && let (Some(high), Some(low)) = (
                bytes.get(i + 1).and_then(|&b| hex(b)),
                bytes.get(i + 2).and_then(|&b| hex(b)),
            )
        {
            decoded.push((high * 16 + low) as u8);
            i += 3;
        } else {
            decoded.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(decoded).unwrap_or_else(|_| text.to_string())
}

/// A heading's anchor, the way GitHub makes them: lowercase, spaces become
/// `-`, punctuation is dropped. `#My Heading` and `#my-heading` both match
/// the heading "My Heading".
pub fn slug(text: &str) -> String {
    text.trim()
        .chars()
        .filter_map(|c| match c {
            ' ' | '-' => Some('-'),
            '_' => Some('_'),
            c if c.is_alphanumeric() => Some(c),
            _ => None,
        })
        .flat_map(char::to_lowercase)
        .collect()
}

// --- Wiki links ----------------------------------------------------------------

/// The workspace's files, for looking up wiki links by name.
///
/// Like Obsidian, lookups ignore case, and `[[Note]]` finds `Note.md` in
/// any folder.
#[derive(Debug, Default)]
pub struct WikiIndex {
    /// Lowercased path → path.
    by_path: HashMap<String, String>,
    /// Lowercased file name → paths with that name.
    by_name: HashMap<String, Vec<String>>,
}

impl WikiIndex {
    /// Indexes root-relative, `/`-separated paths.
    pub fn new(files: impl IntoIterator<Item = String>) -> Self {
        let mut index = Self::default();
        for path in files {
            let lower = path.to_lowercase();
            let name = lower.rsplit('/').next().unwrap_or(&lower).to_string();
            index.by_name.entry(name).or_default().push(path.clone());
            index.by_path.insert(lower, path);
        }
        index
    }

    /// The file `name` (a file name or a path, with extension) refers to
    /// from the document at `current`: a path from the root or from the
    /// document's folder, otherwise a file of that name anywhere – the one
    /// in the document's folder, else the one closest to the root.
    fn find(&self, name: &str, current: &str) -> Option<&String> {
        let lower = name.to_lowercase();
        let exact = |base: &str| {
            normalize(base, &lower).and_then(|path| self.by_path.get(&path.to_lowercase()))
        };
        if lower.contains('/')
            && let Some(path) = exact("").or_else(|| exact(&folder(current).to_lowercase()))
        {
            return Some(path);
        }

        let file_name = lower.rsplit('/').next().unwrap_or(&lower);
        let suffix = format!("/{lower}");
        let here = folder(current).to_lowercase();
        self.by_name
            .get(file_name)?
            .iter()
            .filter(|path| {
                let path = path.to_lowercase();
                path == lower || path.ends_with(&suffix)
            })
            .min_by_key(|path| {
                let elsewhere = folder(&path.to_lowercase()) != here;
                (elsewhere, path.matches('/').count(), path.as_str())
            })
    }
}

/// Splits the inside of `[[…]]` into note and heading.
fn split_heading(target: &str) -> (&str, Option<&str>) {
    match target.split_once('#') {
        Some((note, heading)) => (note.trim(), Some(heading.trim())),
        None => (target.trim(), None),
    }
}

/// Extensions of pictures an embed (`![[…]]`) shows.
const IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "tif", "tiff",
];

/// Extensions of files that aren't notes, besides pictures. A wiki link
/// to a missing file with one of these can't be created as a note.
const OTHER_FILE_EXTENSIONS: &[&str] = &[
    "pdf", "typ", "txt", "csv", "json", "html", "canvas", "mp3", "mp4", "mov", "wav", "webm",
    "ogg", "zip",
];

fn has_extension(name: &str, extensions: &[&str]) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        extensions
            .iter()
            .any(|wanted| extension.eq_ignore_ascii_case(wanted))
    })
}

fn is_note(name: &str) -> bool {
    has_extension(name, &["md", "markdown"])
}

/// Resolves the target of a wiki link (`[[Note]]`, `[[folder/Note#Heading]]`,
/// `[[#Heading]]`, `[[diagram.png]]`) found in the document at `current`.
pub fn resolve_wiki(target: &str, current: &str, index: &WikiIndex) -> Target {
    let (note, heading) = split_heading(target);
    let note = note.trim_start_matches('/');
    if note.is_empty() {
        return heading.map_or(Target::None, |heading| Target::Heading(slug(heading)));
    }
    // Names may contain dots (`John.Doe`, `v1.2`), so the note comes
    // first and the name as written (`diagram.png`) second.
    let note_name = if is_note(note) {
        note.to_string()
    } else {
        format!("{note}.md")
    };
    if let Some(path) = [note_name.as_str(), note]
        .into_iter()
        .find_map(|name| index.find(name, current))
    {
        // Headings in other notes aren't followed yet; the note opens at
        // its top.
        return Target::File(path.clone());
    }
    // A missing picture or PDF can't be created as a note.
    if has_extension(note, IMAGE_EXTENSIONS) || has_extension(note, OTHER_FILE_EXTENSIONS) {
        return Target::None;
    }
    normalize(folder(current), &note_name).map_or(Target::None, Target::NewNote)
}

/// Resolves an embed (`![[diagram.png]]`) found in the document at
/// `current`.
pub fn resolve_wiki_image(target: &str, current: &str, index: &WikiIndex) -> ImageSource {
    let (name, _) = split_heading(target);
    let name = name.trim_start_matches('/');
    index.find(name, current).map_or_else(
        || ImageSource::Missing(name.to_string()),
        |path| ImageSource::File(path.clone()),
    )
}

/// Whether an embed shows a picture (as opposed to embedding a note, which
/// is shown as a link instead).
pub fn is_image_name(name: &str) -> bool {
    let (name, _) = split_heading(name);
    has_extension(name, IMAGE_EXTENSIONS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let web = |url: &str| Target::Web(url.to_string());
        let file = |path: &str| Target::File(path.to_string());
        assert_eq!(
            resolve_url("https://a.org/x", "n/a.md"),
            web("https://a.org/x")
        );
        assert_eq!(resolve_url("MAILTO:a@b.c", "a.md"), web("MAILTO:a@b.c"));
        assert_eq!(resolve_url("file:///etc/passwd", "a.md"), Target::None);
        assert_eq!(resolve_url("vscode://x", "a.md"), Target::None);
        assert_eq!(resolve_url("b.md", "notes/a.md"), file("notes/b.md"));
        assert_eq!(
            resolve_url("./img/b.md#x", "notes/a.md"),
            file("notes/img/b.md")
        );
        assert_eq!(resolve_url("../b.md", "notes/a.md"), file("b.md"));
        assert_eq!(resolve_url("/b.md", "notes/a.md"), file("b.md"));
        assert_eq!(resolve_url("My%20Note.md", "a.md"), file("My Note.md"));
        assert_eq!(resolve_url("../../b.md", "notes/a.md"), Target::None);
        // Another drive on Windows; a `:` never names a file in the root.
        assert_eq!(resolve_url("C:/x.md", "a.md"), Target::None);
        assert_eq!(resolve_url("C:x.md", "a.md"), Target::None);
        assert_eq!(
            resolve_url("#Some Heading", "a.md"),
            Target::Heading("some-heading".into())
        );
        assert_eq!(resolve_url("", "a.md"), Target::None);
    }

    #[test]
    fn images() {
        assert_eq!(
            resolve_image("img/a.png", "notes/n.md"),
            ImageSource::File("notes/img/a.png".into())
        );
        assert_eq!(
            resolve_image("https://a.org/a.png", "n.md"),
            ImageSource::Web("https://a.org/a.png".into())
        );
        assert_eq!(
            resolve_image("../../a.png", "notes/n.md"),
            ImageSource::Missing("../../a.png".into())
        );
        assert_eq!(
            resolve_image("C:/Users/x/secret.png", "n.md"),
            ImageSource::Missing("C:/Users/x/secret.png".into())
        );
        assert_eq!(
            resolve_image("C:secret.png", "n.md"),
            ImageSource::Missing("C:secret.png".into())
        );
        assert_eq!(
            resolve_image("data:image/png;base64,xx", "n.md"),
            ImageSource::Missing("data:image/png;base64,xx".into())
        );
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Hello, World!"), "hello-world");
        assert_eq!(slug("  snake_case and-dash "), "snake_case-and-dash");
        assert_eq!(slug("Größe"), "größe");
    }

    fn index() -> WikiIndex {
        WikiIndex::new(
            [
                "Inbox.md",
                "projects/Hive.md",
                "archive/old/Hive.md",
                "notes/Ideas.md",
                "notes/Inbox.md",
                "notes/v1.2.md",
                "notes/John.Doe.md",
                "Meeting 12.Jan.md",
                "assets/diagram.png",
            ]
            .map(String::from),
        )
    }

    #[test]
    fn wiki_links_by_name() {
        let index = index();
        let file = |path: &str| Target::File(path.to_string());
        // Anywhere in the workspace, the shallowest match winning.
        assert_eq!(
            resolve_wiki("hive", "a.md", &index),
            file("projects/Hive.md")
        );
        // The document's own folder first.
        assert_eq!(
            resolve_wiki("Inbox", "notes/x.md", &index),
            file("notes/Inbox.md")
        );
        assert_eq!(
            resolve_wiki("Inbox", "other/x.md", &index),
            file("Inbox.md")
        );
        // Paths, from the root or the document's folder.
        assert_eq!(
            resolve_wiki("old/Hive", "a.md", &index),
            file("archive/old/Hive.md")
        );
        assert_eq!(
            resolve_wiki("Ideas.md", "x.md", &index),
            file("notes/Ideas.md")
        );
        assert_eq!(resolve_wiki("v1.2", "x.md", &index), file("notes/v1.2.md"));
        // Dots in a name don't make it a file of another kind.
        assert_eq!(
            resolve_wiki("John.Doe", "x.md", &index),
            file("notes/John.Doe.md")
        );
        assert_eq!(
            resolve_wiki("meeting 12.jan", "x.md", &index),
            file("Meeting 12.Jan.md")
        );
        assert_eq!(
            resolve_wiki("diagram.png", "x.md", &index),
            file("assets/diagram.png")
        );
        // Headings: the note opens; alone, they point into this document.
        assert_eq!(
            resolve_wiki("Ideas#Next steps", "x.md", &index),
            file("notes/Ideas.md")
        );
        assert_eq!(
            resolve_wiki("#Next steps", "x.md", &index),
            Target::Heading("next-steps".into())
        );
    }

    #[test]
    fn unresolved_wiki_links() {
        let index = index();
        // A missing note is created next to the document.
        assert_eq!(
            resolve_wiki("New idea", "notes/x.md", &index),
            Target::NewNote("notes/New idea.md".into())
        );
        assert_eq!(
            resolve_wiki("New.md", "x.md", &index),
            Target::NewNote("New.md".into())
        );
        assert_eq!(
            resolve_wiki("Jane.Doe", "x.md", &index),
            Target::NewNote("Jane.Doe.md".into())
        );
        // Missing files that aren't notes can't be created.
        assert_eq!(resolve_wiki("missing.pdf", "x.md", &index), Target::None);
        assert_eq!(resolve_wiki("missing.PNG", "x.md", &index), Target::None);
        assert_eq!(resolve_wiki("C:/Note", "x.md", &index), Target::None);
        assert_eq!(resolve_wiki("../../up", "x.md", &index), Target::None);
    }

    #[test]
    fn wiki_images() {
        let index = index();
        assert_eq!(
            resolve_wiki_image("diagram.png", "notes/x.md", &index),
            ImageSource::File("assets/diagram.png".into())
        );
        assert_eq!(
            resolve_wiki_image("none.png", "x.md", &index),
            ImageSource::Missing("none.png".into())
        );
        assert!(is_image_name("A.PNG"));
        assert!(!is_image_name("Note"));
    }
}
