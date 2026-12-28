// клиент метаданных TMDB через прокси Lampac: лента главной, детали тайтлов и персон, поиск,
// коллекции "Из серии", а также определение базового URL Lampac из init.conf и health-check /version?type=hash

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::error::Error;
use std::sync::Mutex;
use std::time::Duration;

use crate::i18n;
use crate::runtime;

const USER_AGENT: &str = "lampac-client/0.1";
// префиксы API TMDB/CUB и базовый URL картинок для выбранного провайдера
const TMDB_API_PREFIX: &str = "tmdb/api/3";
const CUB_API_PREFIX: &str = "cub/apitmdb.cub.rip/3";
const CUB_IMAGE_BASE: &str = "https://imagetmdb.com";

/// провайдер метаданных и постеров Lampac: TMDB-прокси или зеркало CUB
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetadataProvider {
    Tmdb,
    Cub,
}

/// переключатель провайдера метаданных и постеров (Tmdb или Cub, без фоллбэка)
pub const METADATA_PROVIDER: MetadataProvider = MetadataProvider::Cub;

// собирает URL метода API с учетом выбранного провайдера
fn api_url(base_url: &str, endpoint: &str, query: &str) -> String {
    let prefix = match METADATA_PROVIDER {
        MetadataProvider::Tmdb => TMDB_API_PREFIX,
        MetadataProvider::Cub => CUB_API_PREFIX,
    };
    format!("{base_url}/{prefix}/{endpoint}?{query}")
}

// формирует URL постера или фото через прокси Lampac (Tmdb) либо imagetmdb.com (Cub)
fn media_image_url(base_url: &str, size: &str, path: &str) -> String {
    let slash = if path.starts_with('/') { "" } else { "/" };
    match METADATA_PROVIDER {
        MetadataProvider::Tmdb => format!("{base_url}/tmdb/img/t/p/{size}{slash}{path}"),
        MetadataProvider::Cub => format!("{CUB_IMAGE_BASE}/t/p/{size}{slash}{path}"),
    }
}

// вырезает путь вида /t/p/... из URL постера любого поддерживаемого источника
fn extract_image_tp_path(url: &str) -> Option<&str> {
    if let Some(idx) = url.find("/tmdb/img/t/p/") {
        return Some(&url[idx + "/tmdb/img".len()..]);
    }
    if let Some(idx) = url.find("imagetmdb.com/t/p/") {
        return Some(&url[idx + "imagetmdb.com".len()..]);
    }
    if let Some(idx) = url.find("image.tmdb.org/t/p/") {
        return Some(&url[idx + "image.tmdb.org".len()..]);
    }
    if url.starts_with("/t/p/") {
        return Some(url);
    }
    None
}

/// нормализует URL постера перед сохранением в sync (убирает базовый URL Lampac и приводит к формату провайдера)
pub fn strip_image_url(base_url: &str, url: Option<String>) -> Option<String> {
    url.map(|u| {
        if let Some(tp_path) = extract_image_tp_path(&u) {
            match METADATA_PROVIDER {
                MetadataProvider::Tmdb => format!("/tmdb/img{tp_path}"),
                MetadataProvider::Cub => format!("{CUB_IMAGE_BASE}{tp_path}"),
            }
        } else if let Some(rest) = u.strip_prefix(base_url) {
            rest.to_string()
        } else {
            u
        }
    })
}

/// состояние клиента метаданных: HTTP-клиент без прокси и кеш ключа TMDB из app.min.js
pub struct TmdbState {
    client: reqwest::Client,
    api_key: Mutex<Option<String>>,
}

impl TmdbState {
    /// создает клиент с таймаутом 15 секунд; ключ TMDB подгружается лениво
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .no_proxy()
            .timeout(Duration::from_secs(15))
            .build()
            .expect("failed to build reqwest client");

        Self {
            client,
            api_key: Mutex::new(None),
        }
    }

    /// сбрасывает закешированный ключ TMDB, например после перезапуска Lampac (вызывается из lib.rs)
    pub fn clear_key_cache(&self) {
        if let Ok(mut guard) = self.api_key.lock() {
            *guard = None;
        }
    }

    // ждет ответа /version?type=hash до 15 секунд, чтобы не обращаться к Lampac во время старта
    async fn wait_until_ready(&self, base_url: &str) -> Result<(), String> {
        let probe = build_probe_client();
        let mut last_err = String::new();

        for _ in 0..60 {
            match probe_once(&probe, base_url).await {
                Ok(_) => return Ok(()),
                Err(e) if e.is_connect() || e.is_timeout() => {
                    last_err = format_err(&e);
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                Err(e) => {
                    return Err(i18n::tf(
                        "backend.tmdb.err_no_connection",
                        &[("base_url", &base_url), ("err", &format_err(&e))],
                    ));
                }
            }
        }

        Err(i18n::tf(
            "backend.tmdb.err_not_ready_timeout",
            &[("base_url", &base_url), ("err", &last_err)],
        ))
    }

    // загружает app.min.js и извлекает ключ TMDB; результат кешируется до сброса
    async fn get_api_key(&self, base_url: &str) -> Result<String, String> {
        if let Ok(guard) = self.api_key.lock() {
            if let Some(ref key) = *guard {
                return Ok(key.clone());
            }
        }

        let url = format!("{base_url}/app.min.js");
        let js = self
            .client
            .get(&url)
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .send()
            .await
            .map_err(|e| {
                i18n::tf(
                    "backend.tmdb.err_load_app_js",
                    &[("url", &url), ("err", &format_err(&e))],
                )
            })?
            .error_for_status()
            .map_err(|e| {
                i18n::tf(
                    "backend.tmdb.err_app_js_status",
                    &[("url", &url), ("err", &format_err(&e))],
                )
            })?
            .text()
            .await
            .map_err(|e| format_err(&e))?;

        let key =
            extract_tmdb_key(&js).ok_or_else(|| i18n::t("backend.tmdb.err_api_key_missing"))?;

        if let Ok(mut guard) = self.api_key.lock() {
            *guard = Some(key.clone());
        }
        Ok(key)
    }

    // возвращает базовый URL Lampac и ключ TMDB после проверки готовности сервера
    async fn ready_context(&self) -> Result<(String, String), String> {
        let base_url = lampac_base_url();
        self.wait_until_ready(&base_url).await?;
        let api_key = self.get_api_key(&base_url).await?;
        Ok((base_url, api_key))
    }

    // выполняет GET к TMDB/CUB через прокси Lampac и разбирает JSON с учетом выбранного провайдера
    async fn fetch_tmdb_json<T: DeserializeOwned>(
        &self,
        endpoint: &str,
        extra_query: &str,
        err_ctx: &str,
        force_refresh: bool,
    ) -> Result<T, String> {
        let (base_url, api_key) = self.ready_context().await?;
        get_tmdb_json(
            &self.client,
            &base_url,
            &api_key,
            endpoint,
            extra_query,
            err_ctx,
            force_refresh,
        )
        .await
    }

    /// загружает четыре подборки главной страницы параллельно через TMDB-прокси Lampac (get_home_feed)
    pub async fn fetch_home_feed(&self, force_refresh: bool) -> Result<HomeFeed, String> {
        let (base_url, api_key) = self.ready_context().await?;

        // id, заголовки и эндпоинты секций ожидает frontend/js/pages/root.js
        let defs: [(&'static str, String, &'static str, Option<&'static str>); 4] = [
            (
                "now_playing",
                i18n::t("backend.tmdb.section_now_playing"),
                "movie/now_playing",
                Some("movie"),
            ),
            (
                "trending",
                i18n::t("backend.tmdb.section_trending"),
                "trending/all/day",
                None,
            ),
            (
                "popular_movies",
                i18n::t("backend.tmdb.section_popular_movies"),
                "movie/popular",
                Some("movie"),
            ),
            (
                "popular_tv",
                i18n::t("backend.tmdb.section_popular_tv"),
                "tv/popular",
                Some("tv"),
            ),
        ];

        let mut handles = Vec::with_capacity(defs.len());
        for (id, title, endpoint, forced_type) in defs {
            let client = self.client.clone();
            let base = base_url.clone();
            let key = api_key.clone();

            handles.push(tokio::task::spawn(async move {
                // ошибка одной подборки не ломает остальные, она возвращается в поле error секции
                match fetch_list(&client, &base, &key, endpoint, forced_type, force_refresh).await {
                    Ok(items) => MediaSection {
                        id,
                        title,
                        items,
                        error: None,
                    },
                    Err(err) => MediaSection {
                        id,
                        title,
                        items: Vec::new(),
                        error: Some(err),
                    },
                }
            }));
        }

        let mut sections = Vec::with_capacity(handles.len());
        for handle in handles {
            let sec = handle.await.map_err(|e| e.to_string())?;
            sections.push(sec);
        }

        Ok(HomeFeed {
            lampac_url: base_url,
            sections,
        })
    }

    /// загружает расширенные детали фильма или сериала: актеры, режиссеры, сезоны и рейтинги (title.js)
    pub async fn fetch_media_details(
        &self,
        media_type: &str,
        id: u64,
        force_refresh: bool,
    ) -> Result<MediaDetails, String> {
        if media_type != "movie" && media_type != "tv" {
            return Err(i18n::tf(
                "backend.tmdb.err_unsupported_media_type",
                &[("media_type", &media_type)],
            ));
        }

        let (base_url, api_key) = self.ready_context().await?;

        let endpoint = format!("{media_type}/{id}");
        let err_ctx = i18n::tf(
            "backend.tmdb.ctx_details",
            &[("media_type", &media_type), ("id", &id)],
        );
        let raw: TmdbRawDetails = get_tmdb_json(
            &self.client,
            &base_url,
            &api_key,
            &endpoint,
            "append_to_response=credits,external_ids,translations",
            &err_ctx,
            force_refresh,
        )
        .await?;

        let en_title = extract_english_title(&raw, media_type);

        // коллекции привязаны только к фильмам, для сериалов виджет "Из серии" не нужен
        let collection_id = if media_type == "movie" {
            raw.belongs_to_collection.as_ref().map(|c| c.id)
        } else {
            None
        };

        let title = raw
            .title
            .or(raw.name)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("#{id}"));

        let original_title = raw
            .original_title
            .or(raw.original_name)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| title.clone());

        let date = raw.release_date.or(raw.first_air_date);
        let year = extract_year(date.as_deref());

        let runtime = raw.runtime.filter(|&m| m > 0).or_else(|| {
            raw.episode_run_time
                .as_deref()
                .and_then(|v| v.first().copied())
                .filter(|&m| m > 0)
        });

        let imdb_id = raw.imdb_id.filter(|s| !s.is_empty()).or_else(|| {
            raw.external_ids
                .and_then(|ext| ext.imdb_id)
                .filter(|s| !s.is_empty())
        });

        let genres = raw
            .genres
            .unwrap_or_default()
            .into_iter()
            .map(|g| g.name)
            .collect();

        let countries = raw
            .production_countries
            .unwrap_or_default()
            .into_iter()
            .map(|c| c.name)
            .collect();

        let credits = raw.credits.unwrap_or_default();

        // для сериалов режиссерами считаются created_by, иначе ищем Director в crew
        let mut directors: Vec<String> = if media_type == "tv" {
            raw.created_by
                .unwrap_or_default()
                .into_iter()
                .map(|p| p.name)
                .collect()
        } else {
            Vec::new()
        };

        if directors.is_empty() {
            directors = credits
                .crew
                .unwrap_or_default()
                .into_iter()
                .filter(|c| c.job.as_deref() == Some("Director"))
                .map(|c| c.name)
                .collect();
        }

        // в карточке тайтла показываем не больше 20 актеров
        let cast = credits
            .cast
            .unwrap_or_default()
            .into_iter()
            .take(20)
            .map(|c| CastMember {
                id: c.id,
                name: c.name,
                character: c.character.unwrap_or_default(),
                photo_url: c
                    .profile_path
                    .filter(|p| !p.is_empty())
                    .map(|p| media_image_url(&base_url, "w185", &p)),
            })
            .collect();

        let poster_url = raw
            .poster_path
            .filter(|p| !p.is_empty())
            .map(|p| media_image_url(&base_url, "w500", &p));

        let backdrop_url = raw
            .backdrop_path
            .filter(|p| !p.is_empty())
            .map(|p| media_image_url(&base_url, "w1280", &p));

        // нулевой сезон (спешлы) на странице не показываем, остальные сортируем по номеру
        let mut season_list: Vec<SeasonSummary> = raw
            .seasons
            .unwrap_or_default()
            .into_iter()
            .filter_map(|s| {
                let num = s.season_number.filter(|&n| n > 0)?;
                Some(SeasonSummary {
                    season_number: num,
                    year: extract_year(s.air_date.as_deref()),
                    episode_count: s.episode_count,
                })
            })
            .collect();
        season_list.sort_by_key(|s| s.season_number);

        Ok(MediaDetails {
            id: raw.id,
            media_type: media_type.to_string(),
            collection_id,
            imdb_id,
            title,
            original_title,
            en_title,
            tagline: raw.tagline.filter(|s| !s.is_empty()),
            year,
            rating: raw.vote_average.unwrap_or(0.0),
            vote_count: raw.vote_count.unwrap_or(0),
            runtime,
            seasons: raw.number_of_seasons,
            episodes: raw.number_of_episodes,
            status: raw.status.filter(|s| !s.is_empty()),
            genres,
            countries,
            directors,
            overview: raw.overview.unwrap_or_default(),
            poster_url,
            backdrop_url,
            cast,
            original_language: raw.original_language.filter(|s| !s.is_empty()),
            season_list,
        })
    }

    /// загружает данные персоны и объединенные актерские и съемочные кредиты для person.js
    pub async fn fetch_person_details(
        &self,
        id: u64,
        force_refresh: bool,
    ) -> Result<PersonDetails, String> {
        let (base_url, api_key) = self.ready_context().await?;

        let endpoint = format!("person/{id}");
        let err_ctx = i18n::tf("backend.tmdb.ctx_person", &[("id", &id)]);
        let raw: TmdbRawPerson = get_tmdb_json(
            &self.client,
            &base_url,
            &api_key,
            &endpoint,
            "append_to_response=combined_credits",
            &err_ctx,
            force_refresh,
        )
        .await?;

        let credits = raw.combined_credits.unwrap_or_default();
        let cast = normalize_person_credits(credits.cast.unwrap_or_default(), &base_url, false);
        let crew = normalize_person_credits(credits.crew.unwrap_or_default(), &base_url, true);

        let photo_url = raw
            .profile_path
            .filter(|p| !p.is_empty())
            .map(|p| media_image_url(&base_url, "w500", &p));

        let also_known_as = raw
            .also_known_as
            .unwrap_or_default()
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .take(6)
            .collect();

        Ok(PersonDetails {
            id: raw.id,
            name: raw
                .name
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("#{id}")),
            also_known_as,
            known_for_department: raw.known_for_department.filter(|s| !s.is_empty()),
            birthday: raw.birthday.filter(|s| !s.is_empty()),
            deathday: raw.deathday.filter(|s| !s.is_empty()),
            place_of_birth: raw.place_of_birth.filter(|s| !s.is_empty()),
            biography: raw.biography.unwrap_or_default(),
            photo_url,
            cast,
            crew,
        })
    }

    /// ищет тайтлы или персон; префикс "u:" включает поиск персон (search.js)
    pub async fn search(
        &self,
        raw_query: &str,
        page: u32,
        force_refresh: bool,
    ) -> Result<SearchResponse, String> {
        let trimmed = raw_query.trim();
        // префикс "u:" переключает поиск на людей, иначе ищем фильмы и сериалы
        let (is_person, clean_query) =
            if trimmed.len() >= 2 && trimmed[..2].eq_ignore_ascii_case("u:") {
                (true, trimmed[2..].trim())
            } else {
                (false, trimmed)
            };

        if clean_query.is_empty() {
            return Err(i18n::t("backend.tmdb.err_empty_query"));
        }

        let (base_url, api_key) = self.ready_context().await?;

        let page_num = page.max(1);
        let endpoint = if is_person {
            "search/person"
        } else {
            "search/multi"
        };
        let encoded_q = percent_encode(clean_query);
        let extra_query = format!("include_adult=false&page={page_num}&query={encoded_q}");

        let raw: TmdbRawSearchPage = get_tmdb_json(
            &self.client,
            &base_url,
            &api_key,
            endpoint,
            &extra_query,
            &i18n::t("backend.tmdb.ctx_search"),
            force_refresh,
        )
        .await?;

        let mut items = Vec::new();
        for entry in raw.results.unwrap_or_default() {
            if is_person {
                let name = entry
                    .name
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("#{}", entry.id));

                // в подзаголовок персоны берем отдел и до трех известных работ
                let known_titles: Vec<String> = entry
                    .known_for
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|k| k.title.or(k.name).filter(|s| !s.is_empty()))
                    .take(3)
                    .collect();

                let mut sub_parts = Vec::new();
                if let Some(dept) = entry.known_for_department.filter(|s| !s.is_empty()) {
                    sub_parts.push(dept);
                }
                if !known_titles.is_empty() {
                    sub_parts.push(known_titles.join(", "));
                }

                items.push(SearchResultItem {
                    id: entry.id,
                    media_type: "person".to_string(),
                    title: name,
                    original_title: entry.original_name.filter(|s| !s.is_empty()),
                    year: None,
                    rating: 0.0,
                    poster_url: entry
                        .profile_path
                        .filter(|p| !p.is_empty())
                        .map(|p| media_image_url(&base_url, "w342", &p)),
                    subtitle: (!sub_parts.is_empty()).then(|| sub_parts.join(" · ")),
                });
            } else {
                let mtype = entry.media_type.unwrap_or_default();
                // в мультипоиске попадаются персоны, их в выдаче тайтлов пропускаем
                if mtype != "movie" && mtype != "tv" {
                    continue;
                }

                let title = entry
                    .title
                    .or(entry.name)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("#{}", entry.id));

                let original_title = entry
                    .original_title
                    .or(entry.original_name)
                    .filter(|s| !s.is_empty());

                let date = entry.release_date.or(entry.first_air_date);
                let year = extract_year(date.as_deref());

                items.push(SearchResultItem {
                    id: entry.id,
                    media_type: mtype,
                    title,
                    original_title,
                    year,
                    rating: entry.vote_average.unwrap_or(0.0),
                    poster_url: entry
                        .poster_path
                        .filter(|p| !p.is_empty())
                        .map(|p| media_image_url(&base_url, "w342", &p)),
                    subtitle: None,
                });
            }
        }

        Ok(SearchResponse {
            query: clean_query.to_string(),
            mode: if is_person { "person" } else { "titles" }.to_string(),
            page: raw.page.unwrap_or(page_num),
            total_pages: raw.total_pages.unwrap_or(1),
            total_results: raw.total_results.unwrap_or(items.len() as u64),
            items,
        })
    }

    /// загружает части коллекции фильма по collection_id и сортирует по дате выхода (title.js)
    pub async fn fetch_collection(
        &self,
        collection_id: u64,
    ) -> Result<Vec<CollectionPart>, String> {
        let endpoint = format!("collection/{collection_id}");
        let err_ctx = i18n::tf(
            "backend.tmdb.ctx_collection",
            &[("collection_id", &collection_id)],
        );
        let raw: TmdbRawCollection = self.fetch_tmdb_json(&endpoint, "", &err_ctx, false).await?;

        // части без даты выхода считаем будущими и ставим в конец списка
        let mut raw_parts = raw.parts;
        raw_parts.sort_by(|a, b| {
            let key_a = a
                .release_date
                .as_deref()
                .filter(|d| !d.is_empty())
                .unwrap_or("9999-99-99");
            let key_b = b
                .release_date
                .as_deref()
                .filter(|d| !d.is_empty())
                .unwrap_or("9999-99-99");
            key_a.cmp(key_b).then_with(|| a.id.cmp(&b.id))
        });

        let mut seen = HashSet::new();
        let parts: Vec<CollectionPart> = raw_parts
            .into_iter()
            .filter(|part| seen.insert(part.id))
            .enumerate()
            .map(|(idx, part)| {
                let title = part
                    .title
                    .filter(|s| !s.is_empty())
                    .or_else(|| part.original_title.filter(|s| !s.is_empty()))
                    .unwrap_or_else(|| format!("#{}", part.id));
                let media_type = part
                    .media_type
                    .filter(|s| s == "movie" || s == "tv")
                    .unwrap_or_else(|| "movie".to_string());
                let rating = part
                    .vote_average
                    .filter(|r| *r > 0.0 && part.vote_count != Some(0));

                CollectionPart {
                    id: part.id,
                    media_type,
                    title,
                    year: extract_year(part.release_date.as_deref()),
                    rating,
                    order: (idx + 1) as u32,
                }
            })
            .collect();

        Ok(parts)
    }
}

/// карточка тайтла в подборке главной страницы
#[derive(Debug, Clone, Serialize)]
pub struct MediaCard {
    pub id: u64,
    pub media_type: String,
    pub title: String,
    pub original_title: String,
    pub year: Option<String>,
    pub rating: f64,
    pub overview: String,
    pub poster_url: Option<String>,
}

/// подборка главной страницы с id, заголовком, карточками и возможной ошибкой загрузки
#[derive(Debug, Clone, Serialize)]
pub struct MediaSection {
    pub id: &'static str,
    pub title: String,
    pub items: Vec<MediaCard>,
    pub error: Option<String>,
}

/// ответ get_home_feed: адрес Lampac и секции ленты
#[derive(Debug, Clone, Serialize)]
pub struct HomeFeed {
    pub lampac_url: String,
    pub sections: Vec<MediaSection>,
}

// сырой ответ TMDB со списком результатов
#[derive(Debug, Deserialize)]
struct TmdbListResponse {
    #[serde(default)]
    results: Vec<TmdbRawItem>,
}

// сырой элемент списка TMDB с вариантами полей для фильмов и сериалов
#[derive(Debug, Deserialize)]
struct TmdbRawItem {
    id: u64,
    #[serde(default)]
    media_type: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    original_title: Option<String>,
    #[serde(default)]
    original_name: Option<String>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    first_air_date: Option<String>,
    #[serde(default)]
    vote_average: Option<f64>,
    #[serde(default)]
    overview: Option<String>,
    #[serde(default)]
    poster_path: Option<String>,
}

/// актер в составе тайтла
#[derive(Debug, Clone, Serialize)]
pub struct CastMember {
    pub id: u64,
    pub name: String,
    pub character: String,
    pub photo_url: Option<String>,
}

/// работа персоны в фильмографии (актерская или съемочная)
#[derive(Debug, Clone, Serialize)]
pub struct PersonCredit {
    pub id: u64,
    pub media_type: String, // тип: "movie" или "tv"
    pub title: String,
    pub year: Option<String>,
    pub rating: f64,
    pub vote_count: u64,
    pub popularity: f64,
    pub role: String,
    pub poster_url: Option<String>,
}

/// полные данные персоны для страницы person.js
#[derive(Debug, Clone, Serialize)]
pub struct PersonDetails {
    pub id: u64,
    pub name: String,
    pub also_known_as: Vec<String>,
    pub known_for_department: Option<String>,
    pub birthday: Option<String>,
    pub deathday: Option<String>,
    pub place_of_birth: Option<String>,
    pub biography: String,
    pub photo_url: Option<String>,
    pub cast: Vec<PersonCredit>,
    pub crew: Vec<PersonCredit>,
}

// сырая запись фильмографии персоны из combined_credits TMDB
#[derive(Debug, Deserialize)]
struct TmdbRawPersonCredit {
    id: u64,
    media_type: Option<String>,
    title: Option<String>,
    name: Option<String>,
    release_date: Option<String>,
    first_air_date: Option<String>,
    vote_average: Option<f64>,
    vote_count: Option<u64>,
    popularity: Option<f64>,
    character: Option<String>,
    job: Option<String>,
    poster_path: Option<String>,
}

// объединенные актерские и съемочные кредиты персоны из TMDB
#[derive(Debug, Default, Deserialize)]
struct TmdbRawCombinedCredits {
    cast: Option<Vec<TmdbRawPersonCredit>>,
    crew: Option<Vec<TmdbRawPersonCredit>>,
}

// сырой ответ person/{id} из TMDB
#[derive(Debug, Deserialize)]
struct TmdbRawPerson {
    id: u64,
    name: Option<String>,
    also_known_as: Option<Vec<String>>,
    known_for_department: Option<String>,
    birthday: Option<String>,
    deathday: Option<String>,
    place_of_birth: Option<String>,
    biography: Option<String>,
    profile_path: Option<String>,
    combined_credits: Option<TmdbRawCombinedCredits>,
}

/// часть коллекции для виджета "Из серии" на странице title.js
#[derive(Debug, Clone, Serialize)]
pub struct CollectionPart {
    pub id: u64,
    pub media_type: String,
    pub title: String,
    pub year: Option<String>,
    pub rating: Option<f64>,
    pub order: u32, // порядковый номер по дате выхода, начиная с 1
}

/// подробные метаданные тайтла для страницы title.js
#[derive(Debug, Clone, Serialize)]
pub struct MediaDetails {
    pub id: u64,
    pub media_type: String,
    pub collection_id: Option<u64>,
    pub imdb_id: Option<String>,
    pub title: String,
    pub original_title: String,
    pub en_title: Option<String>,
    pub tagline: Option<String>,
    pub year: Option<String>,
    pub rating: f64,
    pub vote_count: u64,
    pub runtime: Option<u32>,
    pub seasons: Option<u32>,
    pub episodes: Option<u32>,
    pub status: Option<String>,
    pub genres: Vec<String>,
    pub countries: Vec<String>,
    pub directors: Vec<String>,
    pub overview: String,
    pub poster_url: Option<String>,
    pub backdrop_url: Option<String>,
    pub cast: Vec<CastMember>,
    pub original_language: Option<String>,
    pub season_list: Vec<SeasonSummary>,
}

// объект TMDB с единственным нужным полем name (жанры, страны, авторы)
#[derive(Debug, Deserialize)]
struct TmdbNamed {
    name: String,
}

// блок external_ids из ответа деталей TMDB
#[derive(Debug, Deserialize)]
struct TmdbExternalIds {
    imdb_id: Option<String>,
}

// блок переводов из append_to_response=translations для извлечения английского названия (tl в share)
#[derive(Debug, Deserialize)]
struct TmdbRawTranslations {
    translations: Option<Vec<TmdbRawTranslation>>,
}

// отдельная запись перевода TMDB
#[derive(Debug, Deserialize)]
struct TmdbRawTranslation {
    iso_639_1: Option<String>,
    iso_3166_1: Option<String>,
    data: Option<TmdbRawTranslationData>,
}

// поля названия внутри перевода TMDB (title для фильмов, name для сериалов)
#[derive(Debug, Deserialize)]
struct TmdbRawTranslationData {
    title: Option<String>,
    name: Option<String>,
}

// сырая запись актера в credits
#[derive(Debug, Deserialize)]
struct TmdbRawCast {
    id: u64,
    name: String,
    character: Option<String>,
    profile_path: Option<String>,
}

// сырая запись члена съемочной группы в credits
#[derive(Debug, Deserialize)]
struct TmdbRawCrew {
    name: String,
    job: Option<String>,
}

// блок credits (актеры и съемочная группа) в ответе деталей TMDB
#[derive(Debug, Default, Deserialize)]
struct TmdbRawCredits {
    cast: Option<Vec<TmdbRawCast>>,
    crew: Option<Vec<TmdbRawCrew>>,
}

// сырой ответ movie/{id} или tv/{id} из TMDB с обоими вариантами именования полей
#[derive(Debug, Deserialize)]
struct TmdbRawDetails {
    id: u64,
    title: Option<String>,
    name: Option<String>,
    original_title: Option<String>,
    original_name: Option<String>,
    tagline: Option<String>,
    release_date: Option<String>,
    first_air_date: Option<String>,
    vote_average: Option<f64>,
    vote_count: Option<u64>,
    runtime: Option<u32>,
    episode_run_time: Option<Vec<u32>>,
    number_of_seasons: Option<u32>,
    number_of_episodes: Option<u32>,
    status: Option<String>,
    imdb_id: Option<String>,
    external_ids: Option<TmdbExternalIds>,
    genres: Option<Vec<TmdbNamed>>,
    production_countries: Option<Vec<TmdbNamed>>,
    created_by: Option<Vec<TmdbNamed>>,
    overview: Option<String>,
    poster_path: Option<String>,
    backdrop_path: Option<String>,
    credits: Option<TmdbRawCredits>,
    original_language: Option<String>,
    seasons: Option<Vec<TmdbRawSeason>>,
    translations: Option<TmdbRawTranslations>,
    #[serde(default)]
    belongs_to_collection: Option<TmdbRawCollectionRef>,
}

// ссылка на коллекцию в ответе деталей TMDB
#[derive(Debug, Deserialize)]
struct TmdbRawCollectionRef {
    id: u64,
}

// сырой ответ collection/{id} TMDB
#[derive(Debug, Deserialize)]
struct TmdbRawCollection {
    #[serde(default)]
    parts: Vec<TmdbRawCollectionPart>,
}

// сырой элемент parts коллекции TMDB
#[derive(Debug, Deserialize)]
struct TmdbRawCollectionPart {
    id: u64,
    #[serde(default)]
    media_type: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    original_title: Option<String>,
    #[serde(default)]
    release_date: Option<String>,
    #[serde(default)]
    vote_average: Option<f64>,
    #[serde(default)]
    vote_count: Option<u64>,
}

// сырая запись сезона в ответе деталей TMDB
#[derive(Debug, Deserialize)]
struct TmdbRawSeason {
    season_number: Option<u32>,
    air_date: Option<String>,
    episode_count: Option<u32>,
}

/// краткая информация о сезоне сериала
#[derive(Debug, Clone, Serialize)]
pub struct SeasonSummary {
    pub season_number: u32,
    pub year: Option<String>,
    pub episode_count: Option<u32>,
}

/// элемент результатов поиска
#[derive(Debug, Clone, Serialize)]
pub struct SearchResultItem {
    pub id: u64,
    pub media_type: String, // тип: "movie", "tv" или "person"
    pub title: String,
    pub original_title: Option<String>,
    pub year: Option<String>,
    pub rating: f64,
    pub poster_url: Option<String>,
    pub subtitle: Option<String>,
}

/// постраничный ответ поиска для search.js
#[derive(Debug, Clone, Serialize)]
pub struct SearchResponse {
    pub query: String,
    pub mode: String, // режим: "titles" или "person"
    pub page: u32,
    pub total_pages: u32,
    pub total_results: u64,
    pub items: Vec<SearchResultItem>,
}

// извлекает английское название тайтла: при original_language=en берет оригинал, иначе ищет перевод en (US -> GB -> любой en)
fn extract_english_title(raw: &TmdbRawDetails, media_type: &str) -> Option<String> {
    if raw
        .original_language
        .as_deref()
        .is_some_and(|lang| lang.eq_ignore_ascii_case("en"))
    {
        let orig = if media_type == "tv" {
            raw.original_name
                .as_deref()
                .or(raw.original_title.as_deref())
        } else {
            raw.original_title
                .as_deref()
                .or(raw.original_name.as_deref())
        };
        if let Some(text) = orig.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(text.to_string());
        }
    }

    let entries = raw
        .translations
        .as_ref()
        .and_then(|t| t.translations.as_deref())?;

    let mut best: Option<(u8, String)> = None;
    for item in entries {
        if !item
            .iso_639_1
            .as_deref()
            .is_some_and(|lang| lang.eq_ignore_ascii_case("en"))
        {
            continue;
        }
        let Some(data) = item.data.as_ref() else {
            continue;
        };
        let raw_name = if media_type == "tv" {
            data.name.as_deref().or(data.title.as_deref())
        } else {
            data.title.as_deref().or(data.name.as_deref())
        };
        let Some(name) = raw_name.map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };

        let priority = match item.iso_3166_1.as_deref() {
            Some(c) if c.eq_ignore_ascii_case("US") => 0,
            Some(c) if c.eq_ignore_ascii_case("GB") => 1,
            _ => 2,
        };

        if best.as_ref().is_none_or(|(p, _)| priority < *p) {
            best = Some((priority, name.to_string()));
            if priority == 0 {
                break;
            }
        }
    }

    best.map(|(_, name)| name)
}

// возвращает текущий unix-timestamp в миллисекундах для обхода кеша прокси Lampac
fn refresh_nonce() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

// выполняет GET к TMDB/CUB через прокси Lampac и разбирает JSON, единый путь для всех запросов
async fn get_tmdb_json<T: DeserializeOwned>(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    endpoint: &str,
    extra_query: &str,
    err_ctx: &str,
    force_refresh: bool,
) -> Result<T, String> {
    let mut query = if extra_query.is_empty() {
        format!("api_key={api_key}&language=ru-RU")
    } else {
        format!("api_key={api_key}&language=ru-RU&{extra_query}")
    };
    if force_refresh {
        // уникальный параметр меняет ключ кеша прокси Lampac, не отключая обычное кеширование
        query.push_str(&format!("&_r={}", refresh_nonce()));
    }
    let url = api_url(base_url, endpoint, &query);

    let mut req = client
        .get(&url)
        .header(reqwest::header::ACCEPT_ENCODING, "identity");
    if force_refresh {
        req = req.header(reqwest::header::CACHE_CONTROL, "no-cache");
    }

    let body = req
        .send()
        .await
        .map_err(|e| {
            i18n::tf(
                "backend.tmdb.err_request",
                &[("ctx", &err_ctx), ("err", &format_err(&e))],
            )
        })?
        .error_for_status()
        .map_err(|e| {
            i18n::tf(
                "backend.tmdb.err_response",
                &[("ctx", &err_ctx), ("err", &format_err(&e))],
            )
        })?
        .text()
        .await
        .map_err(|e| format_err(&e))?;

    serde_json::from_str(&body)
        .map_err(|e| i18n::tf("backend.tmdb.err_json", &[("ctx", &err_ctx), ("err", &e)]))
}

// извлекает четырехзначный год из даты формата YYYY-MM-DD, некорректная или пустая дата дает None
fn extract_year(date: Option<&str>) -> Option<String> {
    date.and_then(|d| d.get(..4))
        .filter(|y| y.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_string)
}

// запрашивает одну подборку TMDB и приводит элементы к MediaCard, отбрасывая персон
async fn fetch_list(
    client: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    endpoint: &str,
    forced_type: Option<&str>,
    force_refresh: bool,
) -> Result<Vec<MediaCard>, String> {
    let parsed: TmdbListResponse = get_tmdb_json(
        client,
        base_url,
        api_key,
        endpoint,
        "page=1",
        endpoint,
        force_refresh,
    )
    .await?;

    let items = parsed
        .results
        .into_iter()
        .filter_map(|item| {
            let media_type = forced_type
                .map(str::to_string)
                .or(item.media_type)
                .unwrap_or_else(|| "movie".to_string());

            if media_type == "person" {
                return None;
            }

            let title = item
                .title
                .or(item.name)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("#{}", item.id));

            let original_title = item
                .original_title
                .or(item.original_name)
                .unwrap_or_else(|| title.clone());

            let date = item.release_date.or(item.first_air_date);
            let year = extract_year(date.as_deref());

            let poster_url = item
                .poster_path
                .filter(|p| !p.is_empty())
                .map(|p| media_image_url(base_url, "w300", &p));

            Some(MediaCard {
                id: item.id,
                media_type,
                title,
                original_title,
                year,
                rating: item.vote_average.unwrap_or(0.0),
                overview: item.overview.unwrap_or_default(),
                poster_url,
            })
        })
        .collect();

    Ok(items)
}

/// читает listen.scheme/listen.ip/listen.port из config/init.conf (с поддержкой JSONC) и собирает базовый URL Lampac
pub fn lampac_base_url() -> String {
    let fallback = "http://127.0.0.1:9118".to_string();
    let Ok(cfg_dir) = runtime::config_dir() else {
        return fallback;
    };
    let Ok(raw) = std::fs::read_to_string(cfg_dir.join("init.conf")) else {
        return fallback;
    };
    let cleaned = strip_jsonc(raw.trim_start_matches('\u{feff}'));
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&cleaned) else {
        return fallback;
    };

    let listen = &json["listen"];
    let scheme = listen["scheme"].as_str().unwrap_or("http");
    let raw_ip = listen["ip"].as_str().unwrap_or("127.0.0.1").trim();
    // широкие адреса привязки заменяем на localhost, так как Pluck обращается к Lampac локально
    let ip = match raw_ip {
        "" | "any" | "0.0.0.0" | "*" | "::" => "127.0.0.1",
        other => other,
    };
    let port = listen["port"].as_u64().unwrap_or(9118);

    format!("{scheme}://{ip}:{port}")
}

// убирает комментарии // и /* */ и висячие запятые, не трогая содержимое строк
fn strip_jsonc(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut no_comments = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_str = false;

    while i < bytes.len() {
        if in_str {
            no_comments.push(bytes[i]);
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += 1;
                no_comments.push(bytes[i]);
            } else if bytes[i] == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }

        if bytes[i] == b'"' {
            in_str = true;
            no_comments.push(bytes[i]);
            i += 1;
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            no_comments.push(bytes[i]);
            i += 1;
        }
    }

    let mut out = Vec::with_capacity(no_comments.len());
    let mut j = 0;
    in_str = false;

    while j < no_comments.len() {
        if in_str {
            out.push(no_comments[j]);
            if no_comments[j] == b'\\' && j + 1 < no_comments.len() {
                j += 1;
                out.push(no_comments[j]);
            } else if no_comments[j] == b'"' {
                in_str = false;
            }
            j += 1;
            continue;
        }

        if no_comments[j] == b'"' {
            in_str = true;
            out.push(no_comments[j]);
            j += 1;
        } else if no_comments[j] == b',' {
            // висячую запятую перед закрывающей скобкой или квадратной скобкой отбрасываем
            let mut k = j + 1;
            while k < no_comments.len() && no_comments[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < no_comments.len() && (no_comments[k] == b'}' || no_comments[k] == b']') {
                j += 1;
                continue;
            }
            out.push(no_comments[j]);
            j += 1;
        } else {
            out.push(no_comments[j]);
            j += 1;
        }
    }

    String::from_utf8_lossy(&out).into_owned()
}

// percent-кодирование query-параметров без внешних зависимостей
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

// элемент known_for в ответе поиска персон (фильм или сериал)
#[derive(Debug, Deserialize)]
struct TmdbKnownFor {
    title: Option<String>,
    name: Option<String>,
}

// сырой элемент поиска TMDB (тайтл или персона)
#[derive(Debug, Deserialize)]
struct TmdbRawSearchItem {
    id: u64,
    media_type: Option<String>,
    title: Option<String>,
    name: Option<String>,
    original_title: Option<String>,
    original_name: Option<String>,
    release_date: Option<String>,
    first_air_date: Option<String>,
    vote_average: Option<f64>,
    poster_path: Option<String>,
    profile_path: Option<String>,
    known_for_department: Option<String>,
    known_for: Option<Vec<TmdbKnownFor>>,
}

// сырой постраничный ответ поиска TMDB
#[derive(Debug, Deserialize)]
struct TmdbRawSearchPage {
    page: Option<u32>,
    total_pages: Option<u32>,
    total_results: Option<u64>,
    results: Option<Vec<TmdbRawSearchItem>>,
}

// объединяет дубли работ по (тип, id), склеивает роли и сортирует по популярности и числу голосов
fn normalize_person_credits(
    raw: Vec<TmdbRawPersonCredit>,
    base_url: &str,
    is_crew: bool,
) -> Vec<PersonCredit> {
    let mut map: std::collections::HashMap<(String, u64), PersonCredit> =
        std::collections::HashMap::new();

    for entry in raw {
        let mtype = entry.media_type.unwrap_or_default();
        if mtype != "movie" && mtype != "tv" {
            continue;
        }

        let role = if is_crew {
            entry.job.unwrap_or_default()
        } else {
            entry.character.unwrap_or_default()
        }
        .trim()
        .to_string();

        let key = (mtype.clone(), entry.id);
        if let Some(existing) = map.get_mut(&key) {
            // одинаковые работы с разными ролями схлопываем в одну запись
            if !role.is_empty()
                && !existing
                    .role
                    .split(", ")
                    .any(|r| r.eq_ignore_ascii_case(&role))
            {
                if existing.role.is_empty() {
                    existing.role = role;
                } else {
                    existing.role.push_str(", ");
                    existing.role.push_str(&role);
                }
            }
            continue;
        }

        let title = entry
            .title
            .or(entry.name)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("#{}", entry.id));

        let date = entry.release_date.or(entry.first_air_date);
        let year = extract_year(date.as_deref());

        let poster_url = entry
            .poster_path
            .filter(|p| !p.is_empty())
            .map(|p| media_image_url(base_url, "w342", &p));

        map.insert(
            key,
            PersonCredit {
                id: entry.id,
                media_type: mtype,
                title,
                year,
                rating: entry.vote_average.unwrap_or(0.0),
                vote_count: entry.vote_count.unwrap_or(0),
                popularity: entry.popularity.unwrap_or(0.0),
                role,
                poster_url,
            },
        );
    }

    let mut list: Vec<PersonCredit> = map.into_values().collect();
    list.sort_by(|a, b| {
        b.popularity
            .partial_cmp(&a.popularity)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.vote_count.cmp(&a.vote_count))
    });
    list
}

// ищет в app.min.js конструкцию return с 32 hex-символами без зависимости от regex
fn extract_tmdb_key(js: &str) -> Option<String> {
    let bytes = js.as_bytes();
    let mut pos = 0;

    while let Some(rel) = js[pos..].find("return") {
        let start = pos + rel;
        let mut i = start + "return".len();
        pos = i;

        if start > 0 {
            let prev = bytes[start - 1];
            if prev.is_ascii_alphanumeric() || prev == b'_' || prev == b'$' {
                continue;
            }
        }

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let quote = bytes[i];
        if quote != b'\'' && quote != b'"' {
            continue;
        }
        i += 1;

        if i + 32 >= bytes.len() {
            continue;
        }

        let candidate = &bytes[i..i + 32];
        if bytes[i + 32] == quote
            && candidate
                .iter()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return String::from_utf8(candidate.to_vec()).ok();
        }
    }

    None
}

/// создает клиент для локального health-check без прокси и без переходов по редиректам
pub fn build_probe_client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()
        .expect("failed to build probe client")
}

/// проверяет доступность Lampac запросом /version?type=hash
pub async fn probe_once(
    client: &reqwest::Client,
    base_url: &str,
) -> Result<reqwest::StatusCode, reqwest::Error> {
    let url = format!("{base_url}/version?type=hash");
    let resp = client
        .get(&url)
        .header(reqwest::header::ACCEPT_ENCODING, "identity")
        .send()
        .await?;
    Ok(resp.status())
}

/// разворачивает цепочку source() ошибки в строку через " -> " для понятных сообщений
pub fn format_err(err: &dyn Error) -> String {
    let mut parts = vec![err.to_string()];
    let mut cur = err.source();
    while let Some(src) = cur {
        parts.push(src.to_string());
        cur = src.source();
    }
    parts.join(" -> ")
}
