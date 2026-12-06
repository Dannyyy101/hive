# Changelog

All notable changes to Hive. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.2.0] - 2026-12-06

Live editing for Typst: `.typ` files now open with the document rendered
right in the editor.

### Added

- Typst live editing: every paragraph, heading, list item, equation and
  figure is shown as its part of the compiled document, with numbering,
  references and show rules intact. The block under the cursor shows its
  source, and clicking a word in a rendered block puts the cursor there
  ([#56](https://github.com/Dannyyy101/hive/pull/56)). `#set`, `#let` and
  comments stay visible as dimmed source.
- Typst syntax highlighting in the editor
  ([#55](https://github.com/Dannyyy101/hive/pull/55)).
- Compile errors and warnings are underlined with a wavy line where they
  are in the source, and a rendered block with an error is tinted red
  ([#57](https://github.com/Dannyyy101/hive/pull/57)).
- Markdown live editing draws tables, code blocks and images like the
  preview; task checkboxes tick with a click, and `Ctrl+Click` (`⌘+Click`)
  follows a link ([#54](https://github.com/Dannyyy101/hive/pull/54)).
- View commands in the palette switch between *Live*, *Source* and
  *Split* (source beside the preview), for Markdown and Typst separately;
  the view shown is marked *current*
  ([#54](https://github.com/Dannyyy101/hive/pull/54),
  [#57](https://github.com/Dannyyy101/hive/pull/57)).
- Find also finds text inside rendered blocks: they are tinted, and going
  to the match opens the block
  ([#57](https://github.com/Dannyyy101/hive/pull/57)).

### Changed

- `.typ` files open in the *Live* view instead of beside a preview; the
  palette's *View: Split* brings the preview back
  ([#57](https://github.com/Dannyyy101/hive/pull/57)).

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
