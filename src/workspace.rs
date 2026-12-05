//! The folder Hive works in: listing its files, fuzzy matching against them,
//! and turning user-typed relative paths into safe absolute ones.

use std::{
    fs,
    path::{Component, Path, PathBuf},
};

/// Directories never listed: version control, build output, dependencies.
const SKIPPED_DIRS: &[&str] = &["target", "node_modules"];

/// Upper bound on listed files, so opening the finder in a huge tree stays
/// responsive.
const MAX_FILES: usize = 50_000;

/// The workspace root: the first command line argument, otherwise the
/// directory Hive was started from.
pub fn root_from_args() -> PathBuf {
    let root = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    // Not `canonicalize`: on Windows that yields `\\?\C:\...` paths, which
    // look odd when shown to the user.
    std::path::absolute(&root).unwrap_or(root)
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

/// Joins a user-typed relative path onto `root`, refusing anything that
/// would point outside of it (absolute paths, `..`).
pub fn resolve(root: &Path, relative: &str) -> Result<PathBuf, String> {
    let relative = relative.trim();
    let path = Path::new(relative);
    if relative.is_empty() {
        return Err("Kein Pfad angegeben".into());
    }
    let mut resolved = root.to_path_buf();
    for component in path.components() {
        match component {
            Component::Normal(part) => resolved.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("„{relative}“ liegt nicht im Arbeitsordner"));
            }
        }
    }
    if resolved == root {
        return Err("Kein Dateiname angegeben".into());
    }
    Ok(resolved)
}

/// How well `candidate` matches `query`, or `None` if it doesn't.
///
/// The query's characters (whitespace ignored, case-insensitive) must appear
/// in order. Matches at the start of a word or path segment and runs of
/// consecutive characters score higher; a hit in the file name beats one in
/// the directory; shorter candidates win ties.
pub fn fuzzy_score(candidate: &str, query: &str) -> Option<i64> {
    let query: Vec<char> = query
        .chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect();
    if query.is_empty() {
        return Some(0);
    }

    let chars: Vec<char> = candidate.chars().collect();
    let lower: Vec<char> = chars
        .iter()
        .map(|c| c.to_lowercase().next().unwrap_or(*c))
        .collect();
    let name_start = chars.iter().rposition(|&c| c == '/').map_or(0, |i| i + 1);

    let mut score = 0;
    let mut next = 0;
    let mut previous: Option<usize> = None;
    for q in query {
        let found = (next..lower.len()).find(|&i| lower[i] == q)?;
        score += 1;
        if found == 0 || matches!(chars[found - 1], '/' | '\\' | '_' | '-' | '.' | ' ') {
            score += 8;
        }
        if previous.is_some_and(|p| p + 1 == found) {
            score += 5;
        }
        if found >= name_start {
            score += 2;
        }
        previous = Some(found);
        next = found + 1;
    }

    Some(score * 16 - chars.len() as i64)
}

/// `candidates` that match `query`, best first.
pub fn fuzzy_filter<'a>(candidates: &'a [String], query: &str) -> Vec<&'a str> {
    let mut scored: Vec<(i64, &str)> = candidates
        .iter()
        .filter_map(|c| fuzzy_score(c, query).map(|score| (score, c.as_str())))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1)));
    scored.into_iter().map(|(_, c)| c).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_requires_order() {
        assert!(fuzzy_score("src/main.rs", "mrs").is_some());
        assert!(fuzzy_score("src/main.rs", "nim").is_none());
        assert!(fuzzy_score("src/main.rs", "MAIN").is_some());
        assert!(fuzzy_score("src/main.rs", "ma in").is_some());
    }

    #[test]
    fn fuzzy_prefers_file_names_and_word_starts() {
        let files = [
            "docs/editor-notes.md".to_string(),
            "src/editor.rs".to_string(),
            "src/app.rs".to_string(),
        ];
        assert_eq!(fuzzy_filter(&files, "editor")[0], "src/editor.rs");
        assert_eq!(fuzzy_filter(&files, "app"), vec!["src/app.rs"]);
        assert_eq!(fuzzy_filter(&files, "").len(), 3);
    }

    #[test]
    fn resolve_stays_inside_root() {
        let root = Path::new("/work");
        assert_eq!(
            resolve(root, "a/b.typ").unwrap(),
            root.join("a").join("b.typ")
        );
        assert_eq!(resolve(root, "./a.typ").unwrap(), root.join("a.typ"));
        assert!(resolve(root, "../a.typ").is_err());
        assert!(resolve(root, "a/../../b").is_err());
        assert!(resolve(root, "/etc/passwd").is_err());
        assert!(resolve(root, "  ").is_err());
        assert!(resolve(root, ".").is_err());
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
