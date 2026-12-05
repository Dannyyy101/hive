// Release builds are GUI-only; no console window should flash up on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod buffer;
mod comb;
#[cfg(target_os = "macos")]
mod dock_icon;
mod editor;
mod find_bar;
mod honeycomb;
mod palette;
mod project;
mod search;
mod text;
mod theme;
mod ui_text;
mod watcher;
mod workspace;

use gpui::{
    App, AppContext as _, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions, px,
    size,
};

use crate::app::Hive;

fn main() {
    Application::new().run(|cx: &mut App| {
        editor::bind_keys(cx);
        palette::bind_keys(cx);
        find_bar::bind_keys(cx);
        app::bind_keys(cx);
        typst_gpui::bind_keys(cx);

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

        let root = workspace::root_from_args();

        let bounds = Bounds::centered(None, size(px(1040.), px(680.)), cx);

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Hive".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Hive::new(root, window, cx)),
        )
        .expect("failed to open window");

        cx.activate(true);
    });
}
