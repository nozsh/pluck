// публичный фасад модуля Shazam: управление активным распознаванием и отменой,
// ступенчатый захват вперед (3с -> 7с -> 12с) с обработкой раннего EOF и Tauri-команды

mod audio;
mod client;
mod db;
mod fingerprint;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::{config, i18n};
use audio::{AudioCapture, AudioError};
use client::ShazamApiResult;
use db::{ShazamTrack, ShazamTrackPage};

// ступени захвата аудио вперед от стартового таймкода (в секундах)
const CAPTURE_STEPS_SECS: &[f64] = &[3.0, 7.0, 12.0];
// минимальный объем аудио при раннем EOF, который имеет смысл отправлять в Shazam
const MIN_EOF_SECS: f64 = 2.5;
const STAGE_EVENT: &str = "shazam:stage";

/// событие прогресса распознавания shazam:stage (Rust -> JS)
#[derive(Debug, Clone, Serialize)]
pub struct ShazamStageEvent {
    pub stage: &'static str,
    pub attempt: u8,
}

/// результат команды shazam_recognize для фронтенда
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ShazamRecognizeResult {
    Matched {
        track: ShazamTrack,
        already_existed: bool,
    },
    NoMatch,
    Cancelled,
}

/// настройки и статистика хранилища Shazam для страницы config.js
#[derive(Debug, Clone, Serialize)]
pub struct ShazamSettings {
    pub use_proxy: bool,
    pub has_init_conf_proxies: bool,
    pub track_count: u64,
    pub db_size_bytes: u64,
}

// активная задача распознавания с поколением, чтобы старый вызов не затер новый токен отмены
struct ActiveRecognition {
    id: u64,
    cancel: Arc<AtomicBool>,
}

/// управляемое состояние модуля Shazam в Tauri (lib.rs)
pub struct ShazamState {
    seq: AtomicU64,
    active: Mutex<Option<ActiveRecognition>>,
}

impl Default for ShazamState {
    fn default() -> Self {
        Self::new()
    }
}

impl ShazamState {
    /// создает пустое состояние без активного распознавания
    pub fn new() -> Self {
        Self {
            seq: AtomicU64::new(1),
            active: Mutex::new(None),
        }
    }

    // отменяет предыдущую задачу (если была) и регистрирует новый токен отмены
    fn start_new(&self) -> (u64, Arc<AtomicBool>) {
        let id = self.seq.fetch_add(1, Ordering::Relaxed);
        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut guard) = self.active.lock() {
            if let Some(prev) = guard.take() {
                prev.cancel.store(true, Ordering::Release);
            }
            *guard = Some(ActiveRecognition {
                id,
                cancel: cancel.clone(),
            });
        }
        (id, cancel)
    }

    /// отменяет текущее распознавание; возвращает true, если задача была активна
    pub fn cancel_current(&self) -> bool {
        if let Ok(mut guard) = self.active.lock() {
            if let Some(prev) = guard.take() {
                prev.cancel.store(true, Ordering::Release);
                return true;
            }
        }
        false
    }

    // очищает слот только если он принадлежит завершившейся задаче
    fn finish(&self, id: u64) {
        if let Ok(mut guard) = self.active.lock() {
            if guard.as_ref().is_some_and(|a| a.id == id) {
                *guard = None;
            }
        }
    }
}

// гарантия очистки слота активного распознавания при любом выходе из функции
struct RecognitionGuard<'a> {
    state: &'a ShazamState,
    id: u64,
}

impl Drop for RecognitionGuard<'_> {
    fn drop(&mut self) {
        self.state.finish(self.id);
    }
}

fn emit_stage(app: &AppHandle, stage: &'static str, attempt: u8) {
    let _ = app.emit(STAGE_EVENT, ShazamStageEvent { stage, attempt });
}

/// запускает ступенчатое распознавание музыки (3с -> 7с -> 12с) вперед от start_sec
#[tauri::command]
pub async fn shazam_recognize(
    app: AppHandle,
    state: State<'_, ShazamState>,
    stream_url: String,
    headers: Option<HashMap<String, String>>,
    start_sec: f64,
) -> Result<ShazamRecognizeResult, String> {
    let trimmed_url = stream_url.trim().to_string();
    if trimmed_url.is_empty() {
        return Err(i18n::t("backend.shazam.err_empty_url"));
    }

    let (task_id, cancel) = state.start_new();
    let _guard = RecognitionGuard {
        state: state.inner(),
        id: task_id,
    };

    let use_proxy = tokio::task::spawn_blocking(db::get_use_proxy)
        .await
        .map_err(|e| e.to_string())??;
    let proxy_list = if use_proxy {
        tokio::task::spawn_blocking(config::read_proxy_list)
            .await
            .map_err(|e| e.to_string())?
    } else {
        Vec::new()
    };

    emit_stage(&app, "fetching", 1);

    let mut capture = match AudioCapture::open(
        trimmed_url,
        headers.unwrap_or_default(),
        start_sec,
        cancel.clone(),
    )
    .await
    {
        Ok(c) => c,
        Err(AudioError::Cancelled) => return Ok(ShazamRecognizeResult::Cancelled),
        Err(err) => return Err(err.into_message()),
    };

    let mut last_sent_samples = 0usize;

    for (idx, &target_secs) in CAPTURE_STEPS_SECS.iter().enumerate() {
        let attempt = (idx + 1) as u8;
        if cancel.load(Ordering::Acquire) {
            return Ok(ShazamRecognizeResult::Cancelled);
        }

        emit_stage(&app, "fetching", attempt);

        match capture.capture_until(target_secs).await {
            Ok(()) => {}
            Err(AudioError::Cancelled) => return Ok(ShazamRecognizeResult::Cancelled),
            Err(err) => return Err(err.into_message()),
        }

        if cancel.load(Ordering::Acquire) {
            return Ok(ShazamRecognizeResult::Cancelled);
        }

        let got_secs = capture.duration_secs();
        let got_samples = capture.samples().len();

        // при раннем EOF проверяем, успело ли накопиться хотя бы ~2.5 секунды PCM
        if capture.is_eof() {
            if got_secs < MIN_EOF_SECS || got_samples <= last_sent_samples {
                return Ok(ShazamRecognizeResult::NoMatch);
            }
        } else if got_samples <= last_sent_samples {
            continue;
        }

        emit_stage(&app, "recognizing", attempt);

        let pcm_snapshot = capture.samples().to_vec();
        last_sent_samples = pcm_snapshot.len();

        let signature =
            tokio::task::spawn_blocking(move || fingerprint::generate_signature(&pcm_snapshot))
                .await
                .map_err(|e| e.to_string())??;

        if cancel.load(Ordering::Acquire) {
            return Ok(ShazamRecognizeResult::Cancelled);
        }

        match client::recognize_signature(&signature, use_proxy, &proxy_list, &cancel).await {
            Ok(ShazamApiResult::Matched(track_input)) => {
                if cancel.load(Ordering::Acquire) {
                    return Ok(ShazamRecognizeResult::Cancelled);
                }
                let (track, already_existed) =
                    tokio::task::spawn_blocking(move || db::upsert_track(track_input))
                        .await
                        .map_err(|e| e.to_string())??;
                return Ok(ShazamRecognizeResult::Matched {
                    track,
                    already_existed,
                });
            }
            Ok(ShazamApiResult::NoMatch) => {
                if capture.is_eof() {
                    return Ok(ShazamRecognizeResult::NoMatch);
                }
            }
            Err(_) if cancel.load(Ordering::Acquire) => {
                return Ok(ShazamRecognizeResult::Cancelled);
            }
            Err(err) => return Err(err),
        }
    }

    Ok(ShazamRecognizeResult::NoMatch)
}

/// отменяет текущее активное распознавание музыки
#[tauri::command]
pub fn shazam_cancel(state: State<'_, ShazamState>) -> bool {
    state.cancel_current()
}

/// возвращает историю распознанных треков с пагинацией и поиском по названию/артисту
#[tauri::command]
pub async fn shazam_list_tracks(
    query: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
) -> Result<ShazamTrackPage, String> {
    let lim = limit.unwrap_or(30);
    let off = offset.unwrap_or(0);
    tokio::task::spawn_blocking(move || db::list_tracks(query.as_deref(), lim, off))
        .await
        .map_err(|e| e.to_string())?
}

/// удаляет один трек из истории Shazam по его shazam_key
#[tauri::command]
pub async fn shazam_delete_track(shazam_key: String) -> Result<bool, String> {
    tokio::task::spawn_blocking(move || db::delete_track(&shazam_key))
        .await
        .map_err(|e| e.to_string())?
}

/// полностью очищает историю распознанных треков в shazam.db
#[tauri::command]
pub async fn shazam_clear_history() -> Result<u64, String> {
    tokio::task::spawn_blocking(db::clear_history)
        .await
        .map_err(|e| e.to_string())?
}

/// возвращает настройки Shazam, наличие прокси в init.conf и статистику shazam.db
#[tauri::command]
pub async fn shazam_get_settings() -> Result<ShazamSettings, String> {
    tokio::task::spawn_blocking(|| {
        let use_proxy = db::get_use_proxy()?;
        let stats = db::get_stats()?;
        let has_init_conf_proxies = !config::read_proxy_list().is_empty();
        Ok(ShazamSettings {
            use_proxy,
            has_init_conf_proxies,
            track_count: stats.track_count,
            db_size_bytes: stats.db_size_bytes,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// обновляет флаг использования прокси из init.conf для запросов к API Shazam
#[tauri::command]
pub async fn shazam_set_settings(use_proxy: bool) -> Result<ShazamSettings, String> {
    tokio::task::spawn_blocking(move || {
        db::set_use_proxy(use_proxy)?;
        let stats = db::get_stats()?;
        let has_init_conf_proxies = !config::read_proxy_list().is_empty();
        Ok(ShazamSettings {
            use_proxy,
            has_init_conf_proxies,
            track_count: stats.track_count,
            db_size_bytes: stats.db_size_bytes,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
