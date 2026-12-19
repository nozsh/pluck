// работа с пользовательским config/init.conf и папкой data/ Lampac:
// валидация и атомарная запись конфига, подсчет занятого места и очистка кеша и базы

use serde::Serialize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

// встроенный шаблон init.conf, который копируется в config/ при первом запуске
const DEFAULT_INIT_CONF: &str = include_str!("../../configs/init.conf.default");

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
    fs::read_to_string(&path).map_err(|e| format!("Не удалось прочитать {}: {e}", path.display()))
}

/// проверяет, что init.conf - валидный JSON-объект без комментариев; дублирует проверку в config.js
pub fn validate_init_conf(content: &str) -> Result<(), String> {
    if let Some((kind, line, col)) = find_json_comment(content) {
        return Err(format!(
            "Комментарии ({kind}) не поддерживаются в init.conf — строка {line}, столбец {col}"
        ));
    }

    let parsed: serde_json::Value = serde_json::from_str(content).map_err(|e| {
        format!(
            "Невалидный JSON (строка {}, столбец {}): {e}",
            e.line(),
            e.column()
        )
    })?;

    if !parsed.is_object() {
        return Err("Корнем init.conf должен быть JSON-объект { ... }".to_string());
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
        fs::create_dir_all(parent)
            .map_err(|e| format!("Не удалось создать папку {}: {e}", parent.display()))?;
    }

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let os_tmp = std::env::temp_dir().join(format!("lampac-init-{pid}-{stamp}.tmp"));

    let write_res = (|| -> Result<(), String> {
        let mut f = fs::File::create(&os_tmp).map_err(|e| {
            format!(
                "Не удалось создать временный файл {}: {e}",
                os_tmp.display()
            )
        })?;
        f.write_all(content.as_bytes())
            .map_err(|e| format!("Ошибка записи во временный файл: {e}"))?;
        // sync_all перед rename гарантирует, что данные уже сброшены на диск
        f.sync_all()
            .map_err(|e| format!("Ошибка sync_all временного файла: {e}"))?;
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
            let same_fs_tmp = parent.join(format!(".init.conf.{pid}.{stamp}.tmp"));

            let res = (|| -> Result<(), String> {
                fs::copy(&os_tmp, &same_fs_tmp)
                    .map_err(|e| format!("Ошибка переноса из tmp ОС: {e}"))?;
                let f = fs::OpenOptions::new()
                    .write(true)
                    .open(&same_fs_tmp)
                    .map_err(|e| format!("Ошибка открытия временного файла: {e}"))?;
                f.sync_all()
                    .map_err(|e| format!("Ошибка sync_all staged-файла: {e}"))?;
                drop(f);
                fs::rename(&same_fs_tmp, target)
                    .map_err(|e| format!("Ошибка атомарной замены {}: {e}", target.display()))?;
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
            Err(format!("Ошибка перемещения временного файла: {err}"))
        }
    }
}

/// валидирует и атомарно сохраняет init.conf; вызывается из save_init_conf в lib.rs
pub fn save_init_conf(content: &str) -> Result<(), String> {
    validate_init_conf(content)?;
    let target = user_init_conf_path()?;
    atomic_write_via_tmp(&target, content)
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

    let (cache_b, cache_f) = dir_stats(&cache_dir);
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
            exists: cache_dir.is_dir(),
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
        .map_err(|e| format!("Не удалось удалить ссылку {}: {e}", path.display()))
}

// удаляет содержимое папки, сохраняя саму папку; возвращает число удаленных элементов
fn empty_dir_contents(dir: &Path) -> Result<u64, String> {
    if !dir.exists() {
        return Ok(0);
    }
    let mut removed = 0u64;
    let entries =
        fs::read_dir(dir).map_err(|e| format!("Не удалось прочитать {}: {e}", dir.display()))?;

    for entry in entries {
        let entry = entry.map_err(|e| format!("Ошибка чтения записи в {}: {e}", dir.display()))?;
        let path = entry.path();
        let ft = entry
            .file_type()
            .map_err(|e| format!("Ошибка типа файла {}: {e}", path.display()))?;

        if ft.is_symlink() {
            remove_symlink(&path)?;
        } else if ft.is_dir() {
            fs::remove_dir_all(&path)
                .map_err(|e| format!("Не удалось удалить папку {}: {e}", path.display()))?;
        } else {
            fs::remove_file(&path)
                .map_err(|e| format!("Не удалось удалить файл {}: {e}", path.display()))?;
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
            Ok(format!("Очищен data/cache (удалено элементов: {n})"))
        }
        "database" => {
            let n = empty_dir_contents(&root.join("database"))?;
            Ok(format!("Очищен data/database (удалено элементов: {n})"))
        }
        "all" => {
            if !root.exists() {
                return Ok("Папка data/ пуста".to_string());
            }
            let mut removed = 0u64;
            let entries = fs::read_dir(&root)
                .map_err(|e| format!("Не удалось прочитать {}: {e}", root.display()))?;
            for entry in entries {
                let entry = entry.map_err(|e| e.to_string())?;
                let path = entry.path();
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                let ft = entry
                    .file_type()
                    .map_err(|e| format!("Ошибка типа файла {}: {e}", path.display()))?;

                // сами папки cache и database не удаляем, только вычищаем их содержимое
                if (name_str == "cache" || name_str == "database") && ft.is_dir() {
                    removed += empty_dir_contents(&path)?;
                } else if ft.is_symlink() {
                    remove_symlink(&path)?;
                    removed += 1;
                } else if ft.is_dir() {
                    fs::remove_dir_all(&path)
                        .map_err(|e| format!("Не удалось удалить {}: {e}", path.display()))?;
                    removed += 1;
                } else {
                    fs::remove_file(&path)
                        .map_err(|e| format!("Не удалось удалить {}: {e}", path.display()))?;
                    removed += 1;
                }
            }
            Ok(format!(
                "Папка data/ полностью очищена (удалено элементов: {removed})"
            ))
        }
        other => Err(format!("Неизвестная область очистки: {other}")),
    }
}
