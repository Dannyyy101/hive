//! Files compiled into the binary and served to GPUI (e.g. for `svg()`),
//! so Hive runs without an assets folder next to it.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

const FILES: &[(&str, &[u8])] = &[
    (
        "icons/notes.svg",
        include_bytes!("../assets/icons/notes.svg"),
    ),
    (
        "icons/calendar.svg",
        include_bytes!("../assets/icons/calendar.svg"),
    ),
    (
        "icons/github.svg",
        include_bytes!("../assets/icons/github.svg"),
    ),
    (
        "icons/settings.svg",
        include_bytes!("../assets/icons/settings.svg"),
    ),
];

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(FILES
            .iter()
            .find(|(name, _)| *name == path)
            .map(|(_, bytes)| Cow::Borrowed(*bytes)))
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        Ok(FILES
            .iter()
            .filter(|(name, _)| name.starts_with(path))
            .map(|(name, _)| SharedString::from(*name))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::module::Icon;

    #[test]
    fn every_icon_is_bundled() {
        for icon in [Icon::Notes, Icon::Calendar, Icon::GitHub, Icon::Settings] {
            let bytes = Assets.load(icon.path()).unwrap();
            assert!(bytes.is_some_and(|svg| svg.starts_with(b"<")), "{icon:?}");
        }
    }
}
