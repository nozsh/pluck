// сборка Tauri-приложения Pluck: регистрация общего состояния, IPC-команд для фронтенда (frontend/js)
// и связывание модулей runtime, server, single_instance, deep_link, tmdb, sync, video, config, updater, vlc, stills и external

mod config;
mod deep_link;
mod external;
mod i18n;
mod notify;
mod runtime;
mod server;
mod shazam;
mod single_instance;
mod stills;
mod sync;
mod tmdb;
mod updater;
mod video;
mod vlc;

use serde::Serialize;
use tauri::{Emitter, Manager, RunEvent};

// снимок состояния рантайма и сервера для get_runtime_status (статус-бейдж и страница обновлений в store.js)
#[derive(Debug, Serialize)]
struct RuntimeStatus {
    dotnet: runtime::ComponentState,
    lampac: runtime::ComponentState,
    max_versions: usize,
    server_phase: server::ServerPhase,
    app_version: String,
    app_repository: String,
}

// объединенный ответ check_updates: обновления .NET/Lampac (runtime.rs) и самого приложения (updater.rs)
#[derive(Debug, Serialize)]
struct FullUpdatesReport {
    #[serde(flatten)]
    runtime: runtime::UpdatesReport,
    app: updater::AppUpdateInfo,
}

// разворачивает и фокусирует главное окно на основном потоке UI при повторном запуске приложения
fn focus_main_window(app: &tauri::AppHandle) {
    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let window = app_handle
            .get_webview_window("main")
            .or_else(|| app_handle.webview_windows().into_values().next());
        let Some(window) = window else {
            return;
        };
        if window.is_minimized().unwrap_or(false) {
            let _ = window.unminimize();
        }
        let _ = window.show();
        let _ = window.set_focus();
    });
}

// удаляет устаревшие системные папки WebView по identifier из tauri.conf.json до создания окна,
// не затрагивая app_config_dir (где tauri-plugin-window-state хранит размер окна)
fn cleanup_legacy_webview_dirs(app: &tauri::AppHandle, webview_dir: &std::path::Path) {
    let identifier = app.config().identifier.as_str();
    if identifier.is_empty() {
        return;
    }

    let config_dir = app.path().app_config_dir().ok();
    let config_canon = config_dir
        .as_deref()
        .and_then(|p| std::fs::canonicalize(p).ok());

    let app_dir = runtime::app_dir().ok();
    let app_canon = app_dir
        .as_deref()
        .and_then(|p| std::fs::canonicalize(p).ok());
    let webview_canon = std::fs::canonicalize(webview_dir).ok();

    let mut candidates = std::collections::HashSet::new();
    if let Ok(dir) = app.path().app_local_data_dir() {
        candidates.insert(dir);
    }
    if let Ok(dir) = app.path().app_cache_dir() {
        candidates.insert(dir);
    }

    for dir in candidates {
        if !dir.exists() {
            continue;
        }
        // защитная проверка: удаляем только папку, чье имя точно совпадает с identifier
        if dir.file_name().and_then(|n| n.to_str()) != Some(identifier) {
            continue;
        }

        let dir_canon = std::fs::canonicalize(&dir).ok();

        // не трогаем app_config_dir, чтобы сохранить .window-state.json от tauri-plugin-window-state
        let is_config_dir = config_dir.as_deref() == Some(dir.as_path())
            || (config_canon.is_some() && config_canon == dir_canon);
        if is_config_dir {
            continue;
        }

        // не удаляем папку, если сам бинарник или новый webview/ лежат внутри нее
        let overlaps_app = app_dir.as_deref().is_some_and(|p| p.starts_with(&dir))
            || webview_dir.starts_with(&dir)
            || dir_canon.as_deref().is_some_and(|dc| {
                app_canon.as_deref().is_some_and(|ac| ac.starts_with(dc))
                    || webview_canon
                        .as_deref()
                        .is_some_and(|wc| wc.starts_with(dc))
            });
        if overlaps_app {
            continue;
        }

        if let Err(err) = std::fs::remove_dir_all(&dir) {
            eprintln!(
                "[webview] не удалось удалить старую системную папку {}: {err}",
                dir.display()
            );
        }
    }
}

// создает главное окно из конфига tauri.conf.json с профилем WebView в папке webview/ рядом с бинарником
fn create_main_window(
    app: &tauri::App,
    webview_dir: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let window_config =
        app.config().app.windows.first().cloned().ok_or_else(|| {
            std::io::Error::other("missing main window config in tauri.conf.json")
        })?;

    std::fs::create_dir_all(webview_dir)?;

    tauri::WebviewWindowBuilder::from_config(app, &window_config)?
        .data_directory(webview_dir.to_path_buf())
        .build()?;

    Ok(())
}

// очищает кеш и хранилище активного WebView через API движка без удаления заблокированной папки webview/
fn clear_webview_cache(app: &tauri::AppHandle) {
    let window = app
        .get_webview_window("main")
        .or_else(|| app.webview_windows().into_values().next());
    if let Some(window) = window {
        if let Err(err) = window.clear_all_browsing_data() {
            eprintln!("[webview] не удалось очистить данные WebView: {err}");
        }
    }
}

// оборачивает обновление или откат .NET/Lampac: если активная версия изменилась, сбрасывает кеш ключа TMDB
// и перезапускает запущенный Lampac, либо переносит симлинки на новую версию при остановленном сервере
async fn run_and_restart<F, Fut>(
    app: tauri::AppHandle,
    server_state: &server::LampacState,
    tmdb_state: &tmdb::TmdbState,
    op: F,
) -> Result<String, String>
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<String, String>>,
{
    let before = runtime::load_state().ok();
    let mut msg = op().await?;
    let after = runtime::load_state().ok();

    let changed = match (before, after) {
        (Some(b), Some(a)) => {
            b.dotnet.current != a.dotnet.current || b.lampac.current != a.lampac.current
        }
        _ => true,
    };

    if changed {
        tmdb_state.clear_key_cache();
        if server_state.is_active() {
            let _ = server_state.stop(Some(&app));
            let start_msg = server_state.start(app)?;
            msg.push_str(&i18n::tf(
                "backend.lib.restarted_suffix",
                &[("msg", &start_msg)],
            ));
        } else {
            runtime::sync_active_lampac_links_from_state()?;
        }
    }

    Ok(msg)
}

/// отдает активный словарь локализации для frontend/js/i18n.js
#[tauri::command]
fn get_i18n_bundle() -> i18n::I18nBundlePayload {
    i18n::bundle_payload()
}

/// возвращает отложенный deep-link после холодного старта и помечает UI готовым к событиям deep-link (router.js)
#[tauri::command]
fn take_pending_deep_link(
    app: tauri::AppHandle,
    state: tauri::State<'_, deep_link::DeepLinkState>,
) -> Option<deep_link::DeepLinkTarget> {
    state.take_pending(&app)
}

/// возвращает текущие версии .NET/Lampac, лимит версий, фазу сервера, версию и репозиторий приложения (store.js)
#[tauri::command]
fn get_runtime_status(
    state: tauri::State<'_, server::LampacState>,
) -> Result<RuntimeStatus, String> {
    let rs = runtime::load_state()?;
    Ok(RuntimeStatus {
        dotnet: rs.dotnet,
        lampac: rs.lampac,
        max_versions: runtime::MAX_STORED_VERSIONS,
        server_phase: state.phase(),
        app_version: updater::current_version().to_string(),
        app_repository: updater::repository_url().to_string(),
    })
}

/// параллельно проверяет обновления .NET/Lampac и приложения; результат кешируется store.js для страницы обновлений
#[tauri::command]
async fn check_updates() -> Result<FullUpdatesReport, String> {
    let app_task = tokio::task::spawn(updater::check_app_update());
    let runtime = runtime::check_updates().await?;
    let app = app_task
        .await
        .map_err(|e| i18n::tf("backend.lib.err_app_check", &[("err", &e)]))?;
    Ok(FullUpdatesReport { runtime, app })
}

/// скачивает и применяет обновление Pluck: останавливает Lampac, подменяет бинарник и перезапускает приложение
#[tauri::command]
async fn update_app(
    app: tauri::AppHandle,
    server_state: tauri::State<'_, server::LampacState>,
) -> Result<String, String> {
    let app_cb = app.clone();
    // прогресс скачивания и распаковки уходит во фронтенд событием runtime-progress
    let prepared = updater::prepare_app_update(move |ev| {
        let _ = app_cb.emit("runtime-progress", ev);
    })
    .await?;

    let Some(prepared) = prepared else {
        return Ok(i18n::tf(
            "backend.lib.app_up_to_date",
            &[("version", &updater::current_version())],
        ));
    };

    let _ = app.emit(
        "runtime-progress",
        updater::installing_progress(&prepared.version),
    );

    // при обновлении останавливаем Lampac, чтобы подменить бинарник без блокировки файлов
    let was_active = server_state.is_active();
    if was_active {
        let _ = server_state.stop(Some(&app));
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }

    let version = prepared.version.clone();
    let exe_path = match updater::apply_prepared_update(prepared) {
        Ok(path) => path,
        Err(err) => {
            if was_active {
                let _ = server_state.start(app);
            }
            return Err(err);
        }
    };

    let app_exit = app.clone();
    tauri::async_runtime::spawn(async move {
        // выходим после короткой задержки, чтобы UI успел получить ответ команды
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        // освобождаем сокет/pipe до запуска нового бинарника, чтобы он не закрылся как дубль
        app_exit
            .state::<single_instance::SingleInstanceState>()
            .release();
        if let Err(err) = updater::spawn_restarted(&exe_path) {
            eprintln!("[updater] не удалось перезапустить приложение: {err}");
            return;
        }
        app_exit.exit(0);
    });

    Ok(i18n::tf(
        "backend.lib.app_updated_restarting",
        &[("version", &version)],
    ))
}

/// отдает буфер последних логов Lampac для первичного наполнения консоли в store.js
#[tauri::command]
fn get_server_logs(state: tauri::State<'_, server::LampacState>) -> Vec<String> {
    state.recent_logs()
}

/// устанавливает или обновляет .NET 10 и перезапускает Lampac при смене версии (страница update.js)
#[tauri::command]
async fn update_dotnet(
    app: tauri::AppHandle,
    server_state: tauri::State<'_, server::LampacState>,
    tmdb_state: tauri::State<'_, tmdb::TmdbState>,
) -> Result<String, String> {
    let app_cb = app.clone();
    run_and_restart(app, server_state.inner(), tmdb_state.inner(), move || {
        runtime::update_dotnet(move |ev| {
            let _ = app_cb.emit("runtime-progress", ev);
        })
    })
    .await
}

/// откатывает .NET к предыдущей версии и перезапускает Lampac (страница update.js)
#[tauri::command]
async fn downgrade_dotnet(
    app: tauri::AppHandle,
    server_state: tauri::State<'_, server::LampacState>,
    tmdb_state: tauri::State<'_, tmdb::TmdbState>,
) -> Result<String, String> {
    let app_cb = app.clone();
    run_and_restart(app, server_state.inner(), tmdb_state.inner(), move || {
        runtime::downgrade_dotnet(move |ev| {
            let _ = app_cb.emit("runtime-progress", ev);
        })
    })
    .await
}

/// обновляет Lampac до последнего релиза GitHub и перезапускает сервер (страница update.js)
#[tauri::command]
async fn update_lampac(
    app: tauri::AppHandle,
    server_state: tauri::State<'_, server::LampacState>,
    tmdb_state: tauri::State<'_, tmdb::TmdbState>,
) -> Result<String, String> {
    let app_cb = app.clone();
    run_and_restart(app, server_state.inner(), tmdb_state.inner(), move || {
        runtime::update_lampac(move |ev| {
            let _ = app_cb.emit("runtime-progress", ev);
        })
    })
    .await
}

/// откатывает Lampac к предыдущей версии и перезапускает сервер (страница update.js)
#[tauri::command]
async fn downgrade_lampac(
    app: tauri::AppHandle,
    server_state: tauri::State<'_, server::LampacState>,
    tmdb_state: tauri::State<'_, tmdb::TmdbState>,
) -> Result<String, String> {
    let app_cb = app.clone();
    run_and_restart(app, server_state.inner(), tmdb_state.inner(), move || {
        runtime::downgrade_lampac(move |ev| {
            let _ = app_cb.emit("runtime-progress", ev);
        })
    })
    .await
}

/// запускает процесс Lampac через server.rs (кнопка старта на update.js)
#[tauri::command]
fn start_lampac(
    app: tauri::AppHandle,
    state: tauri::State<'_, server::LampacState>,
) -> Result<String, String> {
    state.start(app)
}

/// останавливает процесс Lampac (кнопка остановки на update.js)
#[tauri::command]
fn stop_lampac(
    app: tauri::AppHandle,
    state: tauri::State<'_, server::LampacState>,
) -> Result<String, String> {
    state.stop(Some(&app))
}

/// возвращает подборки TMDB для главной страницы; требует запущенный Lampac
#[tauri::command]
async fn get_home_feed(
    force_refresh: Option<bool>,
    server_state: tauri::State<'_, server::LampacState>,
    tmdb_state: tauri::State<'_, tmdb::TmdbState>,
) -> Result<tmdb::HomeFeed, String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    tmdb_state
        .fetch_home_feed(force_refresh.unwrap_or(false))
        .await
}

/// загружает метаданные фильма или сериала для страницы title.js
#[tauri::command]
async fn get_media_details(
    media_type: String,
    id: u64,
    force_refresh: Option<bool>,
    server_state: tauri::State<'_, server::LampacState>,
    tmdb_state: tauri::State<'_, tmdb::TmdbState>,
) -> Result<tmdb::MediaDetails, String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    tmdb_state
        .fetch_media_details(&media_type, id, force_refresh.unwrap_or(false))
        .await
}

/// загружает части коллекции фильма для виджета "Из серии" на странице title.js
#[tauri::command]
async fn get_media_collection(
    collection_id: u64,
    server_state: tauri::State<'_, server::LampacState>,
    tmdb_state: tauri::State<'_, tmdb::TmdbState>,
) -> Result<Vec<tmdb::CollectionPart>, String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    tmdb_state.fetch_collection(collection_id).await
}

/// собирает озвучки и источники видео по всем балансерам Lampac для video-tab.js и player.js
#[tauri::command]
async fn get_video_sources(
    query: video::VideoQuery,
    server_state: tauri::State<'_, server::LampacState>,
) -> Result<video::VideoFeed, String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    video::fetch_video_sources(query).await
}

/// разрешает выбранный источник в конкретный поток (play/call/voice) для player.js
#[tauri::command]
async fn resolve_video_stream(
    method: String,
    url: String,
    episode: Option<u32>,
    qualities: Vec<video::QualityOption>,
    subtitles: Vec<video::SubtitleOption>,
    subtitles_call: Option<String>,
) -> Result<video::ResolvedStream, String> {
    video::resolve_video_stream(method, url, episode, qualities, subtitles, subtitles_call).await
}

/// определяет HLS или прямой поток по ответу сервера без Range-запроса (player.js)
#[tauri::command]
async fn probe_stream(url: String) -> video::StreamProbe {
    video::probe_stream(url).await
}

/// скачивает внешние субтитры и конвертирует их в WebVTT для subtitles.js
#[tauri::command]
async fn fetch_subtitle_vtt(url: String) -> Result<String, String> {
    video::fetch_subtitle_vtt(url).await
}

/// возвращает список "Смотрю" из хранилища Lampac для store.js
#[tauri::command]
async fn get_watching_list(
    server_state: tauri::State<'_, server::LampacState>,
    sync_state: tauri::State<'_, sync::SyncState>,
) -> Result<Vec<sync::WatchingItem>, String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    sync_state.get_watching_list().await
}

/// возвращает прогресс, статус просмотра и таймкоды тайтла для title.js
#[tauri::command]
async fn get_title_sync(
    media_type: String,
    id: u64,
    server_state: tauri::State<'_, server::LampacState>,
    sync_state: tauri::State<'_, sync::SyncState>,
) -> Result<sync::TitleSyncState, String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    sync_state.get_title_sync(&media_type, id).await
}

/// сохраняет позицию просмотра и обновляет списки просмотра; используется progress.js и vlc-bridge.js
#[tauri::command]
async fn commit_watch_progress(
    payload: sync::WatchProgressPayload,
    server_state: tauri::State<'_, server::LampacState>,
    sync_state: tauri::State<'_, sync::SyncState>,
) -> Result<sync::TitleSyncState, String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    sync_state.commit_watch_progress(payload).await
}

/// возвращает список "Просмотрено" для store.js
#[tauri::command]
async fn get_viewed_list(
    server_state: tauri::State<'_, server::LampacState>,
    sync_state: tauri::State<'_, sync::SyncState>,
) -> Result<Vec<sync::ViewedItem>, String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    sync_state.get_viewed_list().await
}

/// возвращает список "Потом" для store.js
#[tauri::command]
async fn get_later_list(
    server_state: tauri::State<'_, server::LampacState>,
    sync_state: tauri::State<'_, sync::SyncState>,
) -> Result<Vec<sync::LaterItem>, String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    sync_state.get_later_list().await
}

/// помечает тайтл просмотренным и убирает из списка "Смотрю" (root.js, title.js)
#[tauri::command]
async fn mark_title_viewed(
    payload: sync::TitleMetaPayload,
    server_state: tauri::State<'_, server::LampacState>,
    sync_state: tauri::State<'_, sync::SyncState>,
) -> Result<(), String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    sync_state.mark_viewed(payload).await
}

/// добавляет тайтл в список "Потом" (title.js)
#[tauri::command]
async fn add_to_later(
    payload: sync::TitleMetaPayload,
    server_state: tauri::State<'_, server::LampacState>,
    sync_state: tauri::State<'_, sync::SyncState>,
) -> Result<(), String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    sync_state.add_later(payload).await
}

/// удаляет тайтл из списка просмотренных (root.js)
#[tauri::command]
async fn remove_from_viewed(
    media_type: String,
    id: u64,
    server_state: tauri::State<'_, server::LampacState>,
    sync_state: tauri::State<'_, sync::SyncState>,
) -> Result<(), String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    sync_state.remove_viewed(&media_type, id).await
}

/// удаляет тайтл из списка "Смотрю" (root.js, title.js)
#[tauri::command]
async fn remove_from_watching(
    media_type: String,
    id: u64,
    server_state: tauri::State<'_, server::LampacState>,
    sync_state: tauri::State<'_, sync::SyncState>,
) -> Result<(), String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    sync_state.remove_watching(&media_type, id).await
}

/// удаляет тайтл из списка "Потом" (title.js)
#[tauri::command]
async fn remove_from_later(
    media_type: String,
    id: u64,
    server_state: tauri::State<'_, server::LampacState>,
    sync_state: tauri::State<'_, sync::SyncState>,
) -> Result<(), String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    sync_state.remove_later(&media_type, id).await
}

/// возвращает тайтл из "Просмотрено" в "Смотрю" (root.js)
#[tauri::command]
async fn return_to_watching(
    media_type: String,
    id: u64,
    server_state: tauri::State<'_, server::LampacState>,
    sync_state: tauri::State<'_, sync::SyncState>,
) -> Result<(), String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    sync_state.return_to_watching(&media_type, id).await
}

/// ищет тайтлы или персон через TMDB-прокси Lampac для search.js
#[tauri::command]
async fn search_tmdb(
    query: String,
    page: Option<u32>,
    force_refresh: Option<bool>,
    server_state: tauri::State<'_, server::LampacState>,
    tmdb_state: tauri::State<'_, tmdb::TmdbState>,
) -> Result<tmdb::SearchResponse, String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    tmdb_state
        .search(&query, page.unwrap_or(1), force_refresh.unwrap_or(false))
        .await
}

/// загружает биографию и фильмографию персоны для person.js
#[tauri::command]
async fn get_person_details(
    id: u64,
    force_refresh: Option<bool>,
    server_state: tauri::State<'_, server::LampacState>,
    tmdb_state: tauri::State<'_, tmdb::TmdbState>,
) -> Result<tmdb::PersonDetails, String> {
    if !server_state.is_active() {
        return Err(i18n::t("backend.lib.err_server_not_running"));
    }
    tmdb_state
        .fetch_person_details(id, force_refresh.unwrap_or(false))
        .await
}

/// читает общие настройки приложения из config/app.json (при отсутствии файла возвращает дефолты)
#[tauri::command]
fn get_app_settings() -> config::AppSettings {
    config::load_app_settings()
}

/// частично обновляет настройки приложения в config/app.json (config.js)
#[tauri::command]
fn update_app_settings(patch: serde_json::Value) -> Result<config::AppSettings, String> {
    config::update_app_settings(patch)
}

/// читает пользовательский config/init.conf, создавая его из шаблона при первом запуске (config.js)
#[tauri::command]
fn get_init_conf() -> Result<String, String> {
    config::read_init_conf()
}

/// валидирует и атомарно сохраняет init.conf, затем перезапускает Lampac (config.js)
#[tauri::command]
async fn save_init_conf(
    content: String,
    app: tauri::AppHandle,
    server_state: tauri::State<'_, server::LampacState>,
) -> Result<String, String> {
    config::validate_init_conf(&content)?;

    // Lampac читает init.conf только при старте, поэтому останавливаем сервер перед записью
    if server_state.is_active() {
        let _ = stop_lampac(app.clone(), server_state.clone());
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }

    config::save_init_conf(&content)?;
    start_lampac(app, server_state)
}

/// скачивает актуальный configs/init.conf.default из репозитория, перезаписывает config/init.conf и перезапускает Lampac (config.js)
#[tauri::command]
async fn download_default_init_conf(
    app: tauri::AppHandle,
    server_state: tauri::State<'_, server::LampacState>,
) -> Result<config::DownloadedInitConf, String> {
    // сначала скачиваем и валидируем в памяти, чтобы при ошибке сети не трогать сервер и рабочий конфиг
    let downloaded = config::fetch_default_init_conf().await?;

    if server_state.is_active() {
        let _ = stop_lampac(app.clone(), server_state.clone());
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }

    config::save_init_conf(&downloaded)?;
    let content = config::read_init_conf()?;
    let message = start_lampac(app, server_state)?;

    Ok(config::DownloadedInitConf { content, message })
}

/// считает размер и число файлов в data/ (cache, database и остальное) для config.js
#[tauri::command]
fn get_data_stats() -> Result<config::DataStats, String> {
    config::get_data_stats()
}

/// останавливает Lampac, очищает выбранную область data/ (cache/database/all) и запускает сервер заново (config.js)
#[tauri::command]
async fn clear_lampac_data(
    scope: String,
    app: tauri::AppHandle,
    server_state: tauri::State<'_, server::LampacState>,
) -> Result<String, String> {
    if !matches!(scope.as_str(), "cache" | "database" | "all") {
        return Err(i18n::tf(
            "backend.lib.err_invalid_scope",
            &[("scope", &scope)],
        ));
    }

    // сначала останавливаем сервер, чтобы он не держал файлы data/ открытыми
    if server_state.is_active() {
        stop_lampac(app.clone(), server_state.clone())?;
    }

    tokio::time::sleep(std::time::Duration::from_millis(250)).await;

    let msg = config::clear_data_scope(&scope)?;

    // очищаем кеш и данные WebView штатным API движка, чтобы не конфликтовать с блокировкой файлов на Windows
    if matches!(scope.as_str(), "cache" | "all") {
        clear_webview_cache(&app);
        // даем движку WebView короткую паузу на сброс кеша перед повторным подсчетом get_data_stats во фронтенде
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }

    let start_msg = start_lampac(app, server_state)?;

    Ok(format!("{msg} · {start_msg}"))
}

/// инициализирует Tauri-приложение: проверяет единственность экземпляра, регистрирует состояние модулей,
/// чистит остатки самообновления, автостартует Lampac при наличии установленных .NET и Lampac и освобождает ресурсы при выходе
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // проверяем единственность экземпляра до создания окна и автостарта Lampac
    let single_instance = match single_instance::SingleInstanceState::acquire() {
        single_instance::AcquireOutcome::Primary(state) => state,
        single_instance::AcquireOutcome::Secondary => return,
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .manage(single_instance)
        .manage(deep_link::DeepLinkState::new())
        .manage(server::LampacState::default())
        .manage(tmdb::TmdbState::new())
        .manage(sync::SyncState::new())
        .manage(shazam::ShazamState::new())
        .setup(|app| {
            // сначала удаляем старые системные папки и поднимаем главное окно с профилем в webview/
            let webview_dir = runtime::webview_dir().map_err(std::io::Error::other)?;
            cleanup_legacy_webview_dirs(app.handle(), &webview_dir);
            create_main_window(app, &webview_dir)?;

            // регистрируем протокол pluck:// на Windows в фоне
            deep_link::register_protocol();

            // разбираем deep-link из аргументов холодного старта и буферизуем до готовности фронтенда
            let startup_args: Vec<String> = std::env::args_os()
                .skip(1)
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            app.state::<deep_link::DeepLinkState>()
                .handle_args(app.handle(), &startup_args);

            // запускаем слушатель повторных запусков: поднимаем окно и передаем возможный deep-link
            let focus_handle = app.handle().clone();
            app.state::<single_instance::SingleInstanceState>()
                .start_listener(move |args| {
                    focus_main_window(&focus_handle);
                    focus_handle
                        .state::<deep_link::DeepLinkState>()
                        .handle_args(&focus_handle, &args);
                });

            // чистим оставшиеся после прошлого самообновления .old/.new файлы рядом с бинарником
            updater::cleanup_old_binary();
            // создаем config/init.conf из шаблона при первом запуске, даже если Lampac еще не установлен
            if let Err(err) = config::ensure_user_init_conf() {
                eprintln!("[config] {err}");
            }
            // автостарт Lampac возможен только когда в state.json есть обе установленные версии
            if let Ok(rs) = runtime::load_state() {
                if rs.dotnet.current.is_some() && rs.lampac.current.is_some() {
                    let handle = app.handle().clone();
                    let state = app.state::<server::LampacState>();
                    if let Err(err) = state.start(handle) {
                        eprintln!("[autostart] {err}");
                    }
                }
            }
            Ok(())
        })
        // регистрируем все IPC-команды, доступные фронтенду через invoke
        .invoke_handler(tauri::generate_handler![
            get_i18n_bundle,
            take_pending_deep_link,
            get_runtime_status,
            get_server_logs,
            check_updates,
            update_dotnet,
            downgrade_dotnet,
            update_lampac,
            downgrade_lampac,
            start_lampac,
            stop_lampac,
            update_app,
            get_home_feed,
            get_media_details,
            get_media_collection,
            get_video_sources,
            resolve_video_stream,
            probe_stream,
            fetch_subtitle_vtt,
            get_watching_list,
            get_title_sync,
            commit_watch_progress,
            mark_title_viewed,
            get_viewed_list,
            get_later_list,
            add_to_later,
            remove_from_viewed,
            remove_from_watching,
            remove_from_later,
            return_to_watching,
            search_tmdb,
            get_person_details,
            get_app_settings,
            update_app_settings,
            get_init_conf,
            save_init_conf,
            download_default_init_conf,
            get_data_stats,
            clear_lampac_data,
            vlc::vlc_info,
            vlc::open_in_vlc,
            vlc::close_vlc_session,
            stills::save_still,
            stills::open_stills_dir,
            external::open_external_url,
            external::open_license,
            vlc::vlc_prepare_shazam,
            shazam::shazam_recognize,
            shazam::shazam_cancel,
            shazam::shazam_list_tracks,
            shazam::shazam_delete_track,
            shazam::shazam_clear_history,
            shazam::shazam_get_stats,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app_handle, event| {
            // при выходе приложения останавливаем Lampac и удаляем сокет/блокировку экземпляра
            if let RunEvent::Exit = event {
                let state = app_handle.state::<server::LampacState>();
                let _ = state.stop(None);
                app_handle.state::<shazam::ShazamState>().cancel_current();
                app_handle
                    .state::<single_instance::SingleInstanceState>()
                    .release();
            }
        });
}
