// агрегатор видеоисточников Lampac: получает список балансеров (/lite/events), опрашивает их параллельно,
// нормализует названия озвучек по configs/voices.toml, разрешает выбранный поток и конвертирует субтитры в WebVTT

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Duration;

use crate::{i18n, runtime, tmdb};

const BROWSER_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
// встроенный шаблон правил озвучек на случай, если configs/voices.toml не найден рядом с приложением
const DEFAULT_VOICES_TOML: &str = include_str!("../../configs/voices.toml");

/// параметры запроса get_video_sources от фронтенда (video-tab.js, player.js)
#[derive(Debug, Deserialize)]
pub struct VideoQuery {
    pub id: u64,
    pub media_type: String,
    pub imdb_id: Option<String>,
    pub title: String,
    pub original_title: String,
    pub original_language: Option<String>,
    pub year: Option<String>,
    pub season: Option<u32>,
    #[serde(default)]
    pub season_year: Option<String>,
    #[serde(default)]
    pub known_seasons: Vec<u32>,
}

/// вариант качества с меткой и абсолютной ссылкой
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QualityOption {
    pub label: String,
    pub url: String,
}

/// дорожка субтитров с меткой и абсолютной ссылкой
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubtitleOption {
    pub label: String,
    pub url: String,
}

/// конкретный источник видео от балансера: озвучка, качество, метод и ссылка
#[derive(Debug, Clone, Serialize)]
pub struct VideoSource {
    pub balancer: String,
    pub voice: String,
    pub raw_voice: String,
    pub quality: String,
    pub method: String, // метод: "play", "call" или "voice" (link нормализуется в voice)
    pub url: String,
    pub qualities: Vec<QualityOption>,
    pub subtitles: Vec<SubtitleOption>,
    pub subtitles_call: Option<String>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
}

/// ответ get_video_sources: озвучки, источники, сезоны, серии и число проверенных балансеров
#[derive(Debug, Clone, Serialize)]
pub struct VideoFeed {
    pub voices: Vec<String>,
    pub sources: Vec<VideoSource>,
    pub seasons: Vec<u32>,
    pub active_season: Option<u32>,
    pub episodes: Vec<u32>,
    pub balancers_checked: usize,
}

/// результат probe_stream: итоговый URL, признак HLS, статус и Content-Type
#[derive(Debug, Clone, Serialize)]
pub struct StreamProbe {
    pub url: String,
    pub is_hls: bool,
    pub status: Option<u16>,
    pub content_type: Option<String>,
}

/// результат resolve_video_stream: поток, его тип, качества и субтитры
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedStream {
    pub url: String,
    pub is_hls: bool,
    pub status: Option<u16>,
    pub content_type: Option<String>,
    pub qualities: Vec<QualityOption>,
    pub subtitles: Vec<SubtitleOption>,
}

// запись балансера из /lite/events: отображаемое имя и URL запроса
#[derive(Debug, Clone)]
struct BalancerEntry {
    name: String,
    url: String,
}

// правила нормализации озвучек из configs/voices.toml (шум, категории, студии, группы балансеров)
#[derive(Debug, Default, Deserialize)]
struct VoicesConfig {
    #[serde(default)]
    noise_tokens: Vec<String>,
    #[serde(default)]
    strip_words: Vec<String>,
    #[serde(default)]
    balancers: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    categories: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    studios: BTreeMap<String, Vec<String>>,
}

// ищет configs/voices.toml рядом с приложением или в рабочей директории; при неудаче берет встроенный шаблон
fn load_voices_config() -> VoicesConfig {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(cfg_dir) = runtime::config_dir() {
        if let Some(root) = cfg_dir.parent() {
            candidates.push(root.join("configs").join("voices.toml"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("configs").join("voices.toml"));
        if let Some(parent) = cwd.parent() {
            candidates.push(parent.join("configs").join("voices.toml"));
        }
    }

    for path in candidates {
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(parsed) = toml::from_str::<VoicesConfig>(&text) {
                return parsed;
            }
        }
    }

    toml::from_str::<VoicesConfig>(DEFAULT_VOICES_TOML).unwrap_or_default()
}

// клиент для обращения к локальному Lampac без прокси, чтобы прокси не перехватил localhost
fn build_local_client(timeout_secs: u64) -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(BROWSER_UA)
        .no_proxy()
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .expect("failed to build video reqwest client")
}

// клиент для внешних URL из балансеров с обычной настройкой прокси
fn build_general_client(timeout_secs: u64) -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(BROWSER_UA)
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .expect("failed to build general reqwest client")
}

// приводит относительные ссылки балансеров к абсолютным от base_url, поддержка // и /
fn normalize_url(base_url: &str, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if trimmed.starts_with("//") {
        format!("https:{trimmed}")
    } else if trimmed.starts_with('/') {
        format!("{base_url}{trimmed}")
    } else {
        format!("{base_url}/{trimmed}")
    }
}

// добавляет rjson=true к URL, чтобы Lampac вернул готовый JSON вместо HTML-страницы
fn ensure_rjson(url: &str) -> String {
    if url.contains("rjson=") {
        url.to_string()
    } else if url.contains('?') {
        format!("{url}&rjson=true")
    } else {
        format!("{url}?rjson=true")
    }
}

// percent-кодирование параметров без внешних зависимостей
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

// добавляет query-параметры к URL с корректным разделителем ? или &
fn append_query_params(url: &str, query: &[(&str, String)]) -> String {
    if query.is_empty() {
        return url.to_string();
    }
    let mut out = url.to_string();
    let mut sep = if out.contains('?') { '&' } else { '?' };
    for (k, v) in query {
        out.push(sep);
        sep = '&';
        out.push_str(&percent_encode(k));
        out.push('=');
        out.push_str(&percent_encode(v));
    }
    out
}

// читает u32 из JSON-числа или строки (Lampac иногда отдает числа строками)
fn json_u32(val: &Value) -> Option<u32> {
    val.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .or_else(|| val.as_str().and_then(|s| s.trim().parse::<u32>().ok()))
}

// извлекает первое число из строки, например номер серии из названия
fn first_number_in_str(s: &str) -> Option<u32> {
    let digits: String = s
        .chars()
        .skip_while(|c| !c.is_ascii_digit())
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

// числовой ранг качества для сортировки: 4K/2160, 2K/1440, 1080, 720 и ниже
fn quality_rank(label: &str) -> u32 {
    let lower = label.to_lowercase();
    if lower.contains("2160") || lower.contains("4k") || lower.contains("uhd") {
        2160
    } else if lower.contains("1440") || lower.contains("2k") {
        1440
    } else if lower.contains("1080") || lower.contains("fhd") {
        1080
    } else if lower.contains("720") || lower.contains("hd") {
        720
    } else if lower.contains("480") {
        480
    } else if lower.contains("360") {
        360
    } else {
        first_number_in_str(&lower).unwrap_or(0)
    }
}

// определяет токен разрешения вроде 1080p или 720p
fn is_resolution_token(low: &str) -> bool {
    low.ends_with('p') && low.len() >= 3 && low[..low.len() - 1].chars().all(|c| c.is_ascii_digit())
}

// ключ группировки озвучек: только буквы и цифры в нижнем регистре
fn voice_group_key(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

// разбивает строку на токены из букв и цифр в нижнем регистре
fn tokenize_alnum(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    for ch in input.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                cur.push(lc);
            }
        } else if !cur.is_empty() {
            tokens.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

// ищет группу балансеров из voices.toml по имени, ключу без разделителей или вхождению токена
fn match_balancer_group(balancer_name: &str, cfg: &VoicesConfig) -> Option<String> {
    let bal_trim = balancer_name.trim();
    if bal_trim.is_empty() {
        return None;
    }

    let bal_low = bal_trim.to_lowercase();
    let bal_key = voice_group_key(bal_trim);
    let bal_tokens = tokenize_alnum(bal_trim);

    for (group_name, aliases) in &cfg.balancers {
        for alias in aliases {
            let a_trim = alias.trim();
            if a_trim.is_empty() {
                continue;
            }
            let a_low = a_trim.to_lowercase();
            let a_key = voice_group_key(a_trim);
            let a_tokens = tokenize_alnum(a_trim);

            let matched = bal_low == a_low
                || (!a_key.is_empty() && bal_key == a_key)
                || (a_tokens.len() == 1 && bal_tokens.iter().any(|t| t == &a_tokens[0]))
                || (a_tokens.len() > 1
                    && (bal_low.contains(&a_low)
                        || (!a_key.is_empty() && bal_key.contains(&a_key))));

            if matched {
                return Some(group_name.clone());
            }
        }
    }

    None
}

// нормализация названия озвучки:
// 1) подбирает группу по имени балансера из configs/voices.toml;
// 2) ищет явные синонимы студий в configs/voices.toml;
// 3) отделяет имя студии от типа перевода ("Дубляж (Пифагор)" -> "Пифагор");
// 4) если студии нет, сводит к базовой категории ("Дубляж", "Оригинал + Субтитры", "Многоголосый" и т.п.)
fn canonical_voice(balancer_name: &str, raw: &str, cfg: &VoicesConfig) -> String {
    if let Some(group) = match_balancer_group(balancer_name, cfg) {
        return group;
    }

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Без названия".to_string();
    }

    let noise_set: BTreeSet<String> = cfg
        .noise_tokens
        .iter()
        .map(|s| s.trim().to_lowercase())
        .collect();

    // 1. разворачиваем скобки: мусор в скобках удаляем, осмысленные слова (студию) оставляем
    let mut unfolded = String::with_capacity(trimmed.len());
    let mut chars = trimmed.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '(' || c == '[' {
            let close = if c == '(' { ')' } else { ']' };
            let mut inner = String::new();
            for nc in chars.by_ref() {
                if nc == close {
                    break;
                }
                inner.push(nc);
            }
            let inner_trim = inner.trim();
            let inner_low = inner_trim.to_lowercase();
            let all_noise = inner_low.is_empty()
                || inner_low
                    .split(|ch: char| ch.is_whitespace() || ",./|-".contains(ch))
                    .all(|p| p.is_empty() || noise_set.contains(p) || is_resolution_token(p));
            if !all_noise {
                unfolded.push(' ');
                unfolded.push_str(inner_trim);
                unfolded.push(' ');
            }
        } else {
            unfolded.push(c);
        }
    }

    // 2. убираем токены качества и лишнюю пунктуацию
    let clean_tokens: Vec<String> = unfolded
        .split(|c: char| c.is_whitespace() || "|/:;+,".contains(c))
        .map(|w| w.trim_matches(|ch: char| ".-–—\"'«»".contains(ch)))
        .filter(|w| !w.is_empty())
        .filter(|w| {
            let low = w.to_lowercase();
            !noise_set.contains(&low) && !is_resolution_token(&low)
        })
        .map(str::to_string)
        .collect();

    let clean_str = clean_tokens.join(" ");
    let clean_low = clean_str.to_lowercase();

    // 3. проверяем по словарю синонимов студий из configs/voices.toml
    for (studio_name, aliases) in &cfg.studios {
        for alias in aliases {
            let a = alias.trim().to_lowercase();
            if !a.is_empty() && clean_low.contains(&a) {
                return studio_name.clone();
            }
        }
    }

    // 4. собираем все слова категорий и служебные слова
    let mut category_words: BTreeSet<String> = BTreeSet::new();
    let mut matched_categories: Vec<String> = Vec::new();
    for (cat_name, aliases) in &cfg.categories {
        let mut hit = false;
        for alias in aliases {
            let a = alias.trim().to_lowercase();
            if a.is_empty() {
                continue;
            }
            if clean_low.contains(&a) {
                hit = true;
            }
            for part in a.split_whitespace() {
                category_words.insert(part.to_string());
            }
        }
        if hit {
            matched_categories.push(cat_name.clone());
        }
    }

    let strip_set: BTreeSet<String> = cfg
        .strip_words
        .iter()
        .map(|s| s.trim().to_lowercase())
        .collect();

    // 5. вырезаем категории и служебные слова; если что-то осталось, это имя студии
    let residual: Vec<String> = clean_tokens
        .iter()
        .filter(|tok| {
            let low = tok.to_lowercase();
            !strip_set.contains(&low)
                && !category_words.contains(&low)
                && !low.starts_with("дубл")
                && !low.starts_with("многоголос")
                && !low.starts_with("двухголос")
                && !low.starts_with("одноголос")
                && !low.starts_with("авторск")
                && !low.starts_with("оригинал")
                && !low.starts_with("субтитр")
        })
        .cloned()
        .collect();

    let studio_candidate = residual.join(" ").trim().to_string();
    if studio_candidate.chars().count() >= 2 && studio_candidate.chars().any(char::is_alphabetic) {
        return studio_candidate;
    }

    // 6. студии не было, возвращаем категорию (отдельно выделяем "Оригинал + Субтитры")
    let has_orig = matched_categories.iter().any(|c| c == "Оригинал");
    let has_sub = matched_categories.iter().any(|c| c == "Субтитры");
    if has_orig && has_sub {
        return "Оригинал + Субтитры".to_string();
    }
    if let Some(first_cat) = matched_categories.first() {
        return first_cat.clone();
    }

    if clean_str.is_empty() {
        trimmed.to_string()
    } else {
        clean_str
    }
}

// разбирает объект quality из ответа балансера и сортирует варианты от высокого качества к низкому
fn parse_qualities(val: &Value, base_url: &str) -> Vec<QualityOption> {
    let Some(map) = val.as_object() else {
        return Vec::new();
    };
    let mut items: Vec<QualityOption> = map
        .iter()
        .filter_map(|(k, v)| {
            let url = v.as_str()?.trim();
            if url.is_empty() {
                return None;
            }
            Some(QualityOption {
                label: k.trim().to_string(),
                url: normalize_url(base_url, url),
            })
        })
        .collect();

    items.sort_by(|a, b| quality_rank(&b.label).cmp(&quality_rank(&a.label)));
    items
}

// разбирает массив субтитров (url/file, label/name/lang), нормализуя ссылки и убирая дубли
fn parse_subtitles(val: &Value, base_url: &str) -> Vec<SubtitleOption> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for item in arr {
        let Some(raw_url) = item["url"]
            .as_str()
            .or_else(|| item["file"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let url = normalize_url(base_url, raw_url);
        if !seen.insert(url.clone()) {
            continue;
        }
        let label = item["label"]
            .as_str()
            .or_else(|| item["name"].as_str())
            .or_else(|| item["lang"].as_str())
            .unwrap_or("SUB")
            .trim()
            .to_string();
        out.push(SubtitleOption { label, url });
    }
    out
}

// объединяет списки субтитров, сохраняя порядок и удаляя дубли по URL
fn merge_subtitles(
    primary: Vec<SubtitleOption>,
    extra: Vec<SubtitleOption>,
) -> Vec<SubtitleOption> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for sub in primary.into_iter().chain(extra.into_iter()) {
        if seen.insert(sub.url.clone()) {
            out.push(sub);
        }
    }
    out
}

// извлекает ссылку на ленивый запрос субтитров (subtitles_call)
fn extract_subtitles_call(val: &Value, base_url: &str) -> Option<String> {
    val["subtitles_call"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| normalize_url(base_url, s))
}

// выбирает лучший URL потока: первый по качеству (если prefer_qualities) или поле url/stream с запасным вариантом
fn extract_best_stream_url(
    item: &Value,
    qualities: &[QualityOption],
    base_url: &str,
    prefer_qualities: bool,
) -> Option<String> {
    if prefer_qualities {
        if let Some(best) = qualities.first() {
            return Some(best.url.clone());
        }
    }
    item["url"]
        .as_str()
        .or_else(|| item["stream"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| normalize_url(base_url, s))
        .or_else(|| qualities.first().map(|q| q.url.clone()))
}

// определяет подпись качества: лучшее качество из списка, maxquality, quality или Auto
fn extract_quality_label(item: &Value, qualities: &[QualityOption]) -> String {
    if let Some(first) = qualities.first() {
        return first.label.clone();
    }
    if let Some(maxq) = item["maxquality"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return maxq.to_string();
    }
    if let Some(q) = item["quality"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return q.to_string();
    }
    "Auto".to_string()
}

// выполняет GET-запрос к Lampac и парсит JSON, игнорируя BOM и пустые ответы
async fn get_json(
    client: &reqwest::Client,
    url: &str,
    query: &[(&str, String)],
) -> Result<Value, String> {
    let full_url = append_query_params(url, query);

    let body = client
        .get(&full_url)
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|e| tmdb::format_err(&e))?
        .error_for_status()
        .map_err(|e| tmdb::format_err(&e))?
        .text()
        .await
        .map_err(|e| tmdb::format_err(&e))?;

    let cleaned = body.trim().trim_start_matches('\u{feff}');
    if cleaned.is_empty() {
        return Err(i18n::t("backend.video.err_empty_response"));
    }
    serde_json::from_str(cleaned)
        .map_err(|e| i18n::tf("backend.video.err_invalid_json", &[("err", &e)]))
}

// запрашивает /externalids за imdb_id и kinopoisk_id; при ошибке остается imdb из запроса
async fn fetch_external_ids(
    client: &reqwest::Client,
    base_url: &str,
    query: &VideoQuery,
) -> (Option<String>, Option<String>) {
    let serial = if query.media_type == "tv" { "1" } else { "0" };
    let mut params = vec![("id", query.id.to_string()), ("serial", serial.to_string())];
    if let Some(imdb) = query.imdb_id.as_deref() {
        if !imdb.is_empty() {
            params.push(("imdb_id", imdb.to_string()));
        }
    }

    let url = format!("{base_url}/externalids");
    match get_json(client, &url, &params).await {
        Ok(val) => {
            let imdb = val["imdb_id"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| query.imdb_id.clone());
            let kp = val["kinopoisk_id"]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "0")
                .map(str::to_string)
                .or_else(|| {
                    val["kinopoisk_id"]
                        .as_u64()
                        .filter(|&n| n > 0)
                        .map(|n| n.to_string())
                });
            (imdb, kp)
        }
        Err(_) => (query.imdb_id.clone(), None),
    }
}

// собирает общие query-параметры для /lite/events и запросов к балансерам
fn build_common_params(
    query: &VideoQuery,
    imdb_id: &Option<String>,
    kp_id: &Option<String>,
) -> Vec<(&'static str, String)> {
    let serial = if query.media_type == "tv" { "1" } else { "0" };
    let mut params = vec![
        ("id", query.id.to_string()),
        ("title", query.title.clone()),
        ("original_title", query.original_title.clone()),
        ("source", "tmdb".to_string()),
        ("serial", serial.to_string()),
    ];
    if let Some(imdb) = imdb_id {
        params.push(("imdb_id", imdb.clone()));
    }
    if let Some(kp) = kp_id {
        params.push(("kinopoisk_id", kp.clone()));
    }
    if let Some(lang) = query.original_language.as_deref() {
        if !lang.is_empty() {
            params.push(("original_language", lang.to_string()));
        }
    }
    if let Some(year) = query.year.as_deref() {
        if !year.is_empty() {
            params.push(("year", year.to_string()));
        }
    }
    params
}

// получает список активных балансеров из /lite/events, отбрасывая скрытые (show=false) и проверяя accsdb
async fn fetch_balancers(
    client: &reqwest::Client,
    base_url: &str,
    common_params: &[(&str, String)],
) -> Result<Vec<BalancerEntry>, String> {
    let url = format!("{base_url}/lite/events");
    let val = get_json(client, &url, common_params)
        .await
        .map_err(|e| {
            i18n::tf("backend.video.err_fetch_balancers", &[("err", &e)])
        })?;

    if val.get("accsdb").and_then(Value::as_bool) == Some(true) {
        return Err(i18n::t("backend.video.err_accsdb"));
    }

    let arr = val
        .as_array()
        .or_else(|| val.get("online").and_then(Value::as_array))
        .ok_or_else(|| i18n::t("backend.video.err_events_format"))?;

    let mut out = Vec::new();
    for item in arr {
        if item.get("show").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let Some(raw_url) = item["url"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let name = item["name"]
            .as_str()
            .or_else(|| item["balanser"].as_str())
            .unwrap_or("Source")
            .trim()
            .to_string();

        out.push(BalancerEntry {
            name,
            url: normalize_url(base_url, raw_url),
        });
    }

    Ok(out)
}

struct BalancerResult {
    sources: Vec<VideoSource>,
    seasons: Vec<u32>,
}

// превращает ответ балансера в список источников для методов play, call и link/voice, нормализуя озвучки
fn parse_playable_payload(
    balancer_name: &str,
    val: &Value,
    base_url: &str,
    default_season: Option<u32>,
    voices_cfg: &VoicesConfig,
) -> Vec<VideoSource> {
    let mut sources = Vec::new();
    let root_subs = parse_subtitles(&val["subtitles"], base_url);
    let root_subs_call = extract_subtitles_call(val, base_url);

    // ветка method=play: балансер сразу вернул готовый поток без дополнительного запроса
    if val["method"].as_str() == Some("play") {
        let qualities = parse_qualities(&val["quality"], base_url);
        if let Some(url) = extract_best_stream_url(val, &qualities, base_url, true) {
            let raw_voice = val["translate"]
                .as_str()
                .or_else(|| val["voice_name"].as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("Оригинал")
                .to_string();
            sources.push(VideoSource {
                balancer: balancer_name.to_string(),
                voice: canonical_voice(balancer_name, &raw_voice, voices_cfg),
                raw_voice,
                quality: extract_quality_label(val, &qualities),
                method: "play".to_string(),
                url,
                qualities,
                subtitles: root_subs,
                subtitles_call: root_subs_call,
                season: default_season,
                episode: None,
            });
        }
        return sources;
    }

    let voices_arr = val["voice"].as_array();
    let active_voice = voices_arr
        .and_then(|arr| {
            arr.iter()
                .find(|v| v["active"].as_bool() == Some(true))
                .or_else(|| arr.first())
        })
        .and_then(|v| v["name"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let mut seen_raw_voices: BTreeSet<String> = BTreeSet::new();
    let mut fallback_quality: Option<String> = None;

    // ветка data: список озвучек или эпизодов с методом play, call или link (link маппится в voice)
    if let Some(data) = val["data"].as_array() {
        for item in data {
            let method = item["method"].as_str().unwrap_or("");
            if method != "play" && method != "call" && method != "link" {
                continue;
            }

            let qualities = parse_qualities(&item["quality"], base_url);
            let subtitles = merge_subtitles(
                parse_subtitles(&item["subtitles"], base_url),
                root_subs.clone(),
            );
            let subtitles_call =
                extract_subtitles_call(item, base_url).or_else(|| root_subs_call.clone());

            let prefer_q = method == "play";
            let Some(url) = extract_best_stream_url(item, &qualities, base_url, prefer_q) else {
                continue;
            };

            let raw_voice = item["translate"]
                .as_str()
                .or_else(|| item["voice_name"].as_str())
                .or_else(|| {
                    if method == "link" {
                        item["name"].as_str()
                    } else {
                        None
                    }
                })
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .or_else(|| active_voice.clone())
                .unwrap_or_else(|| "Оригинал".to_string());

            let quality = extract_quality_label(item, &qualities);
            if fallback_quality.is_none() && quality != "Auto" {
                fallback_quality = Some(quality.clone());
            }

            let season = json_u32(&item["s"]).or(default_season);
            // серия может прийти в поле name как число у ответов типа episode
            let episode = json_u32(&item["e"]).or_else(|| {
                if val["type"].as_str() == Some("episode") {
                    item["name"].as_str().and_then(first_number_in_str)
                } else {
                    None
                }
            });

            let resolved_method = if method == "link" { "voice" } else { method };

            seen_raw_voices.insert(raw_voice.to_lowercase());
            sources.push(VideoSource {
                balancer: balancer_name.to_string(),
                voice: canonical_voice(balancer_name, &raw_voice, voices_cfg),
                raw_voice,
                quality,
                method: resolved_method.to_string(),
                url,
                qualities,
                subtitles,
                subtitles_call,
                season,
                episode,
            });
        }
    }

    // ветка voice: отдельные озвучки без готовых ссылок, которые позже разрешаются через method=voice
    if let Some(arr) = voices_arr {
        for v in arr {
            let Some(name) = v["name"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            // если такая озвучка уже была в data, не дублируем запись из voice
            if seen_raw_voices.contains(&name.to_lowercase()) {
                continue;
            }
            let Some(raw_url) = v["url"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };

            seen_raw_voices.insert(name.to_lowercase());
            sources.push(VideoSource {
                balancer: balancer_name.to_string(),
                voice: canonical_voice(balancer_name, name, voices_cfg),
                raw_voice: name.to_string(),
                quality: fallback_quality
                    .clone()
                    .unwrap_or_else(|| "Auto".to_string()),
                method: "voice".to_string(),
                url: normalize_url(base_url, raw_url),
                qualities: Vec::new(),
                subtitles: root_subs.clone(),
                subtitles_call: root_subs_call.clone(),
                season: default_season,
                episode: None,
            });
        }
    }

    sources
}

// проверяет, упоминает ли название сезон s ("s01", "1 сезон", "season 1", "Название 2" и т.п.)
fn mentions_season(title_low: &str, s: u32) -> bool {
    let patterns = [
        format!("{s} сезон"),
        format!("сезон {s}"),
        format!("season {s}"),
        format!("s{s:02}"),
        format!("part {s}"),
        format!("часть {s}"),
    ];
    if patterns.iter().any(|p| title_low.contains(p)) {
        return true;
    }

    // дополнительно ловим "Название 2", "Название 2: ..." и "Название (2)" для сезонов старше первого
    if s > 1 {
        let num_str = s.to_string();
        let tokens = tokenize_alnum(title_low);
        if tokens.last().is_some_and(|t| t == &num_str) {
            return true;
        }
        if tokens.iter().any(|t| t == &format!("s{s}")) {
            return true;
        }
    }
    false
}

// выбирает из списка similar наиболее подходящий сезон по упоминаниям сезона, году и бонусным сериям
fn pick_similar_url(
    arr: &[Value],
    base_url: &str,
    requested_season: Option<u32>,
    season_year: Option<&str>,
    year_hint: Option<&str>,
) -> Option<String> {
    let mut best: Option<(i32, usize, String)> = None;

    for (idx, it) in arr.iter().enumerate() {
        let Some(raw_url) = it["url"].as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };

        let title_low = it["title"]
            .as_str()
            .or_else(|| it["name"].as_str())
            .unwrap_or("")
            .to_lowercase();

        let item_year = it["year"]
            .as_str()
            .map(str::trim)
            .map(str::to_string)
            .or_else(|| it["year"].as_u64().map(|n| n.to_string()))
            .unwrap_or_default();

        let mut score: i32 = 0;

        if let Some(s) = requested_season {
            // штрафуем OVA, спешлы, фильмы и рекапы, чтобы не выбрать их вместо основного сезона
            let is_extra = [
                "ova",
                "ona",
                "special",
                "спешл",
                "фильм",
                "movie",
                "recap",
                "рекап",
            ]
            .iter()
            .any(|w| title_low.contains(w));
            if is_extra {
                score -= 60;
            }

            if s > 1 {
                // бонус за упоминание нужного сезона и штраф за упоминание других
                if mentions_season(&title_low, s) {
                    score += 100;
                }
                for other in 1..=12 {
                    if other != s && mentions_season(&title_low, other) {
                        score -= 80;
                    }
                }
            } else {
                let mentions_later = (2..=12).any(|other| mentions_season(&title_low, other));
                if mentions_later {
                    score -= 80;
                } else {
                    score += 30;
                }
            }

            if let Some(sy) = season_year {
                if !sy.is_empty() && item_year.starts_with(sy) {
                    score += 45;
                }
            } else if let Some(y) = year_hint {
                if s == 1 && !y.is_empty() && item_year.starts_with(y) {
                    score += 35;
                }
            }
        } else if let Some(y) = year_hint {
            if !y.is_empty() && item_year.starts_with(y) {
                score += 50;
            }
        }

        let replace = match &best {
            None => true,
            Some((best_score, _, _)) => score > *best_score,
        };
        if replace {
            best = Some((score, idx, ensure_rjson(&normalize_url(base_url, raw_url))));
        }
    }

    best.map(|(_, _, url)| url)
}

// опрашивает один балансер: разворачивает similar, обрабатывает список сезонов и парсит источники
async fn query_single_balancer(
    client: &reqwest::Client,
    base_url: &str,
    balancer: &BalancerEntry,
    common_params: &[(&str, String)],
    requested_season: Option<u32>,
    season_year: Option<&str>,
    year_hint: Option<&str>,
    voices_cfg: &VoicesConfig,
) -> BalancerResult {
    let mut params: Vec<(&str, String)> = common_params.to_vec();
    params.push(("rjson", "true".to_string()));
    if let Some(s) = requested_season {
        params.push(("s", s.to_string()));
    }

    let Ok(mut val) = get_json(client, &balancer.url, &params).await else {
        return BalancerResult {
            sources: Vec::new(),
            seasons: Vec::new(),
        };
    };

    // ответ similar содержит похожие тайтлы; выбираем лучший вариант и запрашиваем его
    if val["type"].as_str() == Some("similar") {
        let next_url = val["data"].as_array().and_then(|arr| {
            pick_similar_url(arr, base_url, requested_season, season_year, year_hint)
        });

        let Some(url) = next_url else {
            return BalancerResult {
                sources: Vec::new(),
                seasons: Vec::new(),
            };
        };

        let Ok(next_val) = get_json(client, &url, &[]).await else {
            return BalancerResult {
                sources: Vec::new(),
                seasons: Vec::new(),
            };
        };
        val = next_val;
    }

    let mut seasons = Vec::new();

    // ответ season содержит ссылки на сезоны; берем запрошенный или первый и запрашиваем его серии
    if val["type"].as_str() == Some("season") {
        let mut season_links: Vec<(u32, String)> = Vec::new();
        if let Some(data) = val["data"].as_array() {
            for item in data {
                let s_num = json_u32(&item["id"])
                    .or_else(|| item["name"].as_str().and_then(first_number_in_str));
                let raw_url = item["url"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let (Some(num), Some(u)) = (s_num, raw_url) {
                    seasons.push(num);
                    season_links.push((num, ensure_rjson(&normalize_url(base_url, u))));
                }
            }
        }

        let target_season = requested_season.unwrap_or(1);
        let picked = season_links
            .iter()
            .find(|(n, _)| *n == target_season)
            .or_else(|| season_links.first());

        let Some((picked_num, season_url)) = picked else {
            return BalancerResult {
                sources: Vec::new(),
                seasons,
            };
        };

        let Ok(ep_val) = get_json(client, season_url, &[]).await else {
            return BalancerResult {
                sources: Vec::new(),
                seasons,
            };
        };

        let sources = parse_playable_payload(
            &balancer.name,
            &ep_val,
            base_url,
            Some(*picked_num),
            voices_cfg,
        );
        return BalancerResult { sources, seasons };
    }

    let sources =
        parse_playable_payload(&balancer.name, &val, base_url, requested_season, voices_cfg);
    BalancerResult { sources, seasons }
}

/// собирает источники по всем балансерам параллельно, объединяет озвучки и сортирует их по частоте и качеству
pub async fn fetch_video_sources(query: VideoQuery) -> Result<VideoFeed, String> {
    let base_url = tmdb::lampac_base_url();
    let client = build_local_client(20);
    let voices_cfg = std::sync::Arc::new(load_voices_config());

    let (imdb_id, kp_id) = fetch_external_ids(&client, &base_url, &query).await;
    let common_params = build_common_params(&query, &imdb_id, &kp_id);
    let balancers = fetch_balancers(&client, &base_url, &common_params).await?;

    let is_tv = query.media_type == "tv";
    let requested_season = if is_tv {
        Some(query.season.unwrap_or(1))
    } else {
        None
    };

    let balancers_checked = balancers.len();
    let mut handles = Vec::with_capacity(balancers_checked);

    // балансеры опрашиваются параллельно в tokio-задачах, упавшие задачи просто не дают источников
    for balancer in balancers {
        let client_c = client.clone();
        let base_c = base_url.clone();
        let params_c = common_params.clone();
        let year_c = query.year.clone();
        let season_year_c = query.season_year.clone();
        let cfg_c = voices_cfg.clone();

        handles.push(tokio::task::spawn(async move {
            query_single_balancer(
                &client_c,
                &base_c,
                &balancer,
                &params_c,
                requested_season,
                season_year_c.as_deref(),
                year_c.as_deref(),
                &cfg_c,
            )
            .await
        }));
    }

    let mut all_sources = Vec::new();
    let mut season_set: BTreeSet<u32> = BTreeSet::new();
    if is_tv {
        for &s in &query.known_seasons {
            if s > 0 {
                season_set.insert(s);
            }
        }
    }
    let mut episode_set: BTreeSet<u32> = BTreeSet::new();

    for handle in handles {
        if let Ok(res) = handle.await {
            for s in res.seasons {
                season_set.insert(s);
            }
            for src in res.sources {
                if let Some(s) = src.season {
                    if is_tv {
                        season_set.insert(s);
                    }
                }
                if let Some(e) = src.episode {
                    episode_set.insert(e);
                }
                all_sources.push(src);
            }
        }
    }

    // объединяем по очищенному ключу (игнорируя регистр, дефисы и пробелы: "TV Shows" == "TVShows")
    let mut voice_counts: BTreeMap<String, (String, usize)> = BTreeMap::new();
    for src in &mut all_sources {
        let key = voice_group_key(&src.voice);
        let key = if key.is_empty() {
            src.voice.to_lowercase()
        } else {
            key
        };
        let entry = voice_counts
            .entry(key)
            .or_insert_with(|| (src.voice.clone(), 0));
        src.voice = entry.0.clone();
        entry.1 += 1;
    }

    // сортируем озвучки по частоте в выдаче, затем по алфавиту
    let mut voice_pairs: Vec<(String, usize)> = voice_counts.into_values().collect();
    voice_pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let voices: Vec<String> = voice_pairs.into_iter().map(|(name, _)| name).collect();

    // источники сортируем по качеству (выше первым), затем по имени балансера
    all_sources.sort_by(|a, b| {
        quality_rank(&b.quality)
            .cmp(&quality_rank(&a.quality))
            .then_with(|| a.balancer.cmp(&b.balancer))
    });

    Ok(VideoFeed {
        voices,
        sources: all_sources,
        seasons: season_set.into_iter().collect(),
        active_season: requested_season,
        episodes: episode_set.into_iter().collect(),
        balancers_checked,
    })
}

/// определяет реальный тип потока без Range-запроса: по URL, Content-Type, статусу и первому чанку (#EXTM3U)
pub async fn probe_stream(raw_url: String) -> StreamProbe {
    let base_url = tmdb::lampac_base_url();
    let url = normalize_url(&base_url, &raw_url);
    let lower = url.to_lowercase();
    let url_looks_hls =
        lower.contains(".m3u8") || lower.contains("m3u8") || lower.contains("/hls/");

    // локальные URL идут через клиент без прокси, внешние - через общий
    let is_local = url.starts_with(&base_url);
    let client = if is_local {
        build_local_client(6)
    } else {
        build_general_client(6)
    };

    let Ok(mut resp) = client
        .get(&url)
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send()
        .await
    else {
        return StreamProbe {
            url,
            is_hls: url_looks_hls,
            status: None,
            content_type: None,
        };
    };

    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    // если Content-Type уже однозначно говорит о HLS или видео, тело ответа не читаем
    if let Some(ref ct) = content_type {
        let ctl = ct.to_lowercase();
        if ctl.contains("mpegurl") || ctl.contains("hls") {
            return StreamProbe {
                url,
                is_hls: true,
                status: Some(status),
                content_type,
            };
        }
        if ctl.starts_with("video/") && !ctl.contains("mp2t") {
            return StreamProbe {
                url,
                is_hls: false,
                status: Some(status),
                content_type,
            };
        }
    }

    // читаем только самый первый чанк, чтобы проверить #EXTM3U и сразу закрыть соединение
    let mut is_hls = url_looks_hls;
    if let Ok(Some(chunk)) = resp.chunk().await {
        let slice = &chunk[..chunk.len().min(128)];
        let head = String::from_utf8_lossy(slice);
        if head
            .trim_start_matches('\u{feff}')
            .trim_start()
            .starts_with("#EXTM3U")
        {
            is_hls = true;
        }
    }

    StreamProbe {
        url,
        is_hls,
        status: Some(status),
        content_type,
    }
}

// загружает отложенный список субтитров по ссылке subtitles_call (массив или объект с subtitles)
async fn fetch_subtitles_call(
    client: &reqwest::Client,
    base_url: &str,
    call_url: &str,
) -> Vec<SubtitleOption> {
    let target = normalize_url(base_url, call_url);
    let Ok(val) = get_json(client, &target, &[]).await else {
        return Vec::new();
    };
    if val.is_array() {
        parse_subtitles(&val, base_url)
    } else {
        parse_subtitles(&val["subtitles"], base_url)
    }
}

// разрешает источник method=call или voice: запрашивает rjson, достает качество, субтитры и поток и зондирует его
async fn resolve_call_url(
    client: &reqwest::Client,
    base_url: &str,
    url: &str,
    fallback_subs: Vec<SubtitleOption>,
    fallback_subs_call: Option<String>,
) -> Result<ResolvedStream, String> {
    let target = ensure_rjson(&normalize_url(base_url, url));
    let val = get_json(client, &target, &[])
        .await
        .map_err(|e| {
            i18n::tf("backend.video.err_resolve_stream", &[("err", &e)])
        })?;

    let qualities = parse_qualities(&val["quality"], base_url);
    let mut subtitles =
        merge_subtitles(parse_subtitles(&val["subtitles"], base_url), fallback_subs);
    if subtitles.is_empty() {
        if let Some(call_u) = extract_subtitles_call(&val, base_url).or(fallback_subs_call) {
            subtitles = fetch_subtitles_call(client, base_url, &call_u).await;
        }
    }

    let stream_url = extract_best_stream_url(&val, &qualities, base_url, true)
        .ok_or_else(|| i18n::t("backend.video.err_no_stream_link"))?;

    let probe = probe_stream(stream_url).await;
    Ok(ResolvedStream {
        url: probe.url,
        is_hls: probe.is_hls,
        status: probe.status,
        content_type: probe.content_type,
        qualities,
        subtitles,
    })
}

/// разрешает выбранный источник в конкретный поток для player.js (методы play, call, voice)
pub async fn resolve_video_stream(
    method: String,
    url: String,
    episode: Option<u32>,
    qualities: Vec<QualityOption>,
    mut subtitles: Vec<SubtitleOption>,
    subtitles_call: Option<String>,
) -> Result<ResolvedStream, String> {
    let base_url = tmdb::lampac_base_url();
    let client = build_local_client(18);

    // method=play уже содержит готовый поток (или варианты качества), дополнительный запрос не нужен
    if method == "play" {
        if subtitles.is_empty() {
            if let Some(call_u) = subtitles_call {
                subtitles = fetch_subtitles_call(&client, &base_url, &call_u).await;
            }
        }
        let best_url = qualities
            .first()
            .map(|q| normalize_url(&base_url, &q.url))
            .unwrap_or_else(|| normalize_url(&base_url, &url));
        let probe = probe_stream(best_url).await;
        return Ok(ResolvedStream {
            url: probe.url,
            is_hls: probe.is_hls,
            status: probe.status,
            content_type: probe.content_type,
            qualities,
            subtitles,
        });
    }

    // method=call запрашивает отложенный поток и субтитры по ссылке балансера
    if method == "call" {
        return resolve_call_url(&client, &base_url, &url, subtitles, subtitles_call).await;
    }

    // method=voice загружает список озвучек и серий и выбирает нужную серию или первую
    if method == "voice" {
        let target = ensure_rjson(&normalize_url(&base_url, &url));
        let val = get_json(&client, &target, &[])
            .await
            .map_err(|e| {
                i18n::tf("backend.video.err_load_voice", &[("err", &e)])
            })?;

        let cfg = load_voices_config();
        let items = parse_playable_payload("", &val, &base_url, None, &cfg);
        let picked = episode
            .and_then(|ep| items.iter().find(|i| i.episode == Some(ep)))
            .or_else(|| items.first())
            .ok_or_else(|| i18n::t("backend.video.err_no_voice_streams"))?;

        let merged_subs = merge_subtitles(picked.subtitles.clone(), subtitles);
        let merged_call = picked.subtitles_call.clone().or(subtitles_call);

        // если выбранный элемент сам требует call или voice, доразрешаем его через resolve_call_url
        if picked.method == "call" || picked.method == "voice" {
            return resolve_call_url(&client, &base_url, &picked.url, merged_subs, merged_call)
                .await;
        }

        let mut final_subs = merged_subs;
        if final_subs.is_empty() {
            if let Some(call_u) = merged_call {
                final_subs = fetch_subtitles_call(&client, &base_url, &call_u).await;
            }
        }

        let probe = probe_stream(picked.url.clone()).await;
        return Ok(ResolvedStream {
            url: probe.url,
            is_hls: probe.is_hls,
            status: probe.status,
            content_type: probe.content_type,
            qualities: picked.qualities.clone(),
            subtitles: final_subs,
        });
    }

    Err(i18n::tf(
        "backend.video.err_unknown_method",
        &[("method", &method)],
    ))
}

/// скачивает внешние субтитры без CORS и конвертирует SRT в WebVTT для HTML5 track (subtitles.js)
pub async fn fetch_subtitle_vtt(raw_url: String) -> Result<String, String> {
    let base_url = tmdb::lampac_base_url();
    let url = normalize_url(&base_url, &raw_url);
    // локальные субтитры качаем без прокси, внешние - через общий клиент
    let client = if url.starts_with(&base_url) {
        build_local_client(12)
    } else {
        build_general_client(12)
    };

    let text = client
        .get(&url)
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send()
        .await
        .map_err(|e| tmdb::format_err(&e))?
        .error_for_status()
        .map_err(|e| tmdb::format_err(&e))?
        .text()
        .await
        .map_err(|e| tmdb::format_err(&e))?;

    Ok(to_webvtt(&text))
}

// если файл уже в WEBVTT, возвращаем как есть, иначе добавляем заголовок и меняем запятые в таймкодах на точки
fn to_webvtt(raw: &str) -> String {
    let cleaned = raw.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    if cleaned.trim_start().starts_with("WEBVTT") {
        return cleaned;
    }

    // конвертация SRT -> WebVTT (замена запятых в таймкодах 00:01:02,345 --> 00:01:05,678)
    let mut out = String::with_capacity(cleaned.len() + 16);
    out.push_str("WEBVTT\n\n");
    for line in cleaned.lines() {
        if line.contains("-->") {
            out.push_str(&line.replace(',', "."));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}
