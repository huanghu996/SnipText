use super::{languages::is_latin_letter, offline, LanguagePair, CANCELLED};
use crate::config::Config;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Condvar, Mutex,
};
use std::time::Duration;

#[derive(Default)]
struct State {
    requested: bool,
    result: Option<Result<String, String>>,
}

struct Shared {
    state: Mutex<State>,
    wake: Condvar,
    stopped: AtomicBool,
    user_cancelled: Arc<AtomicBool>,
}

impl Shared {
    fn cancelled(&self) -> bool {
        self.stopped.load(Ordering::Acquire) || self.user_cancelled.load(Ordering::Acquire)
    }
}

/// One timer and at most one local inference for the lifetime of a translation.
#[derive(Clone)]
pub struct LocalPreview(Arc<Shared>);

impl LocalPreview {
    pub fn schedule(
        source: Arc<str>,
        cfg: &Config,
        pair: LanguagePair,
        cancelled: Arc<AtomicBool>,
        on_preview: impl FnOnce(String) + Send + 'static,
    ) -> Option<Self> {
        if cfg.offline
            || cfg.local_preview_delay_secs == 0
            || cfg.local_position() == 0
            || pair != LanguagePair::EN_ZH
            || cancelled.load(Ordering::Acquire)
            || !source.chars().any(is_latin_letter)
        {
            return None;
        }
        Self::start(
            Duration::from_secs(u64::from(cfg.local_preview_delay_secs)),
            cancelled,
            move |stopped| offline(&source, stopped),
            on_preview,
        )
    }

    fn start(
        delay: Duration,
        user_cancelled: Arc<AtomicBool>,
        local: impl FnOnce(&dyn Fn() -> bool) -> Result<String, String> + Send + 'static,
        on_preview: impl FnOnce(String) + Send + 'static,
    ) -> Option<Self> {
        let shared = Arc::new(Shared {
            state: Mutex::default(),
            wake: Condvar::new(),
            stopped: AtomicBool::new(false),
            user_cancelled,
        });
        let worker = Arc::clone(&shared);
        let scheduled = std::time::Instant::now();
        std::thread::Builder::new()
            .name("local-translation".into())
            .spawn(move || {
                let state = worker.state.lock().unwrap_or_else(|e| e.into_inner());
                let (state, _) = worker
                    .wake
                    .wait_timeout_while(state, delay.saturating_sub(scheduled.elapsed()), |state| {
                        !state.requested && !worker.cancelled()
                    })
                    .unwrap_or_else(|e| e.into_inner());
                drop(state);
                if worker.cancelled() {
                    return;
                }
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    local(&|| worker.cancelled())
                }))
                .unwrap_or_else(|_| Err("离线翻译工作线程已退出。".into()));
                let mut state = worker.state.lock().unwrap_or_else(|e| e.into_inner());
                // When the normal fallback has already reached this engine, its
                // waiting caller publishes the final result itself.
                let preview = if !state.requested && !worker.cancelled() {
                    result.as_ref().ok().cloned()
                } else {
                    None
                };
                state.result = Some(result);
                worker.wake.notify_all();
                drop(state);
                if let Some(text) = preview {
                    on_preview(text);
                }
            })
            .ok()?;
        Some(Self(shared))
    }

    /// The next engine in the user's order is local. Run it now or reuse the result.
    pub(super) fn result(&self) -> Result<String, String> {
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.requested = true;
        self.0.wake.notify_all();
        let state = self
            .0
            .wake
            .wait_while(state, |state| state.result.is_none() && !self.0.cancelled())
            .unwrap_or_else(|e| e.into_inner());
        if self.0.cancelled() {
            Err(CANCELLED.into())
        } else {
            state
                .result
                .as_ref()
                .expect("completed local fallback")
                .clone()
        }
    }

    pub fn cancel(&self) {
        // Hold the same mutex as the wait predicates to avoid losing a notification.
        let _state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        self.0.stopped.store(true, Ordering::Release);
        self.0.wake.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Instant;

    #[test]
    fn cancelled_delay_wakes_without_loading_the_model() {
        let (ran, observed) = mpsc::channel();
        let preview = LocalPreview::start(
            Duration::from_secs(60),
            Arc::default(),
            move |_| {
                ran.send(()).unwrap();
                Ok("unused".into())
            },
            |_| {},
        )
        .unwrap();
        preview.cancel();
        assert_eq!(
            observed.recv_timeout(Duration::from_secs(1)),
            Err(RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn reaching_the_local_engine_expedites_inference_without_a_pending_preview() {
        let (show, observed) = mpsc::channel();
        let preview = LocalPreview::start(
            Duration::from_secs(60),
            Arc::default(),
            |_| Ok("local result".into()),
            move |text| show.send(text).unwrap(),
        )
        .unwrap();
        let start = Instant::now();
        assert_eq!(preview.result().unwrap(), "local result");
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(
            observed.recv_timeout(Duration::from_secs(1)),
            Err(RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn delayed_preview_and_final_fallback_share_one_inference() {
        let (show, observed) = mpsc::channel();
        let (ran, starts) = mpsc::channel();
        let preview = LocalPreview::start(
            Duration::from_millis(15),
            Arc::default(),
            move |_| {
                ran.send(()).unwrap();
                Ok("local result".into())
            },
            move |text| show.send(text).unwrap(),
        )
        .unwrap();
        assert_eq!(
            observed.recv_timeout(Duration::from_secs(1)).unwrap(),
            "local result"
        );
        let cfg = Config {
            online_services: vec![serde_json::from_value(serde_json::json!({
                "id":"fixture", "name":"样本服务", "base":"http://localhost", "model":"fixture"
            }))
            .unwrap()],
            ..Config::default()
        };
        for (online, expected) in [
            (
                Ok("local result".into()),
                super::super::TranslationSource::Online("样本服务".into()),
            ),
            (
                Err("fixture offline".into()),
                super::super::TranslationSource::Local,
            ),
        ] {
            let final_result = super::super::translate_with(
                "Hello",
                &cfg,
                LanguagePair::EN_ZH,
                &AtomicBool::new(false),
                &mut |_, _| {},
                |_, _| online.clone(),
                || preview.result(),
            )
            .unwrap();
            assert_eq!(final_result.text, "local result");
            assert_eq!(final_result.source, expected);
        }
        assert_eq!(starts.iter().count(), 1);
    }

    #[test]
    fn a_winning_online_request_can_cancel_an_active_model_without_joining_it() {
        let (start, started) = mpsc::channel();
        let (release, unblock) = mpsc::channel();
        let (show, observed) = mpsc::channel();
        let preview = LocalPreview::start(
            Duration::ZERO,
            Arc::default(),
            move |cancelled| {
                start.send(()).unwrap();
                unblock.recv_timeout(Duration::from_secs(2)).unwrap();
                assert!(cancelled());
                Ok("discarded result".into())
            },
            move |text| show.send(text).unwrap(),
        )
        .unwrap();
        started.recv_timeout(Duration::from_secs(1)).unwrap();
        preview.cancel();
        release.send(()).unwrap();
        assert_eq!(
            observed.recv_timeout(Duration::from_secs(1)),
            Err(RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn local_only_disabled_unsupported_and_local_first_do_not_schedule_a_preview() {
        let mut cfg = Config::default();
        cfg.online_services = vec![crate::config::OnlineService {
            id: "fixture".into(),
            name: "fixture".into(),
            base: "http://localhost".into(),
            model: "example".into(),
            trusted_http_base: None,
            thinking: Default::default(),
        }];
        for (delay, offline_mode, index, pair, source) in [
            (0, false, 1, LanguagePair::EN_ZH, "Hello"),
            (1, true, 1, LanguagePair::EN_ZH, "Hello"),
            (1, false, 0, LanguagePair::EN_ZH, "Hello"),
            (1, false, 1, LanguagePair::EN_ZH.reversed(), "中文"),
            (1, false, 1, LanguagePair::EN_ZH, "123"),
        ] {
            cfg.offline = offline_mode;
            cfg.local_preview_delay_secs = delay;
            cfg.local_translation_position = Some(index);
            assert!(
                LocalPreview::schedule(Arc::from(source), &cfg, pair, Arc::default(), |_| {})
                    .is_none()
            );
        }
    }
}
