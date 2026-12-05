//! One ONNX Runtime environment per library file. ONNX Runtime allows a single
//! environment per process, so every model shares this one and the
//! sessions keep it alive through an `Arc`. If a repair moves the components to
//! a different directory, loading the new library fails until the old
//! environment has been dropped; the capture keeps its plain-text fallback
//! meanwhile.

use ort::{environment::Environment, session::Session};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

struct Shared {
    dll: PathBuf,
    environment: Arc<Environment>,
}

static ENVIRONMENT: Mutex<Option<Shared>> = Mutex::new(None);

fn lock() -> MutexGuard<'static, Option<Shared>> {
    ENVIRONMENT.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn environment(dll: &Path) -> Result<Arc<Environment>, String> {
    let mut shared = lock();
    if let Some(existing) = shared.as_ref() {
        if existing.dll == dll {
            return Ok(Arc::clone(&existing.environment));
        }
    }
    let environment = Arc::new(
        ort::init_from(dll)
            .map_err(|e| e.to_string())?
            .build()
            .map_err(|e| e.to_string())?,
    );
    *shared = Some(Shared {
        dll: dll.to_path_buf(),
        environment: Arc::clone(&environment),
    });
    Ok(environment)
}

pub(crate) fn session(
    environment: &Environment,
    model: &Path,
    threads: usize,
) -> Result<Session, String> {
    Session::builder(environment)
        .map_err(|e| e.to_string())?
        .with_intra_threads(threads)
        .map_err(|e| e.to_string())?
        .commit_from_file(model)
        .map_err(|e| e.to_string())
}
