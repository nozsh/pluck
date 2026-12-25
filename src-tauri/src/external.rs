// открытие внешних ссылок по белому списку схем и локального файла LICENSE в приложениях ОС по умолчанию

use crate::{i18n, updater};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

// разрешенные протоколы для ссылок с атрибутом data-external; для новых схем достаточно добавить элемент
const ALLOWED_SCHEMES: &[&str] = &["https"];

// текст лицензии вшивается в бинарник на этапе компиляции из корня репозитория
const LICENSE_TEXT: &str = include_str!("../../LICENSE");

// проверяет, что URL не содержит управляющих символов, использует разрешенный протокол
// и имеет непустой хост для сетевых схем http/https
fn validate_external_url(raw: &str) -> Result<String, String> {
    let url = raw.trim();
    if url.is_empty() || url.chars().any(char::is_control) {
        return Err(i18n::t("backend.external.err_invalid_url"));
    }

    let Some((scheme, rest)) = url.split_once(':') else {
        return Err(i18n::t("backend.external.err_invalid_url"));
    };

    if scheme.is_empty() {
        return Err(i18n::t("backend.external.err_invalid_url"));
    }

    if !ALLOWED_SCHEMES
        .iter()
        .any(|allowed| scheme.eq_ignore_ascii_case(allowed))
    {
        return Err(i18n::tf(
            "backend.external.err_unsupported_scheme",
            &[("scheme", &scheme)],
        ));
    }

    if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
        let Some(after_slashes) = rest.strip_prefix("//") else {
            return Err(i18n::t("backend.external.err_invalid_url"));
        };
        let host = after_slashes.split(['/', '?', '#']).next().unwrap_or("");
        if host.is_empty() {
            return Err(i18n::t("backend.external.err_invalid_url"));
        }
    } else if rest.is_empty() {
        return Err(i18n::t("backend.external.err_invalid_url"));
    }

    Ok(url.to_string())
}

// атомарно создает файл с текстом лицензии и переводит его в режим только для чтения
fn write_readonly_file(path: &Path, content: &[u8]) -> std::io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    if let Err(e) = file.write_all(content).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(e);
    }
    drop(file);

    let mut perms = fs::metadata(path)?.permissions();
    perms.set_readonly(true);
    fs::set_permissions(path, perms)?;
    Ok(())
}

// подготавливает временный файл лицензии с расширением .txt в режиме только для чтения;
// переиспользует существующий файл при совпадении содержимого, иначе создает уникальный
fn prepare_license_file() -> Result<PathBuf, String> {
    let bytes = LICENSE_TEXT.as_bytes();
    let tmp_dir = std::env::temp_dir();
    let version = updater::current_version();
    let primary = tmp_dir.join(format!("pluck-license-v{version}.txt"));

    match fs::symlink_metadata(&primary) {
        Ok(meta) if meta.file_type().is_file() => {
            if fs::read(&primary).is_ok_and(|existing| existing == bytes) {
                if let Ok(mut perms) = fs::metadata(&primary).map(|m| m.permissions()) {
                    if !perms.readonly() {
                        perms.set_readonly(true);
                        let _ = fs::set_permissions(&primary, perms);
                    }
                }
                return Ok(primary);
            }
            // содержимое отличается: снимаем readonly и удаляем файл перед пересозданием
            let mut perms = meta.permissions();
            if perms.readonly() {
                perms.set_readonly(false);
                let _ = fs::set_permissions(&primary, perms);
            }
            let _ = fs::remove_file(&primary);
        }
        Ok(_) => {
            // симлинк или каталог по ожидаемому пути не трогаем, ниже сработает фолбэк с уникальным именем
        }
        Err(_) => {}
    }

    if write_readonly_file(&primary, bytes).is_ok() {
        return Ok(primary);
    }

    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let fallback = tmp_dir.join(format!(
        "pluck-license-v{version}-{}-{nanos}.txt",
        std::process::id()
    ));
    write_readonly_file(&fallback, bytes)
        .map_err(|e| i18n::tf("backend.external.err_prepare_license", &[("err", &e)]))?;
    Ok(fallback)
}

/// открывает внешнюю ссылку с разрешенной схемой в приложении ОС по умолчанию (router.js)
#[tauri::command]
pub async fn open_external_url(url: String) -> Result<(), String> {
    let validated = validate_external_url(&url)?;
    tokio::task::spawn_blocking(move || {
        open::that_detached(&validated)
            .map_err(|e| i18n::tf("backend.external.err_open_url", &[("err", &e)]))
    })
    .await
    .map_err(|e| i18n::tf("backend.external.err_task_failed", &[("err", &e)]))?
}

/// выгружает вшитый LICENSE во временный .txt только для чтения и открывает в редакторе по умолчанию (update.js)
#[tauri::command]
pub async fn open_license() -> Result<(), String> {
    tokio::task::spawn_blocking(|| {
        let path = prepare_license_file()?;
        open::that_detached(&path)
            .map_err(|e| i18n::tf("backend.external.err_open_license", &[("err", &e)]))
    })
    .await
    .map_err(|e| i18n::tf("backend.external.err_task_failed", &[("err", &e)]))?
}
