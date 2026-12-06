// Release builds are GUI-only; no console window should flash up on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod assets;
mod buffer;
mod comb;
#[cfg(target_os = "macos")]
mod dock_icon;
mod editor;
mod find_bar;
mod honeycomb;
mod module;
mod notes;
mod palette;
mod placeholder;
mod project;
mod search;
mod text;
mod theme;
mod ui_text;
mod watcher;
mod welcome;
mod workspace;

use gpui::{
    App, AppContext as _, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px,
    size,
};

use crate::{app::Hive, welcome::Welcome};

fn main() {
    Application::new()
        .with_assets(assets::Assets)
        .run(|cx: &mut App| {
            editor::bind_keys(cx);
            palette::bind_keys(cx);
            find_bar::bind_keys(cx);
            app::bind_keys(cx);
            typst_gpui::bind_keys(cx);
            welcome::bind_keys(cx);

            #[cfg(target_os = "macos")]
            dock_icon::set();

            // One window is the whole app: closing it (after Hive's own
            // unsaved-changes check) quits, on macOS too.
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            // A folder passed in, or else the one from last time; without
            // either, the welcome screen asks for one.
            let root = workspace::root_from_args().or_else(workspace::remembered_root);
            let options = window_options(cx);
            let opened = match root {
                Some(root) => cx
                    .open_window(options, |window, cx| {
                        cx.new(|cx| Hive::new(root, window, cx))
                    })
                    .map(drop),
                None => cx
                    .open_window(options, |window, cx| cx.new(|cx| Welcome::new(window, cx)))
                    .map(drop),
            };
            opened.expect("failed to open window");

            cx.activate(true);
        });
}

fn window_options(cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(1040.), px(680.)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        // Below this the comb's cells get too small for their text.
        window_min_size: Some(size(px(640.), px(440.))),
        titlebar: Some(TitlebarOptions {
            title: Some("Hive".into()),
            ..Default::default()
        }),
        ..Default::default()
    }
}
