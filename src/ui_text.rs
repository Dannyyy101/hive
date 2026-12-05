//! Every text the app shows, in one place, so wording stays consistent and
//! a translation later means replacing this module.
//!
//! The Typst preview (`crates/typst-gpui`) has its own few status texts.

use std::{fmt::Display, path::Path};

// --- Editor screen -------------------------------------------------------------

pub const BACK_TO_COMB: &str = "← Waben";
pub const UNTITLED: &str = "Ohne Titel";

pub fn unsaved_elsewhere(count: usize) -> String {
    format!("{count} weitere ungesichert")
}

// --- Palette -------------------------------------------------------------------

pub const CMD_CREATE: &str = "Datei: Neu anlegen";
pub const CMD_DELETE: &str = "Datei: Löschen";
pub const CMD_SAVE: &str = "Datei: Speichern";

pub const FIND_FILE: &str = "Datei suchen …";
pub const FIND_COMMAND: &str = "Befehl suchen …";
pub const NEW_FILE_PATH: &str = "Pfad der neuen Datei, z. B. notizen/idee.typ";
pub const SAVE_AS_PATH: &str = "Speichern unter, z. B. notizen/idee.typ";
pub const FIND_FILE_TO_DELETE: &str = "Zu löschende Datei suchen …";
pub const LOADING_FILES: &str = "Dateien werden gelesen …";
pub const NO_MATCHES: &str = "Keine Treffer";

pub fn create_hint(root: &Path) -> String {
    format!("Enter legt die Datei in {} an.", root.display())
}

pub fn save_as_hint(root: &Path) -> String {
    format!("Enter speichert in {}.", root.display())
}

pub fn confirm_delete(path: &str) -> String {
    format!("„{path}“ endgültig löschen? Enter löscht, Esc bricht ab.")
}

// --- File operations -------------------------------------------------------------

pub const NO_PATH: &str = "Kein Pfad angegeben";
pub const UNTITLED_BLOCKS_SWITCH: &str =
    "Der unbenannte Text ist nicht gespeichert – erst speichern (Strg+S).";

pub fn outside_root(path: &str) -> String {
    format!("„{path}“ liegt nicht im Arbeitsordner")
}

pub fn already_exists(path: impl Display) -> String {
    format!("„{path}“ gibt es schon")
}

pub fn exists_opened(path: impl Display) -> String {
    format!("„{path}“ gibt es schon – geöffnet.")
}

pub fn exists_not_overwritten(path: impl Display) -> String {
    format!("„{path}“ gibt es schon – nicht überschrieben.")
}

pub fn cannot_open(path: impl Display, error: impl Display) -> String {
    format!("„{path}“ lässt sich nicht öffnen: {error}")
}

pub fn cannot_create(path: impl Display, error: impl Display) -> String {
    format!("„{path}“ lässt sich nicht anlegen: {error}")
}

pub fn cannot_save(path: impl Display, error: impl Display) -> String {
    format!("Speichern von „{path}“ fehlgeschlagen: {error}")
}

pub fn cannot_delete(path: impl Display, error: impl Display) -> String {
    format!("„{path}“ lässt sich nicht löschen: {error}")
}

pub fn saved(path: impl Display) -> String {
    format!("„{path}“ gespeichert.")
}

pub fn deleted(path: impl Display) -> String {
    format!("„{path}“ gelöscht.")
}

// --- Quitting ----------------------------------------------------------------------

pub const QUIT_SAVE: &str = "Speichern und beenden";
pub const QUIT_DISCARD: &str = "Nicht speichern";
pub const QUIT_CANCEL: &str = "Abbrechen";
pub const UNTITLED_BEFORE_QUIT: &str =
    "Der unbenannte Text braucht erst einen Namen – danach Hive erneut schließen.";

pub fn quit_question(count: usize) -> String {
    if count == 1 {
        "Eine Datei hat ungesicherte Änderungen. Vor dem Beenden speichern?".to_string()
    } else {
        format!("{count} Dateien haben ungesicherte Änderungen. Vor dem Beenden speichern?")
    }
}

/// Saving before quitting stopped at a file changed outside of Hive.
pub fn quit_blocked_by_external_change(path: impl Display) -> String {
    format!(
        "„{path}“ wurde außerhalb geändert und nicht überschrieben. Öffnen und mit Strg+S bestätigen – oder ohne Speichern beenden."
    )
}

// --- Changes on disk ---------------------------------------------------------------

pub fn changed_on_disk(path: impl Display) -> String {
    format!(
        "„{path}“ wurde außerhalb von Hive geändert. Strg+S noch einmal überschreibt die Datei."
    )
}

pub fn reloaded(path: impl Display) -> String {
    format!("„{path}“ wurde außerhalb geändert und neu geladen.")
}

pub fn conflict_on_disk(path: impl Display) -> String {
    format!(
        "„{path}“ wurde außerhalb geändert, hier gibt es aber ungesicherte Änderungen. Beim Speichern wird nachgefragt."
    )
}

pub fn removed_on_disk(path: impl Display) -> String {
    format!("„{path}“ wurde außerhalb gelöscht; der Text ist nur noch hier.")
}

pub fn watch_failed(error: impl Display) -> String {
    format!("Änderungen auf der Festplatte werden nicht bemerkt: {error}")
}
