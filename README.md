<img src="assets/logo/hive.svg" alt="" width="96" align="right">

# Hive

Desktop app in Rust, built on [GPUI](https://www.gpui.rs/) — the UI framework
Zed is written in.

## Download

Builds for Windows, macOS (Apple Silicon and Intel) and Linux are attached
to each [release](https://github.com/Dannyyy101/hive/releases). They aren't
signed yet, so the system warns the first time you open them:

- **macOS:** open `Hive.app`, confirm the warning, then go to *System
  Settings → Privacy & Security* and click *Open Anyway*. Alternatively,
  run `xattr -dr com.apple.quarantine Hive.app` once.
- **Windows:** in the SmartScreen dialog, click *More info → Run anyway*.
- **Linux:** needs the runtime libraries listed under Requirements (Wayland
  or X11, xkbcommon, fontconfig, a Vulkan driver).

On the first start Hive asks for the folder with your notes and opens it
again from then on.

How releases are made: [docs/releasing.md](docs/releasing.md).

## Requirements

- Latest stable Rust (GPUI is pre-1.0 and tracks stable; `rust-toolchain.toml`
  pins the `stable` channel). Built against 1.100.1.
- Windows: no extra system dependencies. Windowing goes through Win32, text
  through DirectWrite.
- macOS: Xcode (not only the command line tools): GPUI compiles its Metal
  shaders with `xcrun metal` during the build.
- Linux: Wayland/X11, xkbcommon and fontconfig development packages, and a
  Vulkan driver at runtime. On Debian/Ubuntu:

  ```sh
  sudo apt-get install libwayland-dev libx11-xcb-dev libxkbcommon-dev \
    libxkbcommon-x11-dev libfontconfig-dev libfreetype-dev libvulkan1
  ```

CI builds and tests on all three (`.github/workflows/ci.yml`).

## Run

```sh
cargo run
```

Hive works on a folder: the first argument (`cargo run -- path/to/folder`),
otherwise, in a terminal, the directory it was started from. Opened from
Finder, the Dock or Explorer without one, it reopens the folder last chosen
on its welcome screen, or shows that screen.

| Shortcut           | Action                                              |
| ------------------ | --------------------------------------------------- |
| `Ctrl+P`           | Find and open a file                                |
| `Ctrl+Shift+P`     | Commands: create, delete, save file                 |
| `Ctrl+S`           | Save (asks for a path if the text is untitled)      |
| `Ctrl+F`           | Find in the open file (Enter / Shift+Enter: next / previous) |
| `Ctrl+H`           | Find and replace (Enter in the replace field: replace, `Ctrl+Alt+Enter`: replace all; Tab switches fields) |
| `Esc`              | Close the palette or find bar / leave the editor    |
| `Ctrl+Backspace` / `Ctrl+Delete` | Delete the word before / after the cursor |

On macOS it's `Cmd` instead of `Ctrl`, except find and replace: `Cmd+Alt+F`
(`Cmd+H` hides the app there), and word-wise moving and deleting, which
use `Option`. macOS also has `Cmd+←/→` for the start / end of the visible
row (in a wrapped paragraph: the wrap), `Cmd+↑/↓` for the start / end of
the document (with `Shift` to select) and `Cmd+Backspace` / `Cmd+Delete`
to delete to the row's start / end.

Opening a `.typ` file shows a live preview to the right of the editor; it
compiles the unsaved text, so changes appear while typing. The source in
the editor is syntax-highlighted, and what the compiler complains about is
underlined with a wavy line (red for errors, amber for warnings); a
rendered block with an error in it is tinted red.

`.md` files can get a rendered Markdown preview the same way: CommonMark with
GitHub's tables, task lists and strikethrough, plus Obsidian-style wiki
links (`[[Note]]`, `[[Note|label]]`, `[[#Heading]]`, `![[image.png]]`).
Images and links resolve against the file's folder. Clicking a link to a
file opens it in Hive; clicking a wiki link to a note that doesn't exist
yet creates it. Images from the web aren't loaded, so opening a note
never contacts other hosts; clicking their placeholder opens them in the
browser.

By default, though, `.md` files are edited live in the editor itself:
headings, emphasis, inline code, links and list bullets are shown rendered,
and tables, code blocks and images are drawn like in the preview. Only the
element under the cursor shows its Markdown syntax; clicking a table or
code block, or moving into it with the arrow keys, opens it. Task
checkboxes tick and untick with a click. `Ctrl+Click` (`Cmd+Click` on
macOS) on a link follows it like a click in the preview.

`.typ` files can be edited live too: the document is compiled to the
width of the editor, and every block (a paragraph, a heading, a list
item, an equation, a figure) is shown as its slice of the real document,
with numbering, references and show rules intact. The block under the
cursor shows its source, and clicking a word of a rendered block puts the
cursor at that word in the source; rules and bindings without output of their own
(`#set`, `#let`, comments) stay as dimmed source. Where blocks aren't laid
out in the order of the source (columns, floats), they are shown as one.

The palette's *View* commands switch the open file's language between
*Live*, *Source* (plain text) and *Split* (plain text beside the preview).
Markdown starts in *Live*, Typst in *Split* until its live view has proven
itself.

First build pulls in the whole GPUI tree and takes a while; later builds are
incremental.

## Layout

| Path            | Contents                                           |
| --------------- | -------------------------------------------------- |
| `src/main.rs`   | `Application` setup, opens the window              |
| `src/app.rs`    | `Hive` root view: the comb, the module on screen, palette and quitting |
| `src/comb.rs`   | Honeycomb screen: tiles with module summaries, fading grid, hover, clicks |
| `src/module.rs` | `Module` trait: name, icon, tint, tile kind, summary, full view |
| `src/notes.rs`  | Notes module: editor and preview, view modes, file operations, changes on disk |
| `src/placeholder.rs` | Tiles without a module yet: “coming soon” and “+” |
| `src/editor/`   | Multi-line text editor (wrapping, selection, IME); display map, live Markdown decorations and widgets, Typst highlighting and live blocks |
| `src/find_bar.rs` | Find bar above the editor (search and replace fields) |
| `src/search.rs` | Plain and regex search, replacements, match navigation |
| `src/honeycomb.rs` | Axial hex grid of equal tiles: fixed gap, fading decoration, scaling, hit testing |
| `src/palette.rs` | Command palette (file finder, commands)          |
| `src/workspace.rs` | Which folder to open (argument, terminal, remembered), file listing, fuzzy matching |
| `src/welcome.rs` | First screen without a folder: asks for one, then becomes the Hive window |
| `src/text.rs`   | UTF-8 ↔ UTF-16 offset conversion                   |
| `src/theme.rs`  | Color palette                                      |
| `src/assets.rs` | Bundled files for GPUI (icons from `assets/icons/`) |
| `crates/markdown-gpui/` | Markdown → GPUI: parses on a background thread, resolves links and wiki links, draws one scrolling column; source nodes and markers for live editing |
| `crates/typst-gpui/` | Typst → GPUI: compiles on a background thread, paints pages natively (glyphs, shapes, images; raster fallback per item); block nodes, highlighting and slices of the document for live editing |
| `docs/`         | Design notes (e.g. Typst compile/watch integration) |
| `assets/logo/`  | App icon: SVGs, `hive.ico` (Windows), `hive.png` (macOS Dock), `hive.icns` (macOS app bundle) and `generate.py`, which draws them all (`python3 assets/logo/generate.py`, needs `rsvg-convert`) |
| `src/dock_icon.rs` | Sets the Dock icon on macOS at startup              |
| `build.rs`      | Embeds the icon into the Windows executable        |
| `packaging/`    | Release archives, macOS bundle, license notices and changelog scripts (`docs/releasing.md`) |

GPUI notes: UI is a tree of `div()` elements styled with a Tailwind-like API.
State lives in entities (`cx.new`), and a view is an entity implementing
`Render`. After mutating state, call `cx.notify()` to request a re-render.

## License

Hive is released under the [MIT License](LICENSE). Release archives also
contain the licenses of the bundled dependencies, fonts and icons
(`licenses/`).
