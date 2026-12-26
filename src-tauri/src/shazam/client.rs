// HTTP-клиент к публичному API Shazam (amp.shazam.com/discovery/v5):
// всегда игнорирует системный прокси и переменные окружения, а прокси из init.conf
// применяет строго при включенной настройке use_proxy с фолбэком socks5h -> http

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use uuid::Uuid;

use crate::i18n;
use crate::shazam::db::TrackUpsert;
use crate::shazam::fingerprint::AudioSignature;

const SHAZAM_API_BASE: &str = "https://amp.shazam.com/discovery/v5/en/US/android/-/tag";
const SHAZAM_USER_AGENT: &str =
    "Dalvik/2.1.0 (Linux; U; Android 13; Pixel 7 Build/TQ3A.230901.001)";
const REQUEST_TIMEOUT_SECS: u64 = 12;

/// результат одного обращения к API Shazam
#[derive(Debug, Clone)]
pub enum ShazamApiResult {
    Matched(TrackUpsert),
    NoMatch,
}

// строит изолированный клиент Shazam без системного прокси и без чтения env-переменных
fn build_shazam_client(proxy_url: Option<&str>) -> Result<reqwest::Client, String> {
    let mut builder = reqwest::Client::builder()
        .no_proxy()
        .user_agent(SHAZAM_USER_AGENT)
        .timeout(Duration::from_secs(REQUEST_TIMEOUT_SECS));

    if let Some(raw) = proxy_url {
        let proxy = reqwest::Proxy::all(raw)
            .map_err(|e| i18n::tf("backend.shazam.err_proxy_invalid", &[("err", &e)]))?;
        builder = builder.proxy(proxy);
    }

    builder
        .build()
        .map_err(|e| i18n::tf("backend.shazam.err_http_client", &[("err", &e)]))
}

// формирует список кандидатов прокси для одного элемента proxy.list:
// socks5:// приводится к socks5h:// (резолв DNS на стороне прокси) с фолбэком на http:// для mixed-прокси
fn expand_proxy_candidates(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = trimmed.get(9..).filter(|_| lower.starts_with("socks5://")) {
        return vec![format!("socks5h://{rest}"), format!("http://{rest}")];
    }
    if let Some(rest) = trimmed
        .get(10..)
        .filter(|_| lower.starts_with("socks5h://"))
    {
        return vec![format!("socks5h://{rest}"), format!("http://{rest}")];
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return vec![trimmed.to_string()];
    }

    // адрес без схемы пробуем как socks5h и затем как http
    vec![format!("socks5h://{trimmed}"), format!("http://{trimmed}")]
}

// текущее время Unix в миллисекундах для тела запроса Shazam
fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// выполняет одиночный POST-запрос на discovery/v5 конкретным клиентом
async fn post_signature(
    client: &reqwest::Client,
    sig: &AudioSignature,
) -> Result<Value, reqwest::Error> {
    let uuid1 = Uuid::new_v4().to_string().to_uppercase();
    let uuid2 = Uuid::new_v4().to_string().to_uppercase();
    let url = format!(
        "{SHAZAM_API_BASE}/{uuid1}/{uuid2}?sync=true&webv3=true&sampling=true&connected=&shazamapiversion=v3&sharehub=true&video=v3"
    );

    let ts = now_millis();
    let body = json!({
        "geolocation": {
            "altitude": 300,
            "latitude": 45,
            "longitude": 2
        },
        "signature": {
            "samplems": sig.sample_ms,
            "timestamp": ts,
            "uri": sig.uri
        },
        "timestamp": ts,
        "timezone": "Europe/Moscow"
    });
    let payload = body.to_string();

    let resp = client
        .post(&url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .header(reqwest::header::ACCEPT, "application/json")
        .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
        .header("Content-Language", "en_US")
        .body(payload)
        .send()
        .await?
        .error_for_status()?;

    let text = resp.text().await?;
    Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
}

// извлекает строковое поле метаданных из секции SONG ответа Shazam (Album, Released)
fn extract_song_metadata(track: &Value, meta_title: &str) -> Option<String> {
    let sections = track.get("sections")?.as_array()?;
    for section in sections {
        let is_song = section
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|t| t.eq_ignore_ascii_case("SONG"));
        if !is_song {
            continue;
        }
        let Some(meta_list) = section.get("metadata").and_then(Value::as_array) else {
            continue;
        };
        for item in meta_list {
            let matches_title = item
                .get("title")
                .and_then(Value::as_str)
                .is_some_and(|t| t.eq_ignore_ascii_case(meta_title));
            if matches_title {
                if let Some(val) = item
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

// достает четырехзначный год из строки метаданных Released
fn normalize_year(raw: Option<String>) -> Option<String> {
    let text = raw?;
    let bytes = text.as_bytes();
    for win in bytes.windows(4) {
        if win.iter().all(u8::is_ascii_digit) {
            if let Ok(year) = std::str::from_utf8(win) {
                return Some(year.to_string());
            }
        }
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

// проверяет, что URL указывает именно на веб-страницу shazam.com, иначе строит канонический URL по key
fn resolve_shazam_web_url(track: &Value, shazam_key: &str) -> Option<String> {
    if let Some(raw) = track
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Ok(parsed) = url::Url::parse(raw) {
            if parsed.scheme() == "https"
                && parsed
                    .host_str()
                    .is_some_and(|h| h == "shazam.com" || h.ends_with(".shazam.com"))
            {
                return Some(raw.to_string());
            }
        }
    }

    if !shazam_key.is_empty() {
        Some(format!("https://www.shazam.com/track/{shazam_key}"))
    } else {
        None
    }
}

// разбирает JSON-ответ Shazam discovery/v5 в структуру TrackUpsert
fn parse_shazam_response(json: &Value) -> ShazamApiResult {
    let Some(track) = json.get("track").filter(|v| v.is_object()) else {
        return ShazamApiResult::NoMatch;
    };

    let shazam_key = track
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let title = track
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let (Some(shazam_key), Some(title)) = (shazam_key, title) else {
        return ShazamApiResult::NoMatch;
    };

    let artist = track
        .get("subtitle")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown")
        .to_string();

    let isrc = track
        .get("isrc")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let album = extract_song_metadata(track, "Album");
    let year = normalize_year(extract_song_metadata(track, "Released"));

    let cover_url = track
        .get("images")
        .and_then(|imgs| {
            imgs.get("coverarthq")
                .or_else(|| imgs.get("coverart"))
                .or_else(|| imgs.get("background"))
        })
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| s.starts_with("https://") || s.starts_with("http://"))
        .map(str::to_string);

    let shazam_url = resolve_shazam_web_url(track, &shazam_key);

    ShazamApiResult::Matched(TrackUpsert {
        shazam_key,
        isrc,
        title,
        artist,
        album,
        year,
        cover_url,
        shazam_url,
    })
}

/// отправляет сигнатуру в Shazam API напрямую или через первый рабочий прокси из init.conf
pub async fn recognize_signature(
    sig: &AudioSignature,
    use_proxy: bool,
    proxy_list: &[String],
    cancel: &AtomicBool,
) -> Result<ShazamApiResult, String> {
    if cancel.load(Ordering::Acquire) {
        return Err(i18n::t("backend.shazam.err_cancelled"));
    }

    if !use_proxy {
        let client = build_shazam_client(None)?;
        let json = post_signature(&client, sig)
            .await
            .map_err(|e| i18n::tf("backend.shazam.err_api_request", &[("err", &e)]))?;
        return Ok(parse_shazam_response(&json));
    }

    if proxy_list.is_empty() {
        return Err(i18n::t("backend.shazam.err_proxy_list_empty"));
    }

    let mut last_err: Option<String> = None;

    // перебираем все адреса proxy.list и схемы (socks5h -> http) до первого успешного ответа
    for entry in proxy_list {
        for candidate in expand_proxy_candidates(entry) {
            if cancel.load(Ordering::Acquire) {
                return Err(i18n::t("backend.shazam.err_cancelled"));
            }

            let client = match build_shazam_client(Some(&candidate)) {
                Ok(c) => c,
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            };

            match post_signature(&client, sig).await {
                Ok(json) => return Ok(parse_shazam_response(&json)),
                Err(err) => {
                    // если сервер Shazam ответил HTTP-статусом, прокси отработал, дальше перебирать нет смысла
                    if err.status().is_some() {
                        return Err(i18n::tf("backend.shazam.err_api_request", &[("err", &err)]));
                    }
                    last_err = Some(err.to_string());
                }
            }
        }
    }

    let err_text = last_err.unwrap_or_else(|| "unknown".to_string());
    Err(i18n::tf(
        "backend.shazam.err_proxy_all_failed",
        &[("err", &err_text)],
    ))
}
