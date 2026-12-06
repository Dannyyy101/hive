//! The compile thread. It owns the [`PreviewWorld`] so that caches survive
//! between compiles, and never blocks the UI: fonts are scanned, packages
//! downloaded and documents laid out here.

use std::{
    path::PathBuf,
    sync::{Arc, mpsc},
    thread,
};

use futures::channel::mpsc::UnboundedSender;

use crate::{
    compile::{self, Outcome},
    world::{Inline, PreviewWorld, load_fonts},
};

pub struct Update {
    /// Increases with every update, so results can be matched to requests.
    pub generation: u64,
    /// Main file, relative to the root, `/`-separated.
    pub path: String,
    pub text: String,
    /// Compile it for the live editor.
    pub inline: Option<Inline>,
}

pub enum Event {
    Compiled {
        generation: u64,
        outcome: Outcome,
    },
    /// The request itself was unusable (e.g. an invalid path).
    Rejected {
        generation: u64,
        error: String,
    },
}

/// Handle to the compile thread; dropping it ends the thread once it is
/// done with its current compile.
pub struct CompileService {
    updates: mpsc::Sender<Update>,
}

impl CompileService {
    pub fn spawn(root: PathBuf, events: UnboundedSender<Event>) -> Self {
        let (updates, requests) = mpsc::channel::<Update>();
        thread::Builder::new()
            .name("typst-compile".into())
            .spawn(move || run(root, requests, events))
            .expect("failed to spawn the Typst compile thread");
        Self { updates }
    }

    pub fn update(&self, update: Update) {
        // Only fails if the thread is gone, and then there's no one to tell.
        let _ = self.updates.send(update);
    }
}

fn run(root: PathBuf, requests: mpsc::Receiver<Update>, events: UnboundedSender<Event>) {
    let fonts = Arc::new(load_fonts());
    let mut world = PreviewWorld::new(root, fonts);

    while let Ok(first) = requests.recv() {
        // Typing produces updates faster than we compile; only the newest
        // one matters.
        let update = requests.try_iter().last().unwrap_or(first);

        world.set_inline(update.inline);
        let event = match world.set_main(&update.path, update.text) {
            Ok(()) => Event::Compiled {
                generation: update.generation,
                outcome: compile::compile(&world),
            },
            Err(error) => Event::Rejected {
                generation: update.generation,
                error,
            },
        };
        if events.unbounded_send(event).is_err() {
            break;
        }

        // Drop cached results not used in the last few compiles, or memory
        // grows with every keystroke.
        comemo::evict(10);
    }
}
