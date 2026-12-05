//! Optional background components. With warm start on, a RapidOCR-json
//! process loads the models for the selected language ahead of time and stays
//! loaded between captures, and the table model loads into the shared ONNX
//! Runtime, so a shortcut no longer pays for any of it.

use super::{Worker, TIMEOUT};
use std::{
    path::Path,
    sync::{Condvar, Mutex, MutexGuard},
    thread,
    time::Instant,
};

/// The components to keep loaded, each chosen independently.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Warm {
    pub language: Option<String>,
    pub tables: bool,
}

struct State {
    prefs: Warm,
    // Changes whenever the prefs do, so work begun for earlier prefs discards
    // its result instead of storing it.
    generation: u64,
    worker_starting: bool,
    ready: Option<Worker>,
    models_loading: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    prefs: Warm {
        language: None,
        tables: false,
    },
    generation: 0,
    worker_starting: false,
    ready: None,
    models_loading: false,
});
static CHANGED: Condvar = Condvar::new();

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn configure(prefs: Warm) {
    let drop_tables = {
        let mut state = state();
        if state.prefs == prefs {
            start(&mut state);
            return;
        }
        let drop_tables = state.prefs.tables && !prefs.tables;
        state.prefs = prefs;
        state.generation = state.generation.wrapping_add(1);
        state.worker_starting = false;
        state.models_loading = false;
        let previous = state.ready.take();
        start(&mut state);
        CHANGED.notify_all();
        drop(previous);
        drop_tables
    };
    // Releasing a session may take a moment, so it happens outside the lock.
    if drop_tables {
        crate::table::release();
    }
}

fn start(state: &mut State) {
    if state.prefs.language.is_some() && !state.worker_starting && state.ready.is_none() {
        state.worker_starting = true;
        let lang = state.prefs.language.clone().expect("a language is selected");
        let generation = state.generation;
        thread::spawn(move || {
            let started = crate::ocr_health::engine(None).and_then(|directory| {
                let mut worker = Worker::spawn(&directory, &lang).map_err(String::from)?;
                worker
                    .wait_ready(Instant::now() + TIMEOUT)
                    .map_err(String::from)?;
                Ok(worker)
            });
            let mut state = self::state();
            if state.generation != generation {
                drop(state);
                return;
            }
            state.worker_starting = false;
            match started {
                Ok(worker) => state.ready = Some(worker),
                // Captures fall back to starting an engine themselves, which
                // also runs the usual repair path.
                Err(error) => super::log(&format!("OCR prewarm: {error}")),
            }
            CHANGED.notify_all();
        });
    }
    if state.prefs.tables && !state.models_loading {
        state.models_loading = true;
        let prefs = state.prefs.clone();
        let generation = state.generation;
        thread::spawn(move || {
            match crate::ocr_health::engine(None) {
                Ok(directory) => {
                    if prefs.tables {
                        crate::table::prewarm(&directory);
                    }
                }
                Err(error) => super::log(&format!("model prewarm: {error}")),
            }
            let mut state = self::state();
            if state.generation == generation {
                state.models_loading = false;
            }
            CHANGED.notify_all();
        });
    }
}

/// Takes the loaded engine for `lang` in `directory`, waiting for one that is
/// still loading. `None` means the caller should start its own.
pub(super) fn take(directory: &Path, lang: &str, deadline: Instant) -> Option<Worker> {
    let mut state = state();
    if state.prefs.language.as_deref() != Some(lang) {
        return None;
    }
    loop {
        if let Some(mut worker) = state.ready.take() {
            if worker.directory == directory && worker.running() {
                return Some(worker);
            }
            // The engine exited, or a repair moved the components. The
            // caller's new engine is kept afterwards.
            drop(state);
            drop(worker);
            return None;
        }
        let now = Instant::now();
        if !state.worker_starting || state.prefs.language.as_deref() != Some(lang) || now >= deadline
        {
            return None;
        }
        state = CHANGED
            .wait_timeout(state, deadline - now)
            .unwrap_or_else(|e| e.into_inner())
            .0;
    }
}

/// Keeps a worker that finished cleanly for the next capture, or replaces it.
pub(super) fn finish(worker: Worker, clean: bool) {
    let mut state = state();
    let keep = clean
        && !state.worker_starting
        && state.ready.is_none()
        && state.prefs.language.as_deref() == Some(worker.lang.as_str());
    if keep {
        state.ready = Some(worker);
        return;
    }
    drop(state);
    drop(worker);
    start(&mut self::state());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::Crop;
    use std::time::Duration;

    #[test]
    #[ignore = "Requires the published engine in dist/ocr; run scripts/prepare-ocr.ps1 first"]
    fn prewarmed_engine_serves_consecutive_captures_and_stops_when_disabled() {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("dist/ocr");
        let mut image = png::Decoder::new(&include_bytes!("../../tests/ocr_sample.png")[..])
            .read_info()
            .unwrap();
        let mut rgba = vec![0; image.output_buffer_size()];
        let frame = image.next_frame(&mut rgba).unwrap();
        let crop = Crop {
            width: frame.width,
            height: frame.height,
            rgba,
        };
        let mut worker = Worker::spawn(&directory, "en").unwrap();
        worker.wait_ready(Instant::now() + TIMEOUT).unwrap();
        {
            let mut state = state();
            state.prefs.language = Some("en".into());
            state.ready = Some(worker);
        }
        let deadline = Instant::now() + TIMEOUT;
        for _ in 0..3 {
            let mut worker = take(&directory, "en", deadline).expect("loaded engine");
            let started = Instant::now();
            let blocks = worker.read(&crop, deadline).unwrap();
            assert_eq!(
                crate::ocr::join_blocks(blocks).unwrap(),
                "Screen capture\nPortable text"
            );
            assert!(started.elapsed() < Duration::from_secs(10));
            finish(worker, true);
        }
        // Another language is never served by the English engine.
        assert!(take(&directory, "ja", Instant::now()).is_none());
        configure(Warm::default());
        let state = state();
        assert!(state.ready.is_none() && state.prefs.language.is_none());
    }
}
