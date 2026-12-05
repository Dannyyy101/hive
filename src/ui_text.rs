//! Every text the app shows, in one place, so wording stays consistent and
//! a translation later means replacing this module.
//!
//! The Typst preview (`crates/typst-gpui`) has its own few status texts.

use std::{fmt::Display, path::Path, time::Duration};

/// How modifier keys are written in hints.
const PRIMARY: &str = if cfg!(target_os = "macos") {
    "⌘"
} else {
    "Ctrl+"
};
const ALT: &str = if cfg!(target_os = "macos") {
    "⌥"
} else {
    "Alt+"
};

// --- Comb and modules ----------------------------------------------------------

pub const BACK_TO_COMB: &str = "← Comb";
pub const NOTES: &str = "Notes";
pub const CALENDAR: &str = "Calendar";
pub const GITHUB: &str = "GitHub";
pub const SETTINGS: &str = "Settings";
pub const COMING_SOON: &str = "Coming soon";
pub const PLACEHOLDER_HINT: &str = "Coming soon – Esc goes back to the comb.";

/// Live view of the notes: files with unsaved changes.
pub fn unsaved_count(count: usize) -> String {
    format!("{count} unsaved")
}

/// Live view of the notes while no note is open.
pub fn open_note_hint() -> String {
    format!("{PRIMARY}P opens a note")
}

/// When the note in the live view last changed.
pub fn edited_ago(elapsed: Duration) -> String {
    let minutes = elapsed.as_secs() / 60;
    let (hours, days) = (minutes / 60, minutes / (60 * 24));
    if minutes == 0 {
        "edited just now".to_string()
    } else if hours == 0 {
        format!("edited {minutes} min ago")
    } else if days == 0 {
        format!("edited {hours} h ago")
    } else if days == 1 {
        "edited yesterday".to_string()
    } else {
        format!("edited {days} days ago")
    }
}

// --- Editor screen -------------------------------------------------------------

pub const UNTITLED: &str = "Untitled";

pub fn unsaved_elsewhere(count: usize) -> String {
    format!("{count} more unsaved")
}

// --- Palette -------------------------------------------------------------------

pub const CMD_CREATE: &str = "File: Create";
pub const CMD_DELETE: &str = "File: Delete";
pub const CMD_SAVE: &str = "File: Save";

pub const FIND_FILE: &str = "Find a file …";
pub const FIND_COMMAND: &str = "Find a command …";
pub const NEW_FILE_PATH: &str = "Path of the new file, e.g. notes/idea.typ";
pub const SAVE_AS_PATH: &str = "Save as, e.g. notes/idea.typ";
pub const FIND_FILE_TO_DELETE: &str = "Find the file to delete …";
pub const LOADING_FILES: &str = "Reading files …";
pub const NO_MATCHES: &str = "No matches";

pub fn create_hint(root: &Path) -> String {
    format!("Enter creates the file in {}.", root.display())
}

pub fn save_as_hint(root: &Path) -> String {
    format!("Enter saves into {}.", root.display())
}

pub fn confirm_delete(path: &str) -> String {
    format!("Delete “{path}” for good? Enter deletes, Esc cancels.")
}

// --- Find and replace --------------------------------------------------------------

pub const FIND: &str = "Find";
pub const REPLACE_WITH: &str = "Replace with";
pub const REPLACE: &str = "Replace";
pub const REPLACE_ALL: &str = "Replace all";
pub const NO_RESULTS: &str = "No results";
pub const INVALID_REGEX: &str = "Invalid regex";
pub const MATCH_CASE: &str = "Match case";
pub const USE_REGEX: &str =
    "Regular expression – refer to groups as $1, or ${1} when letters follow";
pub const PREVIOUS_MATCH: &str = "Previous match (Shift+Enter)";
pub const NEXT_MATCH: &str = "Next match (Enter)";
pub const CLOSE_FIND: &str = "Close (Esc)";

/// "3 / 12" for the match at index 2 of 12.
pub fn match_position(index: usize, count: usize) -> String {
    format!("{} / {count}", index + 1)
}

pub fn toggle_replace() -> String {
    // Cmd+H hides the app on macOS, so replace has another key there.
    if cfg!(target_os = "macos") {
        format!("Toggle replace ({PRIMARY}{ALT}F)")
    } else {
        format!("Toggle replace ({PRIMARY}H)")
    }
}

pub fn replace_all_hint() -> String {
    format!("Replace all matches ({PRIMARY}{ALT}Enter)")
}

// --- File operations -------------------------------------------------------------

pub const NO_PATH: &str = "No path given";
pub const UNTITLED_BLOCKS_SWITCH: &str = "The untitled text is not saved – save it first (Ctrl+S).";

pub fn outside_root(path: &str) -> String {
    format!("“{path}” is outside the workspace folder")
}

pub fn already_exists(path: impl Display) -> String {
    format!("“{path}” already exists")
}

pub fn exists_opened(path: impl Display) -> String {
    format!("“{path}” already exists – opened it.")
}

pub fn exists_not_overwritten(path: impl Display) -> String {
    format!("“{path}” already exists – not overwritten.")
}

pub fn cannot_open(path: impl Display, error: impl Display) -> String {
    format!("Cannot open “{path}”: {error}")
}

pub fn cannot_create(path: impl Display, error: impl Display) -> String {
    format!("Cannot create “{path}”: {error}")
}

pub fn cannot_save(path: impl Display, error: impl Display) -> String {
    format!("Saving “{path}” failed: {error}")
}

pub fn cannot_delete(path: impl Display, error: impl Display) -> String {
    format!("Cannot delete “{path}”: {error}")
}

pub fn saved(path: impl Display) -> String {
    format!("Saved “{path}”.")
}

pub fn deleted(path: impl Display) -> String {
    format!("Deleted “{path}”.")
}

// --- Quitting ----------------------------------------------------------------------

pub const QUIT_SAVE: &str = "Save and quit";
pub const QUIT_DISCARD: &str = "Don't save";
pub const QUIT_CANCEL: &str = "Cancel";
pub const UNTITLED_BEFORE_QUIT: &str =
    "The untitled text needs a name first – then close Hive again.";

pub fn quit_question(count: usize) -> String {
    if count == 1 {
        "One file has unsaved changes. Save before quitting?".to_string()
    } else {
        format!("{count} files have unsaved changes. Save before quitting?")
    }
}

/// Saving before quitting stopped at a file changed outside of Hive.
pub fn quit_blocked_by_external_change(path: impl Display) -> String {
    format!(
        "“{path}” was changed outside of Hive and not overwritten. Open it and confirm with Ctrl+S – or quit without saving."
    )
}

// --- Changes on disk ---------------------------------------------------------------

pub fn changed_on_disk(path: impl Display) -> String {
    format!("“{path}” was changed outside of Hive. Press Ctrl+S again to overwrite the file.")
}

pub fn reloaded(path: impl Display) -> String {
    format!("“{path}” was changed outside of Hive and reloaded.")
}

pub fn conflict_on_disk(path: impl Display) -> String {
    format!(
        "“{path}” was changed outside of Hive, but there are unsaved changes here. Saving will ask first."
    )
}

pub fn removed_on_disk(path: impl Display) -> String {
    format!("“{path}” was deleted outside of Hive; the text only exists here now.")
}

pub fn watch_failed(error: impl Display) -> String {
    format!("Changes on disk will not be noticed: {error}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edited_ago_rounds_down_to_the_largest_unit() {
        let ago = |secs| edited_ago(Duration::from_secs(secs));
        assert_eq!(ago(30), "edited just now");
        assert_eq!(ago(5 * 60 + 59), "edited 5 min ago");
        assert_eq!(ago(2 * 3600 + 10), "edited 2 h ago");
        assert_eq!(ago(30 * 3600), "edited yesterday");
        assert_eq!(ago(3 * 86400), "edited 3 days ago");
    }
}
