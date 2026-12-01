//! Optional background engine. With prewarming on, a RapidOCR-json process
//! loads the models for the selected language ahead of time and stays loaded
//! between captures, so a shortcut no longer pays for process start-up and
//! model loading.

use super::{Worker, TIMEOUT};
use std::{
    path::Path,
    sync::{Condvar, Mutex, MutexGuard},
    thread,
    time::Instant,
};

struct State {
    // The language to keep loaded, or `None` when prewarming is off.
    target: Option<String>,
    // Changes whenever the target does, so a start begun for an earlier
    // target discards its engine.
    generation: u64,
    starting: bool,
    ready: Option<Worker>,
}

static STATE: Mutex<State> = Mutex::new(State {
    target: None,
    generation: 0,
    starting: false,
    ready: None,
});
static CHANGED: Condvar = Condvar::new();

fn state() -> MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn configure(language: Option<&str>) {
    let mut state = state();
    if state.target.as_deref() == language {
        start(&mut state);
        return;
    }
    state.target = language.map(Into::into);
    state.generation = state.generation.wrapping_add(1);
    state.starting = false;
    let previous = state.ready.take();
    start(&mut state);
    CHANGED.notify_all();
    drop(state);
    drop(previous);
}

fn start(state: &mut State) {
    let Some(lang) = state.target.clone() else {
        return;
    };
    if state.starting || state.ready.is_some() {
        return;
    }
    state.starting = true;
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
        state.starting = false;
        match started {
            Ok(worker) => state.ready = Some(worker),
            // Captures fall back to starting an engine themselves, which also
            // runs the usual repair path.
            Err(error) => super::log(&format!("OCR prewarm: {error}")),
        }
        CHANGED.notify_all();
    });
}

/// Takes the loaded engine for `lang` in `directory`, waiting for one that is
/// still loading. `None` means the caller should start its own.
pub(super) fn take(directory: &Path, lang: &str, deadline: Instant) -> Option<Worker> {
    let mut state = state();
    if state.target.as_deref() != Some(lang) {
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
        if !state.starting || state.target.as_deref() != Some(lang) || now >= deadline {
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
        && !state.starting
        && state.ready.is_none()
        && state.target.as_deref() == Some(worker.lang.as_str());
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
            state.target = Some("en".into());
            state.ready = Some(worker);
        }
        let deadline = Instant::now() + TIMEOUT;
        for _ in 0..3 {
            let mut worker = take(&directory, "en", deadline).expect("loaded engine");
            let started = Instant::now();
            let text = worker.read(&crop, deadline).unwrap();
            assert_eq!(text, "Screen capture\nPortable text");
            assert!(started.elapsed() < Duration::from_secs(10));
            finish(worker, true);
        }
        // Another language is never served by the English engine.
        assert!(take(&directory, "ja", Instant::now()).is_none());
        configure(None);
        let state = state();
        assert!(state.ready.is_none() && state.target.is_none());
    }
}
