# Changelog

All notable changes to Hive. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.0] - 2026-12-06

The first release, with builds for Windows, macOS (Apple Silicon and Intel)
and Linux.

### Added

- Start screen: a honeycomb of modules. Notes is the first one; GitHub and
  Calendar are coming.
- Notes: an editor for the files in one folder, with undo and redo
  ([#25](https://github.com/Dannyyy101/hive/pull/25)), find and replace with plain text or regular expressions
  ([#26](https://github.com/Dannyyy101/hive/pull/26)), and the usual line and word shortcuts on each platform
  ([#45](https://github.com/Dannyyy101/hive/pull/45)). Changes made to the files by other programs show up in Hive.
- Command palette: find and open files (`Ctrl+P` / `⌘P`), and create,
  delete or save files (`Ctrl+Shift+P` / `⌘⇧P`).
- Typst: a live preview next to the editor, compiled from the unsaved text.
- Markdown: a rendered preview with tables, task lists and Obsidian-style
  wiki links ([#33](https://github.com/Dannyyy101/hive/pull/33)), and live editing that shows the formatting right
  in the editor ([#43](https://github.com/Dannyyy101/hive/pull/43)).
- A welcome screen on the first start that asks for your notes folder and
  remembers it ([#52](https://github.com/Dannyyy101/hive/pull/52)).
- App icon on all platforms ([#29](https://github.com/Dannyyy101/hive/pull/29), [#30](https://github.com/Dannyyy101/hive/pull/30)).
