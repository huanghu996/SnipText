//! OCR result handling, mode-switch re-recognition, and translation scheduling.

use super::{send, App, Event, STREAM_INTERVAL};
use crate::{capture, ocr, ocr_popup::ResultPopup, translate};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
};

pub(super) struct TranslationRequest {
    pub(super) popup_token: u64,
    pub(super) source: Arc<str>,
    pub(super) pair: translate::LanguagePair,
    pub(super) cancelled: Arc<AtomicBool>,
    pub(super) preview: Option<translate::LocalPreview>,
}

impl App {
    pub(super) fn active_popup(&self, token: u64) -> Option<&ResultPopup> {
        self.result_popup
            .as_ref()
            .filter(|(id, popup)| *id == token && popup.is_open())
            .map(|(_, popup)| popup)
    }

    pub(super) fn translate_recognized_text(
        &mut self,
        token: u64,
        source: String,
        ocr_language: &str,
        mode: ocr::Mode,
    ) {
        let Some(popup) = self.active_popup(token) else {
            return;
        };
        popup.set_ocr_mode(mode);
        popup.set_language_pair(translate::LanguagePair::detect_for_ocr(
            &source,
            ocr_language,
        ));
        popup.set_source(Arc::from(source));
        self.request_translation(token);
    }

    pub(super) fn request_translation(&mut self, token: u64) {
        let Some(popup) = self.active_popup(token) else {
            return;
        };
        let (Some(pair), Some(source)) = (popup.language_pair(), popup.source()) else {
            return;
        };
        popup.set_text(crate::i18n::tr("正在翻译…"));
        let cancelled = popup.closed_flag();
        self.cancel_local_preview();
        self.stream_shown = None;
        let preview_token = Arc::clone(&cancelled);
        self.local_preview = translate::LocalPreview::schedule(
            Arc::clone(&source),
            &self.cfg,
            pair,
            Arc::clone(&cancelled),
            move |text| send(Event::TranslationPreview(token, preview_token, text)),
        );
        self.pending_translation = Some(TranslationRequest {
            popup_token: token,
            source,
            pair,
            cancelled,
            preview: self.local_preview.clone(),
        });
        self.run_pending_translation();
    }

    pub(super) fn cancel_local_preview(&mut self) {
        if let Some(preview) = self.local_preview.take() {
            preview.cancel();
        }
    }

    pub(super) fn finish_ocr(
        &self,
        token: u64,
        expected: u32,
        result: Result<(String, ocr::Mode), String>,
    ) {
        let popup = self.active_popup(token);
        let text = match result {
            Ok((text, mode)) => {
                if let Some(popup) = popup {
                    popup.set_ocr_mode(mode);
                }
                text
            }
            Err(error) => {
                if let Some(popup) = popup {
                    popup.set_text(&crate::i18n::message(&error));
                } else if self.result_popup.is_none() {
                    self.report(&error);
                }
                return;
            }
        };
        // Without a result window the clipboard is the only place for the
        // text, so it is copied even when automatic copying is off.
        let copy = self.cfg.ocr_auto_copy || self.result_popup.is_none();
        let notice = if !copy {
            None
        } else {
            match capture::copy_text(&text, Some(expected)) {
                Ok(capture::ClipboardWrite::Copied) => None,
                Ok(capture::ClipboardWrite::Changed) => {
                    Some("已保留刚复制的内容。识别结果如下。")
                }
                Err(_) => Some("剪贴板正忙，文字未复制。"),
            }
        };
        if let Some(popup) = popup {
            // The clipboard warning belongs to the display, not the OCR source.
            let source: Arc<str> = text.into();
            popup.set_source(Arc::clone(&source));
            if let Some(notice) = notice {
                popup.set_text(&format!("{}\r\n\r\n{source}", crate::i18n::tr(notice)));
            } else {
                popup.set_text(&source);
            }
        } else if self.result_popup.is_none() {
            self.report(notice.unwrap_or("识别文字已复制。"));
        }
    }

    // The popup's mode switch re-runs the kept selection under one model.
    pub(super) fn popup_mode_changed(&mut self, identity: usize, index: usize) {
        let Some(mode) = ocr::Mode::from_index(index) else {
            crate::ocr_health::log("mode-switch: bad index");
            return;
        };
        // The popup posts its identity, like the language change event.
        let Some((token, popup)) = self.result_popup.as_ref() else {
            crate::ocr_health::log("mode-switch: no result popup");
            return;
        };
        crate::ocr_health::log(&format!(
            "mode-switch: identity {identity} popup {} open {}",
            popup.identity(),
            popup.is_open()
        ));
        if popup.identity() != identity || !popup.is_open() {
            return;
        }
        let token = *token;
        if !self
            .ocr_input
            .as_ref()
            .is_some_and(|(input, ..)| *input == token)
        {
            crate::ocr_health::log("mode-switch: no saved crop");
            return;
        }
        if self.mode_busy {
            // The newest request wins: stop the superseded one and start the
            // new mode as soon as it has stepped down.
            crate::ocr_health::log("mode-switch: busy, superseding");
            self.cancel_mode_recognition();
            self.pending_mode = Some((token, mode));
            return;
        }
        self.start_mode_recognition(token, mode);
    }

    pub(super) fn cancel_mode_recognition(&mut self) {
        if let Some(flag) = self.mode_cancel.take() {
            crate::ocr_health::log("mode-switch: cancel");
            flag.store(true, Ordering::Relaxed);
        }
    }

    fn start_mode_recognition(&mut self, token: u64, mode: ocr::Mode) {
        let Some((_, crop, lang)) = self.ocr_input.clone() else {
            crate::ocr_health::log("mode-switch: start without crop");
            return;
        };
        crate::ocr_health::log(&format!("mode-switch: start token {token} mode {mode:?}"));
        self.mode_busy = true;
        self.mode_seq = self.mode_seq.wrapping_add(1);
        let seq = self.mode_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        self.mode_cancel = Some(Arc::clone(&cancel));
        if let Some(popup) = self.active_popup(token) {
            popup.set_text(crate::i18n::tr("正在识别选区文字…"));
        }
        let timeout = std::time::Duration::from_secs(u64::from(self.cfg.ocr_timeout_secs));
        thread::spawn(move || {
            let result = ocr::recognize(&crop, &lang, timeout, Some(mode), Some(cancel.as_ref()));
            send(Event::ModeRecognized(token, seq, result));
        });
    }

    pub(super) fn mode_recognized(
        &mut self,
        token: u64,
        seq: u64,
        out: Result<(String, ocr::Mode), String>,
    ) {
        self.mode_busy = false;
        self.mode_cancel = None;
        crate::ocr_health::log(&format!(
            "mode-switch: done seq {seq}/{} popup {} pending {} result {}",
            self.mode_seq,
            self.active_popup(token).is_some(),
            self.pending_mode.is_some(),
            match &out {
                Ok((text, mode)) => format!("{mode:?} len {}", text.chars().count()),
                Err(error) => format!("err {error}"),
            }
        ));
        // A superseded result never touches the popup; the queued mode runs next.
        if seq == self.mode_seq && self.pending_mode.is_none() && self.active_popup(token).is_some()
        {
            match out {
                Ok((text, mode)) => {
                    if let Some(popup) = self.active_popup(token) {
                        popup.set_ocr_mode(mode);
                    }
                    let translate = self
                        .result_popup
                        .as_ref()
                        .is_some_and(|(id, popup)| *id == token && popup.is_translate());
                    if translate {
                        let language = self
                            .ocr_input
                            .as_ref()
                            .filter(|(input, ..)| *input == token)
                            .map(|(_, _, lang)| lang.clone())
                            .unwrap_or_default();
                        self.translate_recognized_text(token, text, &language, mode);
                    } else if let Some(popup) = self.active_popup(token) {
                        let source: Arc<str> = text.into();
                        popup.set_source(Arc::clone(&source));
                        popup.set_text(&source);
                    }
                }
                Err(error) => {
                    if let Some(popup) = self.active_popup(token) {
                        popup.set_text(&crate::i18n::message(&error));
                    }
                }
            }
        }
        if let Some((token, mode)) = self.pending_mode.take() {
            if self.active_popup(token).is_some()
                && self
                    .ocr_input
                    .as_ref()
                    .is_some_and(|(input, ..)| *input == token)
            {
                self.start_mode_recognition(token, mode);
            }
        }
    }

    pub(super) fn run_pending_translation(&mut self) {
        // The transport limits actual HTTP requests. Keep one extra worker for
        // the newest choice to wait for a slot or translate entirely offline.
        // Rapid edits replace the one pending item instead of building a backlog.
        if self.translation_workers >= self.cfg.online_concurrency as usize + 1 {
            return;
        }
        let Some(request) = self.pending_translation.take() else {
            return;
        };
        if request.cancelled.load(Ordering::Acquire) {
            return;
        }
        let cfg = self.cfg.clone();
        self.translation_workers += 1;
        thread::spawn(move || {
            let TranslationRequest {
                popup_token,
                source,
                pair,
                cancelled,
                preview,
            } = request;
            let worker_cancelled = Arc::clone(&cancelled);
            let mut last_flush = None;
            let mut on_partial = move |engine: &translate::TranslationSource, text: &str| {
                let now = std::time::Instant::now();
                let due =
                    !last_flush.is_some_and(|last| now.duration_since(last) < STREAM_INTERVAL);
                if due && !worker_cancelled.load(Ordering::Acquire) {
                    last_flush = Some(now);
                    send(Event::TranslationPartial(
                        popup_token,
                        Arc::clone(&worker_cancelled),
                        text.to_owned(),
                        engine.clone(),
                    ));
                }
            };
            let result = translate::translate_selection(
                &source,
                &cfg,
                pair,
                &cancelled,
                preview.as_ref(),
                &mut on_partial,
            );
            send(Event::Translated(popup_token, cancelled, result));
        });
    }
}
