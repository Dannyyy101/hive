//! The folder Hive works in: finding it, listing its files and fuzzy
//! matching against them.

use std::{
    ffi::OsString,
    fs,
    io::IsTerminal,
    path::{Path, PathBuf},
};

/// Directories never listed: version control, build output, dependencies.
const SKIPPED_DIRS: &[&str] = &["target", "node_modules"];

/// Upper bound on listed files, so opening the finder in a huge tree stays
/// responsive.
const MAX_FILES: usize = 50_000;

/// Whether a file or folder called `name` is left out of change
/// notifications: hidden entries and [`SKIPPED_DIRS`].
pub fn is_ignored(name: &str) -> bool {
    name.starts_with('.') || SKIPPED_DIRS.contains(&name)
}

/// The workspace root from the command line: the first argument, otherwise
/// the directory Hive was started from, but only in a terminal.
///
/// `None` when Hive was opened from Finder, the Dock, Explorer or a desktop
/// launcher without a folder. Their working directory (`/`, the folder of
/// `hive.exe`, `$HOME`) says nothing about where the user's notes are, and
/// listing and watching it can mean the whole disk; Hive asks instead.
pub fn root_from_args() -> Option<PathBuf> {
    root_from(
        std::env::args_os().nth(1),
        std::io::stdin().is_terminal(),
        || std::env::current_dir().ok(),
    )
}

fn root_from(
    arg: Option<OsString>,
    in_terminal: bool,
    current_dir: impl FnOnce() -> Option<PathBuf>,
) -> Option<PathBuf> {
    let root = match arg {
        Some(arg) => PathBuf::from(arg),
        None if in_terminal => current_dir()?,
        None => return None,
    };
    // Not `canonicalize`: on Windows that yields `\\?\C:\...` paths, which
    // look odd when shown to the user.
    Some(std::path::absolute(&root).unwrap_or(root))
}

/// The folder last chosen on the welcome screen (see [`remember_root`]), if
/// it still exists.
pub fn remembered_root() -> Option<PathBuf> {
    read_remembered(&remembered_root_file()?)
}

/// Remembers the folder chosen on the welcome screen for the next start
/// without a folder. Folders passed as an argument aren't remembered, so a
/// one-off `hive ~/elsewhere` doesn't change what the Dock opens. Failing to
/// store it only means asking again next time, so errors are ignored.
pub fn remember_root(root: &Path) {
    if let Some(file) = remembered_root_file() {
        let _ = write_remembered(&file, root);
    }
}

/// `last-workspace` in the per-user app state folder: `~/.local/state/hive`
/// on Linux, `~/Library/Application Support/hive` on macOS,
/// `%LOCALAPPDATA%\hive` on Windows.
fn remembered_root_file() -> Option<PathBuf> {
    let base = dirs::state_dir().or_else(dirs::data_local_dir)?;
    Some(base.join("hive").join("last-workspace"))
}

fn read_remembered(file: &Path) -> Option<PathBuf> {
    let root = PathBuf::from(fs::read_to_string(file).ok()?.trim_end_matches('\n'));
    (root.is_absolute() && root.is_dir()).then_some(root)
}

/// Paths that aren't valid UTF-8 aren't remembered.
fn write_remembered(file: &Path, root: &Path) -> std::io::Result<()> {
    let Some(text) = root.to_str() else {
        return Ok(());
    };
    if let Some(dir) = file.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(file, format!("{text}\n"))
}

/// All files under `root` as `/`-separated relative paths, sorted.
/// Hidden entries (starting with `.`) and [`SKIPPED_DIRS`] are left out.
pub fn list_files(root: &Path) -> Vec<String> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];

    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') {
                continue;
            }
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if file_type.is_dir() {
                if !SKIPPED_DIRS.contains(&name.as_ref()) {
                    pending.push(path);
                }
            } else if file_type.is_file()
                && let Ok(relative) = path.strip_prefix(root)
            {
                files.push(to_slash_path(relative));
                if files.len() >= MAX_FILES {
                    files.sort();
                    return files;
                }
            }
        }
    }

    files.sort();
    files
}

fn to_slash_path(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// A search query prepared once for scoring many candidates.
///
/// The query's characters (whitespace ignored, case-insensitive) must appear
/// in the candidate in order. Matches at the start of a word or path segment
/// and runs of consecutive characters score higher; a hit in the file name
/// beats one in the directory; shorter candidates win ties.
pub struct FuzzyQuery {
    chars: Vec<char>,
}

impl FuzzyQuery {
    pub fn new(query: &str) -> Self {
        Self {
            chars: query
                .chars()
                .filter(|c| !c.is_whitespace())
                .flat_map(char::to_lowercase)
                .collect(),
        }
    }

    /// How well `candidate` matches, or `None` if it doesn't. One pass,
    /// no allocation.
    pub fn score(&self, candidate: &str) -> Option<i64> {
        if self.chars.is_empty() {
            return Some(0);
        }
        let name_start = candidate.rfind('/').map_or(0, |i| i + 1);

        let mut score = 0;
        let mut matched = 0;
        let mut previous_char = None;
        let mut previous_match = None;
        let mut length = 0;
        for (index, (byte, c)) in candidate.char_indices().enumerate() {
            length = index + 1;
            if let Some(&wanted) = self.chars.get(matched)
                && c.to_lowercase().next() == Some(wanted)
            {
                score += 1;
                if previous_char.is_none_or(|p| matches!(p, '/' | '\\' | '_' | '-' | '.' | ' ')) {
                    score += 8;
                }
                if previous_match.is_some_and(|p| p + 1 == index) {
                    score += 5;
                }
                if byte >= name_start {
                    score += 2;
                }
                previous_match = Some(index);
                matched += 1;
            }
            previous_char = Some(c);
        }

        (matched == self.chars.len()).then(|| score * 16 - length as i64)
    }
}

/// Indices of the `candidates` that match `query`, best first.
pub fn fuzzy_filter(candidates: &[String], query: &str) -> Vec<usize> {
    let query = FuzzyQuery::new(query);
    let mut scored: Vec<(i64, usize)> = candidates
        .iter()
        .enumerate()
        .filter_map(|(i, c)| query.score(c).map(|score| (score, i)))
        .collect();
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| candidates[a.1].cmp(&candidates[b.1]))
    });
    scored.into_iter().map(|(_, i)| i).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argument_is_the_root_wherever_hive_starts() {
        let dir = std::env::temp_dir();
        for in_terminal in [true, false] {
            let root = root_from(Some(dir.clone().into()), in_terminal, || {
                panic!("the working directory isn't needed")
            });
            assert_eq!(root, Some(dir.clone()));
        }
    }

    #[test]
    fn working_directory_only_from_a_terminal() {
        let cwd = std::env::temp_dir();
        assert_eq!(root_from(None, true, || Some(cwd.clone())), Some(cwd));
        // Finder starts apps in `/`: that must not become the workspace.
        assert_eq!(root_from(None, false, || Some(PathBuf::from("/"))), None);
    }

    #[test]
    fn remembered_root_round_trips() {
        let state = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        // The state folder doesn't exist yet on a first start.
        let file = state.path().join("hive").join("last-workspace");

        assert_eq!(read_remembered(&file), None);
        write_remembered(&file, workspace.path()).unwrap();
        assert_eq!(read_remembered(&file), Some(workspace.path().to_path_buf()));
    }

    #[test]
    fn remembered_root_that_is_gone_is_forgotten() {
        let state = tempfile::tempdir().unwrap();
        let file = state.path().join("last-workspace");
        let workspace = tempfile::tempdir().unwrap();
        let gone = workspace.path().to_path_buf();
        write_remembered(&file, &gone).unwrap();
        drop(workspace);

        assert_eq!(read_remembered(&file), None);
    }

    #[test]
    fn relative_argument_becomes_absolute() {
        let root = root_from(Some("notes".into()), false, || None).unwrap();
        assert!(root.is_absolute());
        assert!(root.ends_with("notes"));
    }

    #[test]
    fn fuzzy_requires_order() {
        let score = |candidate, query| FuzzyQuery::new(query).score(candidate);
        assert!(score("src/main.rs", "mrs").is_some());
        assert!(score("src/main.rs", "nim").is_none());
        assert!(score("src/main.rs", "MAIN").is_some());
        assert!(score("src/main.rs", "ma in").is_some());
    }

    #[test]
    fn fuzzy_scores_word_starts_runs_and_file_names() {
        let score = |candidate, query| FuzzyQuery::new(query).score(candidate).unwrap();
        // m: 1 + 8 (start) + 2 (name), a/i/n: 1 + 5 (run) + 2 each; 11 chars.
        assert_eq!(score("src/main.rs", "main"), (11 + 3 * 8) * 16 - 11);
        assert!(score("a/main", "main") > score("main/a", "main"));
        assert!(score("main.rs", "main") > score("domain.rs", "main"));
    }

    #[test]
    fn fuzzy_prefers_file_names_and_word_starts() {
        let files = [
            "docs/editor-notes.md".to_string(),
            "src/editor.rs".to_string(),
            "src/app.rs".to_string(),
        ];
        assert_eq!(files[fuzzy_filter(&files, "editor")[0]], "src/editor.rs");
        assert_eq!(fuzzy_filter(&files, "app"), vec![2]);
        assert_eq!(fuzzy_filter(&files, "").len(), 3);
    }

    #[test]
    fn list_files_skips_hidden_and_build_dirs() {
        let root = std::env::temp_dir().join(format!("hive-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for path in [
            "a.typ",
            "sub/b.typ",
            ".git/config",
            "target/out",
            "sub/.hidden",
        ] {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "").unwrap();
        }

        let files = list_files(&root);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(files, vec!["a.typ", "sub/b.typ"]);
    }
}
