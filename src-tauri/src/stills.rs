// сохранение кадров из видеопотока в папку stills рядом с бинарником
// и открытие папки stills в системном файловом менеджере

use crate::{i18n, runtime};
use serde::Serialize;
use std::io::Write;
use std::path::{Path, PathBuf};

// сигнатура заголовка PNG (8 байт)
const PNG_SIGNATURE: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
// верхний лимит размера кадра (64 МБ) для защиты от некорректных запросов
const MAX_STILL_BYTES: usize = 64 * 1024 * 1024;
// максимальная длина базового имени файла без суффикса и расширения
const MAX_STEM_LEN: usize = 120;
// лимит счетчика дубликатов (_1, _2, ...)
const MAX_DUPLICATE_INDEX: u32 = 10_000;

/// результат сохранения кадра для отображения в уведомлении (player/stills.js)
#[derive(Debug, Serialize)]
pub struct SavedStill {
    pub file_name: String,
    pub path: String,
}

/// папка stills/ рядом с исполняемым файлом Pluck
pub fn stills_dir() -> Result<PathBuf, String> {
    Ok(runtime::app_dir()?.join("stills"))
}

// очищает базовое имя файла, оставляя только ASCII-буквы, цифры, дефис и подчеркивание
fn sanitize_stem(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_STEM_LEN));
    for ch in raw.chars() {
        if out.len() >= MAX_STEM_LEN {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
            out.push(ch);
        }
    }
    let trimmed = out.trim_matches(|c| c == '-' || c == '_');
    if trimmed.is_empty() {
        "Still".to_string()
    } else {
        trimmed.to_string()
    }
}

// атомарно создает уникальный PNG-файл в папке stills, добавляя _1, _2 и т.д. при коллизии
fn create_unique_still_file(
    dir: &Path,
    stem: &str,
) -> Result<(String, PathBuf, std::fs::File), String> {
    for idx in 0..=MAX_DUPLICATE_INDEX {
        let file_name = if idx == 0 {
            format!("{stem}.png")
        } else {
            format!("{stem}_{idx}.png")
        };
        let path = dir.join(&file_name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((file_name, path, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(i18n::tf("backend.stills.err_write_file", &[("err", &e)]));
            }
        }
    }

    Err(i18n::t("backend.stills.err_too_many_duplicates"))
}

// проверяет, что передано одиночное имя файла без разделителей пути, и возвращает путь внутри stills/
fn resolve_existing_still(dir: &Path, file_name: Option<&str>) -> Option<PathBuf> {
    let name = file_name?.trim();
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return None;
    }
    let single = Path::new(name).file_name()?.to_str()?;
    if single != name {
        return None;
    }
    let candidate = dir.join(name);
    if candidate.is_file() {
        Some(candidate)
    } else {
        None
    }
}

// открывает папку stills в Проводнике Windows, выделяя сохраненный кадр при наличии файла
#[cfg(target_os = "windows")]
fn open_in_file_manager(dir: &Path, file: Option<&Path>) -> Result<(), String> {
    use std::os::windows::process::CommandExt;

    let mut cmd = std::process::Command::new("explorer");
    if let Some(target) = file {
        // explorer.exe требует аргумент вида /select,"<путь>" без общих кавычек вокруг /select,
        let raw = format!("/select,\"{}\"", target.display());
        cmd.raw_arg(raw);
    } else {
        cmd.arg(dir);
    }
    cmd.spawn()
        .map_err(|e| i18n::tf("backend.stills.err_open_dir", &[("err", &e)]))?;
    Ok(())
}

// открывает папку stills в системном файловом менеджере Linux через xdg-open
#[cfg(target_os = "linux")]
fn open_in_file_manager(dir: &Path, _file: Option<&Path>) -> Result<(), String> {
    std::process::Command::new("xdg-open")
        .arg(dir)
        .spawn()
        .map_err(|e| i18n::tf("backend.stills.err_open_dir", &[("err", &e)]))?;
    Ok(())
}

// открывает папку stills в Finder на macOS, выделяя сохраненный кадр при наличии файла
#[cfg(target_os = "macos")]
fn open_in_file_manager(dir: &Path, file: Option<&Path>) -> Result<(), String> {
    let mut cmd = std::process::Command::new("open");
    if let Some(target) = file {
        cmd.arg("-R").arg(target);
    } else {
        cmd.arg(dir);
    }
    cmd.spawn()
        .map_err(|e| i18n::tf("backend.stills.err_open_dir", &[("err", &e)]))?;
    Ok(())
}

// заглушка для неподдерживаемых платформ
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn open_in_file_manager(_dir: &Path, _file: Option<&Path>) -> Result<(), String> {
    Err(i18n::t("backend.stills.err_unsupported_platform"))
}

/// принимает сырые байты PNG и заголовок x-still-stem из player/stills.js и сохраняет кадр в stills/
#[tauri::command]
pub fn save_still(request: tauri::ipc::Request<'_>) -> Result<SavedStill, String> {
    let tauri::ipc::InvokeBody::Raw(bytes) = request.body() else {
        return Err(i18n::t("backend.stills.err_invalid_payload"));
    };

    if bytes.len() < PNG_SIGNATURE.len() || !bytes.starts_with(PNG_SIGNATURE) {
        return Err(i18n::t("backend.stills.err_invalid_png"));
    }
    if bytes.len() > MAX_STILL_BYTES {
        return Err(i18n::t("backend.stills.err_payload_too_large"));
    }

    let raw_stem = request
        .headers()
        .get("x-still-stem")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("Still");
    let stem = sanitize_stem(raw_stem);

    let dir = stills_dir()?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| i18n::tf("backend.stills.err_create_dir", &[("err", &e)]))?;

    let (file_name, path, mut file) = create_unique_still_file(&dir, &stem)?;
    if let Err(e) = file.write_all(bytes) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(i18n::tf("backend.stills.err_write_file", &[("err", &e)]));
    }

    Ok(SavedStill {
        file_name,
        path: path.to_string_lossy().into_owned(),
    })
}

/// открывает папку stills/ в файловом менеджере (кнопка "Показать" в уведомлении player/stills.js)
#[tauri::command]
pub fn open_stills_dir(file_name: Option<String>) -> Result<(), String> {
    let dir = stills_dir()?;
    std::fs::create_dir_all(&dir)
        .map_err(|e| i18n::tf("backend.stills.err_create_dir", &[("err", &e)]))?;

    let target = resolve_existing_still(&dir, file_name.as_deref());
    open_in_file_manager(&dir, target.as_deref())
}
