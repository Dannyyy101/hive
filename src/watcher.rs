//! Watches the workspace folder for changes made outside of Hive (another
//! editor, git, an image exported into the folder) and reports the changed
//! paths in batches.

use std::{path::PathBuf, time::Duration};

use futures::{StreamExt as _, channel::mpsc};
use gpui::{AsyncApp, Task, WeakEntity};
use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher as _};

/// How long to wait for a burst of events (a save is several) to settle.
const SETTLE: Duration = Duration::from_millis(100);

/// Keeps watching while alive.
pub struct Watcher {
    _watcher: RecommendedWatcher,
    _task: Task<()>,
}

impl Watcher {
    /// Watches `root` recursively and calls `on_change` on the entity
    /// owning `cx` with every settled batch of changed absolute paths.
    pub fn new<T: 'static>(
        root: PathBuf,
        cx: &mut gpui::Context<T>,
        on_change: impl Fn(&mut T, Vec<PathBuf>, &mut gpui::Context<T>) + 'static,
    ) -> notify::Result<Self> {
        let (tx, mut rx) = mpsc::unbounded::<PathBuf>();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let Ok(event) = event else { return };
                if matches!(event.kind, EventKind::Access(_)) {
                    return;
                }
                for path in event.paths {
                    let _ = tx.unbounded_send(path);
                }
            })?;
        watcher.watch(&root, RecursiveMode::Recursive)?;

        let task = cx.spawn(async move |entity: WeakEntity<T>, cx: &mut AsyncApp| {
            while let Some(first) = rx.next().await {
                cx.background_executor().timer(SETTLE).await;
                let mut paths = vec![first];
                while let Ok(path) = rx.try_recv() {
                    paths.push(path);
                }
                paths.sort();
                paths.dedup();
                if entity
                    .update(cx, |this, cx| on_change(this, paths, cx))
                    .is_err()
                {
                    break;
                }
            }
        });

        Ok(Self {
            _watcher: watcher,
            _task: task,
        })
    }
}
