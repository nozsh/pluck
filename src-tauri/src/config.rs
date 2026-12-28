// работа с config/app.json, пользовательским config/init.conf и папкой data/ Lampac:
// настройки приложения, валидация и атомарная запись конфигов, статистика и очистка кеша и базы

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::i18n;

// встроенный шаблон init.conf, который копируется в config/ при первом запуске
const DEFAULT_INIT_CONF: &str = include_str!("../../configs/init.conf.default");

// сериализует конкурентные read-modify-write обновления config/app.json
static APP_SETTINGS_LOCK: Mutex<()> = Mutex::new(());

// при неверном типе значения или null возвращает Default только для этого поля, не ломая остальные настройки
fn deserialize_or_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(val).unwrap_or_default())
}

/// секция настроек Shazam в config/app.json
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ShazamAppSettings {
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub use_proxy: bool,
}

/// общие настройки приложения Pluck, хранящиеся в config/app.json
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    #[serde(default, deserialize_with = "deserialize_or_default")]
    pub shazam: ShazamAppSettings,
}

/// статистика по одной папке data/ (cache или database)
#[derive(Debug, Clone, Serialize)]
pub struct DataBucketInfo {
    pub name: String,
    pub bytes: u64,
    pub files: u64,
    pub exists: bool,
}

/// сводка по data/: размеры cache, database и прочих файлов для страницы настроек
#[derive(Debug, Clone, Serialize)]
pub struct DataStats {
    pub data_dir: String,
    pub total_bytes: u64,
    pub total_files: u64,
    pub cache: DataBucketInfo,
    pub database: DataBucketInfo,
    pub other_bytes: u64,
    pub other_files: u64,
}

/// путь к файлу настроек приложения config/app.json рядом с бинарником
pub fn app_settings_path() -> Result<PathBuf, String> {
    Ok(crate::runtime::config_dir()?.join("app.json"))
}

/// безопасно читает config/app.json: при отсутствии файла, пустом содержимом или битом JSON возвращает дефолты
pub fn load_app_settings() -> AppSettings {
    let Ok(path) = app_settings_path() else {
        return AppSettings::default();
    };
    let Ok(raw) = fs::read_to_string(&path) else {
        return AppSettings::default();
    };
    if raw.trim().is_empty() {
        return AppSettings::default();
    }
    serde_json::from_str::<AppSettings>(&raw).unwrap_or_default()
}

// рекурсивно накладывает JSON-патч на текущий объект настроек
fn merge_json_patch(target: &mut serde_json::Value, patch: serde_json::Value) {
    match (target, patch) {
        (serde_json::Value::Object(t_map), serde_json::Value::Object(p_map)) => {
            for (k, v) in p_map {
                merge_json_patch(t_map.entry(k).or_insert(serde_json::Value::Null), v);
            }
        }
        (slot, value) => {
            *slot = value;
        }
    }
}

/// частично обновляет config/app.json, отсекая неизвестные поля и приводя схему к актуальному AppSettings
pub fn update_app_settings(patch: serde_json::Value) -> Result<AppSettings, String> {
    let _guard = APP_SETTINGS_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    let current = load_app_settings();
    let mut merged = serde_json::to_value(&current).unwrap_or_else(|_| serde_json::json!({}));
    if patch.is_object() {
        merge_json_patch(&mut merged, patch);
    }

    let next: AppSettings = serde_json::from_value(merged).unwrap_or_default();
    let mut content = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
    content.push('\n');

    let target = app_settings_path()?;
    atomic_write_via_tmp(&target, &content)?;
    Ok(next)
}

/// путь к пользовательскому файлу config/init.conf рядом с бинарником
pub fn user_init_conf_path() -> Result<PathBuf, String> {
    Ok(crate::runtime::config_dir()?.join("init.conf"))
}

/// путь к папке data/, куда Lampac складывает кеш и базы
pub fn data_dir_path() -> Result<PathBuf, String> {
    crate::runtime::data_dir()
}

/// создает config/init.conf из встроенного шаблона, если пользовательский файл еще отсутствует
pub fn ensure_user_init_conf() -> Result<PathBuf, String> {
    let target = user_init_conf_path()?;
    if target.is_file() {
        return Ok(target);
    }

    atomic_write_via_tmp(&target, DEFAULT_INIT_CONF)?;
    Ok(target)
}

/// читает init.conf для редактора на странице config.js
pub fn read_init_conf() -> Result<String, String> {
    let path = ensure_user_init_conf()?;
    fs::read_to_string(&path).map_err(|e| {
        i18n::tf(
            "backend.config.err_read_init_conf",
            &[("path", &path.display()), ("err", &e)],
        )
    })
}

/// проверяет, что init.conf - валидный JSON-объект без комментариев; дублирует проверку в config.js
pub fn validate_init_conf(content: &str) -> Result<(), String> {
    if let Some((kind, line, col)) = find_json_comment(content) {
        return Err(i18n::tf(
            "backend.config.err_comments_unsupported",
            &[("kind", &kind), ("line", &line), ("col", &col)],
        ));
    }

    let parsed: serde_json::Value = serde_json::from_str(content).map_err(|e| {
        i18n::tf(
            "backend.config.err_invalid_json",
            &[("line", &e.line()), ("col", &e.column()), ("err", &e)],
        )
    })?;

    if !parsed.is_object() {
        return Err(i18n::t("backend.config.err_root_object"));
    }

    Ok(())
}

// ищет комментарии // и /* */ вне строковых литералов, чтобы вернуть позицию для сообщения об ошибке
fn find_json_comment(input: &str) -> Option<(&'static str, usize, usize)> {
    let mut chars = input.chars().peekable();
    let mut in_string = false;
    let mut escape = false;
    let mut line = 1usize;
    let mut col = 1usize;

    while let Some(c) = chars.next() {
        if in_string {
            if escape {
                escape = false;
            } else if c == '\\' {
                escape = true;
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
        } else if c == '/' {
            match chars.peek().copied() {
                Some('/') => return Some(("//", line, col)),
                Some('*') => return Some(("/* ... */", line, col)),
                _ => {}
            }
        }

        if c == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }

    None
}

// определяет ошибку EXDEV при переносе временного файла между разными файловыми системами
fn is_cross_device(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        err.raw_os_error() == Some(18) // EXDEV
    }
    #[cfg(windows)]
    {
        err.raw_os_error() == Some(17) // ERROR_NOT_SAME_DEVICE
    }
    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

// атомарно пишет файл через временный файл в системном tmp; при EXDEV переносит через промежуточный файл рядом с целью
fn atomic_write_via_tmp(target: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            i18n::tf(
                "backend.config.err_create_dir",
                &[("path", &parent.display()), ("err", &e)],
            )
        })?;
    }

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config");
    let os_tmp = std::env::temp_dir().join(format!("pluck-{file_name}-{pid}-{stamp}.tmp"));

    let write_res = (|| -> Result<(), String> {
        let mut f = fs::File::create(&os_tmp).map_err(|e| {
            i18n::tf(
                "backend.config.err_create_temp_file",
                &[("path", &os_tmp.display()), ("err", &e)],
            )
        })?;
        f.write_all(content.as_bytes())
            .map_err(|e| i18n::tf("backend.config.err_write_temp_file", &[("err", &e)]))?;
        // sync_all перед rename гарантирует, что данные уже сброшены на диск
        f.sync_all()
            .map_err(|e| i18n::tf("backend.config.err_sync_temp_file", &[("err", &e)]))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&os_tmp);
        return Err(err);
    }

    match fs::rename(&os_tmp, target) {
        Ok(()) => Ok(()),
        Err(err) if is_cross_device(&err) => {
            let parent = target.parent().unwrap_or_else(|| Path::new("."));
            let same_fs_tmp = parent.join(format!(".{file_name}.{pid}.{stamp}.tmp"));

            let res = (|| -> Result<(), String> {
                fs::copy(&os_tmp, &same_fs_tmp)
                    .map_err(|e| i18n::tf("backend.config.err_copy_from_os_tmp", &[("err", &e)]))?;
                let f = fs::OpenOptions::new()
                    .write(true)
                    .open(&same_fs_tmp)
                    .map_err(|e| i18n::tf("backend.config.err_open_temp_file", &[("err", &e)]))?;
                f.sync_all()
                    .map_err(|e| i18n::tf("backend.config.err_sync_staged_file", &[("err", &e)]))?;
                drop(f);
                fs::rename(&same_fs_tmp, target).map_err(|e| {
                    i18n::tf(
                        "backend.config.err_atomic_replace",
                        &[("path", &target.display()), ("err", &e)],
                    )
                })?;
                Ok(())
            })();

            let _ = fs::remove_file(&os_tmp);
            if res.is_err() {
                let _ = fs::remove_file(&same_fs_tmp);
            }
            res
        }
        Err(err) => {
            let _ = fs::remove_file(&os_tmp);
            Err(i18n::tf(
                "backend.config.err_move_temp_file",
                &[("err", &err)],
            ))
        }
    }
}

/// валидирует и атомарно сохраняет init.conf; вызывается из save_init_conf в lib.rs
pub fn save_init_conf(content: &str) -> Result<(), String> {
    validate_init_conf(content)?;
    let target = user_init_conf_path()?;
    atomic_write_via_tmp(&target, content)
}

// путь к актуальному шаблону init.conf в репозитории
const REMOTE_DEFAULT_INIT_CONF_PATH: &str = "configs/init.conf.default";

/// ответ команды download_default_init_conf: актуальный текст конфига и сообщение запуска Lampac
#[derive(Debug, Clone, Serialize)]
pub struct DownloadedInitConf {
    pub content: String,
    pub message: String,
}

/// скачивает актуальный configs/init.conf.default из репозитория и валидирует его как init.conf
pub async fn fetch_default_init_conf() -> Result<String, String> {
    let url = crate::updater::raw_file_url(REMOTE_DEFAULT_INIT_CONF_PATH)?;
    let client = reqwest::Client::builder()
        .user_agent(format!("pluck/{}", crate::updater::current_version()))
        .connect_timeout(std::time::Duration::from_secs(15))
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .map_err(|e| i18n::tf("backend.config.err_create_http_client", &[("err", &e)]))?;

    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| i18n::tf("backend.config.err_download_init_conf", &[("err", &e)]))?
        .error_for_status()
        .map_err(|e| {
            i18n::tf(
                "backend.config.err_download_init_conf_status",
                &[("err", &e)],
            )
        })?;

    let content = resp.text().await.map_err(|e| {
        i18n::tf(
            "backend.config.err_read_downloaded_init_conf",
            &[("err", &e)],
        )
    })?;

    validate_init_conf(&content)?;
    Ok(content)
}

// рекурсивно считает байты и число файлов в папке, учитывая симлинки как файлы
fn dir_stats(path: &Path) -> (u64, u64) {
    let mut bytes = 0u64;
    let mut files = 0u64;
    let Ok(entries) = fs::read_dir(path) else {
        return (0, 0);
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            if let Ok(meta) = fs::metadata(entry.path()) {
                if meta.is_file() {
                    bytes += meta.len();
                    files += 1;
                }
            }
            continue;
        }
        if ft.is_dir() {
            let (b, f) = dir_stats(&entry.path());
            bytes += b;
            files += f;
        } else if ft.is_file() {
            if let Ok(meta) = entry.metadata() {
                bytes += meta.len();
                files += 1;
            }
        }
    }
    (bytes, files)
}

/// собирает статистику использования data/ для get_data_stats (config.js)
pub fn get_data_stats() -> Result<DataStats, String> {
    let root = data_dir_path()?;
    let cache_dir = root.join("cache");
    let db_dir = root.join("database");
    let webview_dir = crate::runtime::webview_dir()?;

    let (lampac_cache_b, lampac_cache_f) = dir_stats(&cache_dir);
    let (webview_b, webview_f) = dir_stats(&webview_dir);
    let cache_b = lampac_cache_b + webview_b;
    let cache_f = lampac_cache_f + webview_f;
    let (db_b, db_f) = dir_stats(&db_dir);

    let mut other_b = 0u64;
    let mut other_f = 0u64;
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name == "cache" || name == "database" {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                if let Ok(meta) = fs::metadata(entry.path()) {
                    if meta.is_file() {
                        other_b += meta.len();
                        other_f += 1;
                    }
                }
            } else if ft.is_dir() {
                let (b, f) = dir_stats(&entry.path());
                other_b += b;
                other_f += f;
            } else if ft.is_file() {
                if let Ok(meta) = entry.metadata() {
                    other_b += meta.len();
                    other_f += 1;
                }
            }
        }
    }

    Ok(DataStats {
        data_dir: root.display().to_string(),
        total_bytes: cache_b + db_b + other_b,
        total_files: cache_f + db_f + other_f,
        cache: DataBucketInfo {
            name: "cache".to_string(),
            bytes: cache_b,
            files: cache_f,
            exists: cache_dir.is_dir() || webview_dir.is_dir(),
        },
        database: DataBucketInfo {
            name: "database".to_string(),
            bytes: db_b,
            files: db_f,
            exists: db_dir.is_dir(),
        },
        other_bytes: other_b,
        other_files: other_f,
    })
}

// удаляет симлинк или junction, не затрагивая цель
fn remove_symlink(path: &Path) -> Result<(), String> {
    fs::remove_file(path)
        .or_else(|_| fs::remove_dir(path))
        .map_err(|e| {
            i18n::tf(
                "backend.config.err_remove_link",
                &[("path", &path.display()), ("err", &e)],
            )
        })
}

// удаляет содержимое папки, сохраняя саму папку; возвращает число удаленных элементов
fn empty_dir_contents(dir: &Path) -> Result<u64, String> {
    if !dir.exists() {
        return Ok(0);
    }
    let mut removed = 0u64;
    let entries = fs::read_dir(dir).map_err(|e| {
        i18n::tf(
            "backend.config.err_read_path",
            &[("path", &dir.display()), ("err", &e)],
        )
    })?;

    for entry in entries {
        let entry = entry.map_err(|e| {
            i18n::tf(
                "backend.config.err_read_entry",
                &[("path", &dir.display()), ("err", &e)],
            )
        })?;
        let path = entry.path();
        let ft = entry.file_type().map_err(|e| {
            i18n::tf(
                "backend.config.err_file_type",
                &[("path", &path.display()), ("err", &e)],
            )
        })?;

        if ft.is_symlink() {
            remove_symlink(&path)?;
        } else if ft.is_dir() {
            fs::remove_dir_all(&path).map_err(|e| {
                i18n::tf(
                    "backend.config.err_remove_dir",
                    &[("path", &path.display()), ("err", &e)],
                )
            })?;
        } else {
            fs::remove_file(&path).map_err(|e| {
                i18n::tf(
                    "backend.config.err_remove_file",
                    &[("path", &path.display()), ("err", &e)],
                )
            })?;
        }
        removed += 1;
    }

    Ok(removed)
}

/// очищает выбранную область data/ (cache, database или all); вызывается после остановки Lampac из lib.rs
pub fn clear_data_scope(scope: &str) -> Result<String, String> {
    let root = data_dir_path()?;
    match scope {
        "cache" => {
            let n = empty_dir_contents(&root.join("cache"))?;
            Ok(i18n::tf("backend.config.cleared_cache", &[("count", &n)]))
        }
        "database" => {
            let n = empty_dir_contents(&root.join("database"))?;
            Ok(i18n::tf(
                "backend.config.cleared_database",
                &[("count", &n)],
            ))
        }
        "all" => {
            if !root.exists() {
                return Ok(i18n::t("backend.config.data_empty"));
            }
            let mut removed = 0u64;
            let entries = fs::read_dir(&root).map_err(|e| {
                i18n::tf(
                    "backend.config.err_read_path",
                    &[("path", &root.display()), ("err", &e)],
                )
            })?;
            for entry in entries {
                let entry = entry.map_err(|e| e.to_string())?;
                let path = entry.path();
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                let ft = entry.file_type().map_err(|e| {
                    i18n::tf(
                        "backend.config.err_file_type",
                        &[("path", &path.display()), ("err", &e)],
                    )
                })?;

                // сами папки cache и database не удаляем, только вычищаем их содержимое
                if (name_str == "cache" || name_str == "database") && ft.is_dir() {
                    removed += empty_dir_contents(&path)?;
                } else if ft.is_symlink() {
                    remove_symlink(&path)?;
                    removed += 1;
                } else if ft.is_dir() {
                    fs::remove_dir_all(&path).map_err(|e| {
                        i18n::tf(
                            "backend.config.err_remove_path",
                            &[("path", &path.display()), ("err", &e)],
                        )
                    })?;
                    removed += 1;
                } else {
                    fs::remove_file(&path).map_err(|e| {
                        i18n::tf(
                            "backend.config.err_remove_path",
                            &[("path", &path.display()), ("err", &e)],
                        )
                    })?;
                    removed += 1;
                }
            }
            Ok(i18n::tf(
                "backend.config.cleared_all",
                &[("count", &removed)],
            ))
        }
        other => Err(i18n::tf(
            "backend.config.err_unknown_scope",
            &[("scope", &other)],
        )),
    }
}

/// читает список прокси из proxy.list в пользовательском config/init.conf для клиента Shazam
pub fn read_proxy_list() -> Vec<String> {
    let Ok(raw) = read_init_conf() else {
        return Vec::new();
    };
    let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Vec::new();
    };
    parsed
        .get("proxy")
        .and_then(|p| p.get("list"))
        .and_then(|l| l.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}
