// SQLite-хранилище истории распознанных треков и настроек Shazam:
// файл shazam.db лежит в корневом каталоге данных Pluck строго вне data/ Lampac

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::functions::FunctionFlags;
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::{i18n, runtime};

const META_USE_PROXY: &str = "use_proxy";

/// запись распознанного трека из таблицы shazam_tracks
#[derive(Debug, Clone, Serialize)]
pub struct ShazamTrack {
    pub shazam_key: String,
    pub isrc: Option<String>,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub year: Option<String>,
    pub cover_url: Option<String>,
    pub shazam_url: Option<String>,
    pub recognized_at: i64,
}

/// входные данные трека для сохранения в shazam.db
#[derive(Debug, Clone)]
pub struct TrackUpsert {
    pub shazam_key: String,
    pub isrc: Option<String>,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub year: Option<String>,
    pub cover_url: Option<String>,
    pub shazam_url: Option<String>,
}

/// ответ shazam_list_tracks с пагинацией и общим количеством записей
#[derive(Debug, Clone, Serialize)]
pub struct ShazamTrackPage {
    pub items: Vec<ShazamTrack>,
    pub total: u64,
}

/// статистика хранилища shazam.db
#[derive(Debug, Clone)]
pub struct ShazamDbStats {
    pub track_count: u64,
    pub db_size_bytes: u64,
}

/// путь к shazam.db в каталоге data/ (вне data/database и data/cache Lampac)
pub fn db_path() -> Result<PathBuf, String> {
    Ok(runtime::data_dir()?.join("shazam.db"))
}

// текущая отметка времени в миллисекундах Unix
fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// открывает соединение, включает WAL, инициализирует схему и регистрирует Unicode-поиск
fn open_conn() -> Result<Connection, String> {
    let path = db_path()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| i18n::tf("backend.shazam.err_db_open", &[("err", &e)]))?;
    }
    let conn = Connection::open(&path)
        .map_err(|e| i18n::tf("backend.shazam.err_db_open", &[("err", &e)]))?;

    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| i18n::tf("backend.shazam.err_db_init", &[("err", &e)]))?;

    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         CREATE TABLE IF NOT EXISTS shazam_tracks (
             shazam_key TEXT PRIMARY KEY,
             isrc TEXT,
             title TEXT NOT NULL,
             artist TEXT NOT NULL,
             album TEXT,
             year TEXT,
             cover_url TEXT,
             shazam_url TEXT,
             recognized_at INTEGER NOT NULL
         );
         CREATE INDEX IF NOT EXISTS idx_shazam_tracks_recent
             ON shazam_tracks (recognized_at DESC);
         CREATE TABLE IF NOT EXISTS shazam_meta (
             key TEXT PRIMARY KEY,
             value TEXT NOT NULL
         );",
    )
    .map_err(|e| i18n::tf("backend.shazam.err_db_init", &[("err", &e)]))?;

    // встроенный LIKE в SQLite регистронезависим только для ASCII, поэтому добавляем Unicode-функцию
    conn.create_scalar_function(
        "pluck_contains",
        2,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let haystack = ctx.get::<String>(0)?;
            let needle = ctx.get::<String>(1)?;
            Ok(haystack.to_lowercase().contains(&needle.to_lowercase()))
        },
    )
    .map_err(|e| i18n::tf("backend.shazam.err_db_init", &[("err", &e)]))?;

    Ok(conn)
}

// собирает структуру ShazamTrack из строки выборки
fn map_track_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ShazamTrack> {
    Ok(ShazamTrack {
        shazam_key: row.get(0)?,
        isrc: row.get(1)?,
        title: row.get(2)?,
        artist: row.get(3)?,
        album: row.get(4)?,
        year: row.get(5)?,
        cover_url: row.get(6)?,
        shazam_url: row.get(7)?,
        recognized_at: row.get(8)?,
    })
}

/// сохраняет или обновляет трек с подъемом в начало списка; возвращает запись и флаг повторного попадания
pub fn upsert_track(input: TrackUpsert) -> Result<(ShazamTrack, bool), String> {
    let mut conn = open_conn()?;
    let recognized_at = now_millis();

    let tx = conn
        .transaction()
        .map_err(|e| i18n::tf("backend.shazam.err_db_write", &[("err", &e)]))?;

    let already_existed: bool = tx
        .query_row(
            "SELECT 1 FROM shazam_tracks WHERE shazam_key = ?1",
            params![&input.shazam_key],
            |_| Ok(()),
        )
        .optional()
        .map_err(|e| i18n::tf("backend.shazam.err_db_read", &[("err", &e)]))?
        .is_some();

    tx.execute(
        "INSERT INTO shazam_tracks (
             shazam_key, isrc, title, artist, album, year, cover_url, shazam_url, recognized_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(shazam_key) DO UPDATE SET
             isrc = COALESCE(excluded.isrc, shazam_tracks.isrc),
             title = excluded.title,
             artist = excluded.artist,
             album = COALESCE(excluded.album, shazam_tracks.album),
             year = COALESCE(excluded.year, shazam_tracks.year),
             cover_url = COALESCE(excluded.cover_url, shazam_tracks.cover_url),
             shazam_url = COALESCE(excluded.shazam_url, shazam_tracks.shazam_url),
             recognized_at = excluded.recognized_at",
        params![
            &input.shazam_key,
            &input.isrc,
            &input.title,
            &input.artist,
            &input.album,
            &input.year,
            &input.cover_url,
            &input.shazam_url,
            recognized_at,
        ],
    )
    .map_err(|e| i18n::tf("backend.shazam.err_db_write", &[("err", &e)]))?;

    let saved = tx
        .query_row(
            "SELECT shazam_key, isrc, title, artist, album, year, cover_url, shazam_url, recognized_at
             FROM shazam_tracks WHERE shazam_key = ?1",
            params![&input.shazam_key],
            map_track_row,
        )
        .map_err(|e| i18n::tf("backend.shazam.err_db_read", &[("err", &e)]))?;

    tx.commit()
        .map_err(|e| i18n::tf("backend.shazam.err_db_write", &[("err", &e)]))?;

    Ok((saved, already_existed))
}

/// возвращает страницу треков, отсортированных по свежести, с регистронезависимым поиском по title и artist
pub fn list_tracks(
    query: Option<&str>,
    limit: u32,
    offset: u32,
) -> Result<ShazamTrackPage, String> {
    let conn = open_conn()?;
    let limit = i64::from(limit.clamp(1, 200));
    let offset = i64::from(offset);
    let trimmed = query.map(str::trim).unwrap_or("");

    if trimmed.is_empty() {
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM shazam_tracks", [], |r| r.get(0))
            .map_err(|e| i18n::tf("backend.shazam.err_db_read", &[("err", &e)]))?;

        let mut stmt = conn
            .prepare(
                "SELECT shazam_key, isrc, title, artist, album, year, cover_url, shazam_url, recognized_at
                 FROM shazam_tracks
                 ORDER BY recognized_at DESC
                 LIMIT ?1 OFFSET ?2",
            )
            .map_err(|e| i18n::tf("backend.shazam.err_db_read", &[("err", &e)]))?;

        let rows = stmt
            .query_map(params![limit, offset], map_track_row)
            .map_err(|e| i18n::tf("backend.shazam.err_db_read", &[("err", &e)]))?;

        let mut items = Vec::new();
        for row in rows {
            items.push(row.map_err(|e| i18n::tf("backend.shazam.err_db_read", &[("err", &e)]))?);
        }

        return Ok(ShazamTrackPage {
            items,
            total: total.max(0) as u64,
        });
    }

    let total: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM shazam_tracks
             WHERE pluck_contains(title, ?1) OR pluck_contains(artist, ?1)",
            params![trimmed],
            |r| r.get(0),
        )
        .map_err(|e| i18n::tf("backend.shazam.err_db_read", &[("err", &e)]))?;

    let mut stmt = conn
        .prepare(
            "SELECT shazam_key, isrc, title, artist, album, year, cover_url, shazam_url, recognized_at
             FROM shazam_tracks
             WHERE pluck_contains(title, ?1) OR pluck_contains(artist, ?1)
             ORDER BY recognized_at DESC
             LIMIT ?2 OFFSET ?3",
        )
        .map_err(|e| i18n::tf("backend.shazam.err_db_read", &[("err", &e)]))?;

    let rows = stmt
        .query_map(params![trimmed, limit, offset], map_track_row)
        .map_err(|e| i18n::tf("backend.shazam.err_db_read", &[("err", &e)]))?;

    let mut items = Vec::new();
    for row in rows {
        items.push(row.map_err(|e| i18n::tf("backend.shazam.err_db_read", &[("err", &e)]))?);
    }

    Ok(ShazamTrackPage {
        items,
        total: total.max(0) as u64,
    })
}

/// удаляет один трек по shazam_key; возвращает true, если запись существовала
pub fn delete_track(shazam_key: &str) -> Result<bool, String> {
    let conn = open_conn()?;
    let affected = conn
        .execute(
            "DELETE FROM shazam_tracks WHERE shazam_key = ?1",
            params![shazam_key],
        )
        .map_err(|e| i18n::tf("backend.shazam.err_db_write", &[("err", &e)]))?;
    Ok(affected > 0)
}

/// полностью очищает историю распознанных треков и сжимает файл БД
pub fn clear_history() -> Result<u64, String> {
    let conn = open_conn()?;
    let deleted = conn
        .execute("DELETE FROM shazam_tracks", [])
        .map_err(|e| i18n::tf("backend.shazam.err_db_write", &[("err", &e)]))?;
    // сжимаем файл БД и усекаем WAL, чтобы размер на диске обновился сразу
    let _ = conn.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);");
    Ok(deleted as u64)
}

/// читает флаг использования прокси для Shazam (по умолчанию false)
pub fn get_use_proxy() -> Result<bool, String> {
    let conn = open_conn()?;
    let val: Option<String> = conn
        .query_row(
            "SELECT value FROM shazam_meta WHERE key = ?1",
            params![META_USE_PROXY],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| i18n::tf("backend.shazam.err_db_read", &[("err", &e)]))?;
    Ok(matches!(val.as_deref(), Some("true" | "1")))
}

/// сохраняет флаг использования прокси из init.conf для запросов к Shazam
pub fn set_use_proxy(use_proxy: bool) -> Result<(), String> {
    let conn = open_conn()?;
    let raw = if use_proxy { "true" } else { "false" };
    conn.execute(
        "INSERT INTO shazam_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![META_USE_PROXY, raw],
    )
    .map_err(|e| i18n::tf("backend.shazam.err_db_write", &[("err", &e)]))?;
    Ok(())
}

/// возвращает число треков и суммарный размер файлов shazam.db (включая WAL) на диске
pub fn get_stats() -> Result<ShazamDbStats, String> {
    let conn = open_conn()?;
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM shazam_tracks", [], |r| r.get(0))
        .map_err(|e| i18n::tf("backend.shazam.err_db_read", &[("err", &e)]))?;
    drop(conn);

    let path = db_path()?;
    let mut size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    for suffix in ["-wal", "-shm"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        let sidecar_path = PathBuf::from(sidecar);
        if let Ok(meta) = std::fs::metadata(sidecar_path) {
            size += meta.len();
        }
    }

    Ok(ShazamDbStats {
        track_count: count.max(0) as u64,
        db_size_bytes: size,
    })
}
