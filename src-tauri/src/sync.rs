// синхронизация пользовательского состояния просмотра через Lampac:
// хранилище watching_state (список "Смотрю", "Просмотрено", предпочтения озвучек) и таймкоды по эпизодам

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::{i18n, tmdb};

const USER_AGENT: &str = "lampac-client/0.1";
// uid локального пользователя и путь в storage-API Lampac, где лежит watching_state
const SYNC_UID: &str = "local";
const STORAGE_PATH: &str = "watching_state";

/// состояние модуля синхронизации: HTTP-клиент и мьютекс для последовательных записей
pub struct SyncState {
    client: reqwest::Client,
    lock: tauri::async_runtime::Mutex<()>,
}

impl SyncState {
    /// создает клиент без прокси с таймаутом 10 секунд для обращений к локальному Lampac
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .expect("failed to build sync reqwest client");

        Self {
            client,
            lock: tauri::async_runtime::Mutex::new(()),
        }
    }
}

/// сохраненная позиция воспроизведения для конкретной озвучки, балансера и серии
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybackSlot {
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub voice: String,
    #[serde(default)]
    pub raw_voice: Option<String>,
    pub balancer: String,
    pub time: f64,
    pub duration: f64,
    pub percent: f64,
    pub updated_at: u64,
}

/// элемент списка "Смотрю": метаданные тайтла, активная и предыдущая позиции, предпочтения
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchingItem {
    pub id: u64,
    pub media_type: String,
    pub title: String,
    pub original_title: String,
    pub year: Option<String>,
    pub poster_url: Option<String>,
    pub total_seasons: Option<u32>,
    pub status: Option<String>,
    pub active: PlaybackSlot,
    pub previous: Option<PlaybackSlot>,
    #[serde(default)]
    pub preferred_voices: Vec<String>,
    #[serde(default)]
    pub preferred_balancers: Vec<String>,
    pub updated_at: u64,
}

/// элемент списка "Просмотрено": хранит активный слот для возврата в "Смотрю"
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ViewedItem {
    pub id: u64,
    pub media_type: String,
    pub title: String,
    pub original_title: String,
    pub year: Option<String>,
    pub poster_url: Option<String>,
    pub viewed_at: u64,
    #[serde(default)]
    pub active: Option<PlaybackSlot>,
    #[serde(default)]
    pub total_seasons: Option<u32>,
    #[serde(default)]
    pub status: Option<String>,
}

/// элемент списка "Потом": метаданные тайтла и время добавления
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LaterItem {
    pub id: u64,
    pub media_type: String,
    pub title: String,
    pub original_title: String,
    pub year: Option<String>,
    pub poster_url: Option<String>,
    pub added_at: u64,
}

// структура JSON в lampac storage: watching, viewed, later и подробные карточки просмотренного
#[derive(Debug, Default, Serialize, Deserialize)]
struct WatchingStore {
    #[serde(default)]
    watching: BTreeMap<String, WatchingItem>,
    #[serde(default)]
    viewed: BTreeSet<String>,
    #[serde(default)]
    viewed_items: BTreeMap<String, ViewedItem>,
    #[serde(default)]
    later: BTreeMap<String, LaterItem>,
}

/// таймкод серии для конкретного id элемента (s01e01 или movie)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimecodeEntry {
    #[serde(default)]
    pub time: f64,
    #[serde(default)]
    pub duration: f64,
    #[serde(default)]
    pub percent: f64,
}

/// ответ get_title_sync и commit_watch_progress: позиция тайтла, флаги просмотра и отложенного списка, таймкоды
#[derive(Debug, Clone, Serialize)]
pub struct TitleSyncState {
    pub watching: Option<WatchingItem>,
    pub is_viewed: bool,
    pub is_later: bool,
    pub timecodes: HashMap<String, TimecodeEntry>,
}

/// входные данные commit_watch_progress от фронтенда (progress.js, vlc-bridge.js)
#[derive(Debug, Deserialize)]
pub struct WatchProgressPayload {
    pub id: u64,
    pub media_type: String,
    pub title: String,
    pub original_title: String,
    pub year: Option<String>,
    pub poster_url: Option<String>,
    pub total_seasons: Option<u32>,
    pub status: Option<String>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub max_episode_in_season: Option<u32>,
    pub voice: String,
    #[serde(default)]
    pub raw_voice: Option<String>,
    pub balancer: String,
    pub time: f64,
    pub duration: f64,
    pub completed: bool,
}

/// общие метаданные тайтла для mark_title_viewed и add_to_later (root.js, title.js)
#[derive(Debug, Deserialize)]
pub struct TitleMetaPayload {
    pub id: u64,
    pub media_type: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub original_title: String,
    #[serde(default)]
    pub year: Option<String>,
    #[serde(default)]
    pub poster_url: Option<String>,
}

// текущее время в секундах Unix
fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ключ карточки в storage: "{media_type}_{id}"
fn card_key(media_type: &str, id: u64) -> String {
    format!("{media_type}_{id}")
}

// id элемента для timecode/add: sXXeYY для сериалов и movie для фильмов
fn episode_item_id(media_type: &str, season: Option<u32>, episode: Option<u32>) -> String {
    if media_type == "tv" {
        format!("s{:02}e{:02}", season.unwrap_or(1), episode.unwrap_or(1))
    } else {
        "movie".to_string()
    }
}

// percent-кодирование параметров запросов без внешних зависимостей
fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

// убирает базовый URL Lampac из постера перед сохранением в storage
fn strip_base_url(base_url: &str, url: Option<String>) -> Option<String> {
    crate::tmdb::strip_image_url(base_url, url)
}

// достраивает относительный путь постера до полного URL от lampac_base_url (tmdb.rs)
fn expand_poster_opt(base_url: &str, poster_url: &mut Option<String>) {
    if let Some(ref p) = *poster_url {
        if p.starts_with('/') {
            *poster_url = Some(format!("{base_url}{p}"));
        }
    }
}

// добавляет значение в начало списка предпочтений без учета регистра и ограничивает длину
fn push_preferred(list: &mut Vec<String>, value: &str, max_len: usize) {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return;
    }
    let low = trimmed.to_lowercase();
    list.retain(|x| x.to_lowercase() != low);
    list.insert(0, trimmed.to_string());
    list.truncate(max_len);
}

// разворачивает постеры в полные URL и сортирует список по времени по убыванию
fn expand_sorted<T>(
    base_url: &str,
    map: BTreeMap<String, T>,
    get_poster: impl Fn(&mut T) -> &mut Option<String>,
    get_time: impl Fn(&T) -> u64,
) -> Vec<T> {
    let mut items: Vec<T> = map
        .into_values()
        .map(|mut it| {
            expand_poster_opt(base_url, get_poster(&mut it));
            it
        })
        .collect();
    items.sort_by(|a, b| get_time(b).cmp(&get_time(a)));
    items
}

// собирает ответ синхронизации тайтла: карточку "Смотрю", флаги просмотра и отложенного списка
fn build_title_sync(
    base_url: &str,
    store: &WatchingStore,
    key: &str,
    timecodes: HashMap<String, TimecodeEntry>,
) -> TitleSyncState {
    let mut watching = store.watching.get(key).cloned();
    if let Some(ref mut w) = watching {
        expand_poster_opt(base_url, &mut w.poster_url);
    }

    let is_viewed = store.viewed.contains(key) || store.viewed_items.contains_key(key);
    let is_later = store.later.contains_key(key);

    TitleSyncState {
        watching,
        is_viewed,
        is_later,
        timecodes,
    }
}

// переносит карточку "Смотрю" в "Просмотрено", сохраняя активный слот для кнопки "Вернуть"
fn viewed_from_watching(item: &WatchingItem, now: u64) -> ViewedItem {
    ViewedItem {
        id: item.id,
        media_type: item.media_type.clone(),
        title: item.title.clone(),
        original_title: item.original_title.clone(),
        year: item.year.clone(),
        poster_url: item.poster_url.clone(),
        viewed_at: now,
        active: Some(item.active.clone()),
        total_seasons: item.total_seasons,
        status: item.status.clone(),
    }
}

// нулевой слот для старых записей "Просмотрено" без сохраненной позиции воспроизведения
fn default_playback_slot(media_type: &str, now: u64) -> PlaybackSlot {
    let (season, episode) = if media_type == "tv" {
        (Some(1), Some(1))
    } else {
        (None, None)
    };
    PlaybackSlot {
        season,
        episode,
        voice: String::new(),
        raw_voice: None,
        balancer: String::new(),
        time: 0.0,
        duration: 0.0,
        percent: 0.0,
        updated_at: now,
    }
}

impl SyncState {
    // читает watching_state из /storage/get; при ошибке или пустом ответе возвращает пустое хранилище
    async fn load_store(&self, base_url: &str) -> Result<WatchingStore, String> {
        let url = format!("{base_url}/storage/get?path={STORAGE_PATH}&uid={SYNC_UID}");
        let body = self
            .client
            .get(&url)
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send()
            .await
            .map_err(|e| {
                i18n::tf(
                    "backend.sync.err_storage_get",
                    &[("err", &tmdb::format_err(&e))],
                )
            })?
            .error_for_status()
            .map_err(|e| {
                i18n::tf(
                    "backend.sync.err_storage_get_http",
                    &[("err", &tmdb::format_err(&e))],
                )
            })?
            .text()
            .await
            .map_err(|e| tmdb::format_err(&e))?;

        let outer: Value = serde_json::from_str(body.trim()).map_err(|e| {
            i18n::tf("backend.sync.err_storage_get_json", &[("err", &e)])
        })?;

        if outer["success"].as_bool() != Some(true) {
            return Ok(WatchingStore::default());
        }

        let Some(data_str) = outer["data"].as_str() else {
            return Ok(WatchingStore::default());
        };
        if data_str.trim().is_empty() {
            return Ok(WatchingStore::default());
        }

        serde_json::from_str::<WatchingStore>(data_str).or_else(|_| Ok(WatchingStore::default()))
    }

    // сохраняет watching_state через /storage/set и проверяет флаг success в ответе
    async fn save_store(&self, base_url: &str, store: &WatchingStore) -> Result<(), String> {
        let url = format!("{base_url}/storage/set?path={STORAGE_PATH}&uid={SYNC_UID}");
        let payload = serde_json::to_string(store).map_err(|e| e.to_string())?;

        let body = self
            .client
            .post(&url)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .body(payload)
            .send()
            .await
            .map_err(|e| {
                i18n::tf(
                    "backend.sync.err_storage_set",
                    &[("err", &tmdb::format_err(&e))],
                )
            })?
            .error_for_status()
            .map_err(|e| {
                i18n::tf(
                    "backend.sync.err_storage_set_http",
                    &[("err", &tmdb::format_err(&e))],
                )
            })?
            .text()
            .await
            .map_err(|e| tmdb::format_err(&e))?;

        let outer: Value = serde_json::from_str(body.trim()).map_err(|e| {
            i18n::tf("backend.sync.err_storage_set_json", &[("err", &e)])
        })?;

        if outer["success"].as_bool() != Some(true) {
            return Err(i18n::tf(
                "backend.sync.err_storage_set_rejected",
                &[("body", &body)],
            ));
        }
        Ok(())
    }

    // загружает таймкоды карточки из /timecode/all; значения-строки с JSON тоже поддерживаются
    async fn fetch_timecodes(
        &self,
        base_url: &str,
        key: &str,
    ) -> Result<HashMap<String, TimecodeEntry>, String> {
        let url = format!(
            "{base_url}/timecode/all?card_id={}&uid={SYNC_UID}",
            percent_encode(key)
        );
        let body = self
            .client
            .get(&url)
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send()
            .await
            .map_err(|e| {
                i18n::tf(
                    "backend.sync.err_timecode_all",
                    &[("err", &tmdb::format_err(&e))],
                )
            })?
            .error_for_status()
            .map_err(|e| {
                i18n::tf(
                    "backend.sync.err_timecode_all_http",
                    &[("err", &tmdb::format_err(&e))],
                )
            })?
            .text()
            .await
            .map_err(|e| tmdb::format_err(&e))?;

        let raw: Value = serde_json::from_str(body.trim()).map_err(|e| {
            i18n::tf("backend.sync.err_timecode_all_json", &[("err", &e)])
        })?;

        let mut out = HashMap::new();
        if let Some(map) = raw.as_object() {
            for (item_id, val) in map {
                let parsed = if let Some(s) = val.as_str() {
                    serde_json::from_str::<TimecodeEntry>(s).ok()
                } else {
                    serde_json::from_value::<TimecodeEntry>(val.clone()).ok()
                };
                if let Some(tc) = parsed {
                    out.insert(item_id.clone(), tc);
                }
            }
        }
        Ok(out)
    }

    // пишет таймкод эпизода через /timecode/add; ошибка записи не должна ломать сохранение прогресса
    async fn save_timecode(
        &self,
        base_url: &str,
        key: &str,
        item_id: &str,
        time: f64,
        duration: f64,
        percent: f64,
    ) -> Result<(), String> {
        let url = format!(
            "{base_url}/timecode/add?card_id={}&uid={SYNC_UID}",
            percent_encode(key)
        );
        let data_json = serde_json::json!({
            "time": time.round(),
            "duration": duration.round(),
            "percent": percent.round(),
        })
        .to_string();

        let form_body = format!(
            "id={}&data={}",
            percent_encode(item_id),
            percent_encode(&data_json)
        );

        self.client
            .post(&url)
            .header(
                reqwest::header::CONTENT_TYPE,
                "application/x-www-form-urlencoded",
            )
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .body(form_body)
            .send()
            .await
            .map_err(|e| {
                i18n::tf(
                    "backend.sync.err_timecode_add",
                    &[("err", &tmdb::format_err(&e))],
                )
            })?
            .error_for_status()
            .map_err(|e| {
                i18n::tf(
                    "backend.sync.err_timecode_add_http",
                    &[("err", &tmdb::format_err(&e))],
                )
            })?;

        Ok(())
    }

    /// возвращает список "Смотрю", отсортированный по времени обновления, для get_watching_list (store.js)
    pub async fn get_watching_list(&self) -> Result<Vec<WatchingItem>, String> {
        let base_url = tmdb::lampac_base_url();
        let store = self.load_store(&base_url).await?;
        Ok(expand_sorted(
            &base_url,
            store.watching,
            |it| &mut it.poster_url,
            |it| it.updated_at,
        ))
    }

    /// возвращает список "Просмотрено", отсортированный по времени просмотра, для get_viewed_list (store.js)
    pub async fn get_viewed_list(&self) -> Result<Vec<ViewedItem>, String> {
        let base_url = tmdb::lampac_base_url();
        let store = self.load_store(&base_url).await?;
        Ok(expand_sorted(
            &base_url,
            store.viewed_items,
            |it| &mut it.poster_url,
            |it| it.viewed_at,
        ))
    }

    /// возвращает список "Потом", отсортированный по времени добавления, для get_later_list (store.js)
    pub async fn get_later_list(&self) -> Result<Vec<LaterItem>, String> {
        let base_url = tmdb::lampac_base_url();
        let store = self.load_store(&base_url).await?;
        Ok(expand_sorted(
            &base_url,
            store.later,
            |it| &mut it.poster_url,
            |it| it.added_at,
        ))
    }

    /// собирает состояние тайтла для title.js: активную позицию, флаги просмотра и отложенного списка, таймкоды
    pub async fn get_title_sync(
        &self,
        media_type: &str,
        id: u64,
    ) -> Result<TitleSyncState, String> {
        let base_url = tmdb::lampac_base_url();
        let key = card_key(media_type, id);

        let store = self.load_store(&base_url).await?;
        let timecodes = self
            .fetch_timecodes(&base_url, &key)
            .await
            .unwrap_or_default();

        Ok(build_title_sync(&base_url, &store, &key, timecodes))
    }

    /// сохраняет прогресс: таймкод, карточку "Смотрю", при завершении переносит в "Просмотрено" или открывает следующую серию
    pub async fn commit_watch_progress(
        &self,
        payload: WatchProgressPayload,
    ) -> Result<TitleSyncState, String> {
        // сериализуем изменения через мьютекс, чтобы параллельные коммиты не перетирали друг друга
        let _guard = self.lock.lock().await;
        let base_url = tmdb::lampac_base_url();
        let key = card_key(&payload.media_type, payload.id);
        let item_id = episode_item_id(&payload.media_type, payload.season, payload.episode);
        let now = now_unix();

        let raw_percent = if payload.completed {
            100.0
        } else if payload.duration > 0.0 {
            ((payload.time / payload.duration) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };

        // ошибка записи таймкода не должна прерывать сохранение карточки в watches
        if payload.duration > 0.0 {
            let _ = self
                .save_timecode(
                    &base_url,
                    &key,
                    &item_id,
                    payload.time,
                    payload.duration,
                    raw_percent,
                )
                .await;
        }

        let mut store = self.load_store(&base_url).await?;
        // любой коммит прогресса означает, что тайтл больше не в "Потом"
        store.later.remove(&key);

        let new_slot = PlaybackSlot {
            season: payload.season,
            episode: payload.episode,
            voice: payload.voice.clone(),
            raw_voice: payload.raw_voice.filter(|s| !s.trim().is_empty()),
            balancer: payload.balancer.clone(),
            time: payload.time,
            duration: payload.duration,
            percent: raw_percent,
            updated_at: now,
        };

        let rel_poster = strip_base_url(&base_url, payload.poster_url);

        let mut item = match store.watching.remove(&key) {
            Some(mut existing) => {
                existing.title = payload.title;
                existing.original_title = payload.original_title;
                existing.year = payload.year.or(existing.year);
                existing.poster_url = rel_poster.or(existing.poster_url);
                existing.total_seasons = payload.total_seasons.or(existing.total_seasons);
                existing.status = payload.status.or(existing.status);

                // если сменилась озвучка, балансер или исходное имя озвучки, прежнюю позицию сохраняем в previous
                let same_raw = match (&existing.active.raw_voice, &new_slot.raw_voice) {
                    (Some(a), Some(b)) => a.to_lowercase() == b.to_lowercase(),
                    _ => true,
                };
                let source_changed = existing.active.voice.to_lowercase()
                    != new_slot.voice.to_lowercase()
                    || existing.active.balancer.to_lowercase() != new_slot.balancer.to_lowercase()
                    || !same_raw;
                if source_changed {
                    existing.previous = Some(existing.active);
                }

                existing.active = new_slot;
                existing.updated_at = now;
                existing
            }
            None => WatchingItem {
                id: payload.id,
                media_type: payload.media_type.clone(),
                title: payload.title,
                original_title: payload.original_title,
                year: payload.year,
                poster_url: rel_poster,
                total_seasons: payload.total_seasons,
                status: payload.status,
                active: new_slot,
                previous: None,
                preferred_voices: Vec::new(),
                preferred_balancers: Vec::new(),
                updated_at: now,
            },
        };

        // помним последние озвучки и балансеры, чтобы фронтенд предзаполнял фильтры
        push_preferred(&mut item.preferred_voices, &payload.voice, 6);
        push_preferred(&mut item.preferred_balancers, &payload.balancer, 6);

        if payload.completed {
            if payload.media_type == "movie" {
                store.viewed.insert(key.clone());
                store
                    .viewed_items
                    .insert(key.clone(), viewed_from_watching(&item, now));
            } else {
                let season = payload.season.unwrap_or(1);
                let episode = payload.episode.unwrap_or(1);
                let is_last_ep = payload
                    .max_episode_in_season
                    .map(|max_ep| episode >= max_ep)
                    .unwrap_or(false);
                let is_last_season = item.total_seasons.map(|ts| season >= ts).unwrap_or(false);

                if is_last_ep && is_last_season {
                    // завершенный сериал считаем просмотренным, а продолжающийся не трогаем
                    let ended = matches!(item.status.as_deref(), Some("Ended") | Some("Canceled"));
                    if ended {
                        store.viewed.insert(key.clone());
                        store
                            .viewed_items
                            .insert(key.clone(), viewed_from_watching(&item, now));
                    }
                } else {
                    // переходим на следующую серию или открываем следующий сезон с нулевой позиции
                    let (next_s, next_e) = if is_last_ep && !is_last_season {
                        (season + 1, 1)
                    } else {
                        (season, episode + 1)
                    };
                    item.active.season = Some(next_s);
                    item.active.episode = Some(next_e);
                    item.active.time = 0.0;
                    item.active.duration = 0.0;
                    item.active.percent = 0.0;
                    item.active.updated_at = now;
                    item.updated_at = now;
                    store.viewed.remove(&key);
                    store.viewed_items.remove(&key);
                    store.watching.insert(key.clone(), item);
                }
            }
        } else {
            store.viewed.remove(&key);
            store.viewed_items.remove(&key);
            store.watching.insert(key.clone(), item);
        }

        self.save_store(&base_url, &store).await?;

        let timecodes = self
            .fetch_timecodes(&base_url, &key)
            .await
            .unwrap_or_default();

        Ok(build_title_sync(&base_url, &store, &key, timecodes))
    }

    /// помечает тайтл просмотренным: переносит карточку из "Смотрю" в "Просмотрено" и дополняет пустые поля
    pub async fn mark_viewed(&self, payload: TitleMetaPayload) -> Result<(), String> {
        let _guard = self.lock.lock().await;
        let base_url = tmdb::lampac_base_url();
        let key = card_key(&payload.media_type, payload.id);
        let now = now_unix();

        let mut store = self.load_store(&base_url).await?;
        let existing = store.watching.remove(&key);
        let carried = existing.as_ref().map(|w| viewed_from_watching(w, now));

        // пустые поля берем из существующей карточки "Смотрю", чтобы не потерять метаданные
        let title = if !payload.title.trim().is_empty() {
            payload.title
        } else {
            existing
                .as_ref()
                .map(|w| w.title.clone())
                .unwrap_or_else(|| format!("#{}", payload.id))
        };

        let original_title = if !payload.original_title.trim().is_empty() {
            payload.original_title
        } else {
            existing
                .as_ref()
                .map(|w| w.original_title.clone())
                .unwrap_or_else(|| title.clone())
        };

        let year = payload
            .year
            .or_else(|| existing.as_ref().and_then(|w| w.year.clone()));
        let poster_url = strip_base_url(&base_url, payload.poster_url)
            .or_else(|| existing.as_ref().and_then(|w| w.poster_url.clone()));

        // явный перенос в "Просмотрено" исключает тайтл из "Потом"
        store.later.remove(&key);
        store.viewed.insert(key.clone());
        store.viewed_items.insert(
            key,
            ViewedItem {
                id: payload.id,
                media_type: payload.media_type,
                title,
                original_title,
                year,
                poster_url,
                viewed_at: now,
                active: carried.as_ref().and_then(|v| v.active.clone()),
                total_seasons: carried.as_ref().and_then(|v| v.total_seasons),
                status: carried.and_then(|v| v.status),
            },
        );
        self.save_store(&base_url, &store).await
    }

    /// добавляет тайтл в список "Потом" и убирает его из остальных списков (add_to_later в lib.rs)
    pub async fn add_later(&self, payload: TitleMetaPayload) -> Result<(), String> {
        let _guard = self.lock.lock().await;
        let base_url = tmdb::lampac_base_url();
        let key = card_key(&payload.media_type, payload.id);
        let now = now_unix();

        let mut store = self.load_store(&base_url).await?;
        // списки взаимоисключающие: перенос из "Просмотрено" и "Смотрю" в "Потом"
        store.viewed.remove(&key);
        store.viewed_items.remove(&key);
        store.watching.remove(&key);

        let title = if !payload.title.trim().is_empty() {
            payload.title
        } else {
            format!("#{}", payload.id)
        };
        let original_title = if !payload.original_title.trim().is_empty() {
            payload.original_title
        } else {
            title.clone()
        };

        store.later.insert(
            key,
            LaterItem {
                id: payload.id,
                media_type: payload.media_type,
                title,
                original_title,
                year: payload.year,
                poster_url: strip_base_url(&base_url, payload.poster_url),
                added_at: now,
            },
        );
        self.save_store(&base_url, &store).await
    }

    /// удаляет тайтл из списка "Потом" (remove_from_later в lib.rs)
    pub async fn remove_later(&self, media_type: &str, id: u64) -> Result<(), String> {
        self.remove_entry(media_type, id, |store, key| {
            store.later.remove(key);
        })
        .await
    }

    /// возвращает тайтл из "Просмотрено" в "Смотрю" с сохраненным активным слотом (return_to_watching в lib.rs)
    pub async fn return_to_watching(&self, media_type: &str, id: u64) -> Result<(), String> {
        let _guard = self.lock.lock().await;
        let base_url = tmdb::lampac_base_url();
        let key = card_key(media_type, id);
        let now = now_unix();

        let mut store = self.load_store(&base_url).await?;
        let viewed = store
            .viewed_items
            .remove(&key)
            .ok_or_else(|| i18n::t("backend.sync.err_not_found_in_viewed"))?;
        store.viewed.remove(&key);
        store.later.remove(&key);

        let active = viewed
            .active
            .unwrap_or_else(|| default_playback_slot(&viewed.media_type, now));

        let item = WatchingItem {
            id: viewed.id,
            media_type: viewed.media_type,
            title: viewed.title,
            original_title: viewed.original_title,
            year: viewed.year,
            poster_url: viewed.poster_url,
            total_seasons: viewed.total_seasons,
            status: viewed.status,
            active,
            previous: None,
            preferred_voices: Vec::new(),
            preferred_balancers: Vec::new(),
            updated_at: now,
        };
        store.watching.insert(key, item);
        self.save_store(&base_url, &store).await
    }

    /// удаляет тайтл из списка "Смотрю" (remove_from_watching в lib.rs)
    pub async fn remove_watching(&self, media_type: &str, id: u64) -> Result<(), String> {
        self.remove_entry(media_type, id, |store, key| {
            store.watching.remove(key);
        })
        .await
    }

    /// удаляет тайтл из списка "Просмотрено" (remove_from_viewed в lib.rs)
    pub async fn remove_viewed(&self, media_type: &str, id: u64) -> Result<(), String> {
        self.remove_entry(media_type, id, |store, key| {
            store.viewed.remove(key);
            store.viewed_items.remove(key);
        })
        .await
    }

    // общая загрузка, изменение и сохранение watching_state для удаления тайтла из списка
    async fn remove_entry<F>(&self, media_type: &str, id: u64, remove: F) -> Result<(), String>
    where
        F: FnOnce(&mut WatchingStore, &str),
    {
        let _guard = self.lock.lock().await;
        let base_url = tmdb::lampac_base_url();
        let key = card_key(media_type, id);

        let mut store = self.load_store(&base_url).await?;
        remove(&mut store, &key);
        self.save_store(&base_url, &store).await
    }
}
