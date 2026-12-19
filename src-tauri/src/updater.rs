// самообновление Pluck из GitHub Releases: проверка версии по semver, скачивание архива платформы,
// распаковка бинарника, подмена текущего exe и перезапуск приложения (update_app в lib.rs)

use serde::Serialize;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PKG_VERSION: &str = env!("CARGO_PKG_VERSION");
const PKG_REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

// имя бинарника в релизном архиве зависит от платформы
#[cfg(target_os = "windows")]
const BINARY_NAME: &str = "pluck.exe";
#[cfg(not(target_os = "windows"))]
const BINARY_NAME: &str = "pluck";

/// прогресс самообновления; lib.rs пересылает его в UI событием runtime-progress
#[derive(Debug, Clone, Serialize)]
pub struct UpdateProgress {
    pub component: &'static str,
    pub version: Option<String>,
    pub stage: &'static str,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub speed_bps: u64,
}

/// результат проверки обновления приложения для check_updates
#[derive(Debug, Clone, Serialize)]
pub struct AppUpdateInfo {
    pub current: Option<String>,
    pub latest: Option<String>,
    pub has_update: bool,
    pub download_url: Option<String>,
    pub asset_name: Option<String>,
    pub error: Option<String>,
}

// временная папка обновления, которая удаляется при выходе из области видимости
struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    // создает уникальную папку pluck-update-<pid>-<nanos> в системном tmp
    fn create() -> Result<Self, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!("pluck-update-{}-{nanos}", std::process::id()));
        fs::create_dir_all(&dir).map_err(|e| format!("Не удалось создать временную папку: {e}"))?;
        Ok(Self { path: dir })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    // при удалении гарантированно чистит временную папку, даже при ошибке
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// готовое к установке обновление: версия, распакованный бинарник и владелец временной папки
pub struct PreparedUpdate {
    pub version: String,
    extracted_bin: PathBuf,
    _tmp_dir: TempDirGuard,
}

/// текущая версия приложения без префикса v (из Cargo.toml)
pub fn current_version() -> &'static str {
    normalize_version(PKG_VERSION)
}

/// событие стадии installing, которое update_app отправляет перед подменой бинарника
pub fn installing_progress(version: &str) -> UpdateProgress {
    UpdateProgress {
        component: "pluck",
        version: Some(version.to_string()),
        stage: "installing",
        downloaded: 0,
        total: None,
        speed_bps: 0,
    }
}

// убирает пробелы и ведущую букву v для сравнения версий
fn normalize_version(raw: &str) -> &str {
    raw.trim().trim_start_matches(['v', 'V'])
}

// разбирает версию на числовые части и prerelease-суффикс, отбрасывая build metadata
fn parse_semver_core(ver: &str) -> (Vec<u64>, Option<&str>) {
    let clean = normalize_version(ver);
    let without_build = clean.split('+').next().unwrap_or(clean);
    let mut split = without_build.splitn(2, '-');
    let core_str = split.next().unwrap_or("");
    let pre = split.next().filter(|s| !s.is_empty());

    let nums: Vec<u64> = core_str
        .split('.')
        .map(|part| part.parse::<u64>().unwrap_or(0))
        .collect();
    (nums, pre)
}

// сравнивает версии по semver: числовые части, затем prerelease (версия без prerelease новее)
fn is_newer_version(latest: &str, current: &str) -> bool {
    let (l_nums, l_pre) = parse_semver_core(latest);
    let (c_nums, c_pre) = parse_semver_core(current);

    let max_len = l_nums.len().max(c_nums.len());
    for i in 0..max_len {
        let l = *l_nums.get(i).unwrap_or(&0);
        let c = *c_nums.get(i).unwrap_or(&0);
        if l != c {
            return l > c;
        }
    }

    match (l_pre, c_pre) {
        (None, Some(_)) => true,
        (Some(_), None) => false,
        (Some(lp), Some(cp)) => lp > cp,
        (None, None) => false,
    }
}

// извлекает owner/repo из URL repository в Cargo.toml; поддерживает https, git@ и короткий формат
fn parse_github_repo(raw: &str) -> Result<(String, String), String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(
            "В Cargo.toml не задано поле repository = \"https://github.com/owner/repo\""
                .to_string(),
        );
    }

    let path = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("github.com/"))
        .or_else(|| trimmed.strip_prefix("git@github.com:"))
        .ok_or_else(|| format!("Неподдерживаемый URL репозитория (ожидается GitHub): {trimmed}"))?;

    let path = path.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = path.split('/');
    let owner = parts.next().unwrap_or("").trim();
    let repo = parts.next().unwrap_or("").trim();

    if owner.is_empty() || repo.is_empty() || parts.next().is_some() {
        return Err(format!(
            "Некорректный путь GitHub-репозитория в Cargo.toml: {trimmed}"
        ));
    }

    Ok((owner.to_string(), repo.to_string()))
}

// возвращает платформенный тег и расширение релизного архива; поддерживаются Linux и Windows
fn platform_asset_spec() -> Option<(&'static str, &'static str)> {
    #[cfg(target_os = "linux")]
    {
        Some(("linux-x64", ".tar.gz"))
    }
    #[cfg(target_os = "windows")]
    {
        Some(("windows-x64", ".zip"))
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
        None
    }
}

// клиент без автоследования редиректов для чтения тега из заголовка Location
fn build_redirect_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(format!("pluck/{PKG_VERSION}"))
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| format!("Не удалось создать HTTP-клиент: {e}"))
}

// клиент для скачивания релизного архива с таймаутом подключения
fn build_download_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(format!("pluck/{PKG_VERSION}"))
        .connect_timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| format!("Не удалось создать HTTP-клиент загрузки: {e}"))
}

// вытаскивает тег из URL редиректа GitHub вида /releases/tag/<tag>
fn extract_tag_from_location(location: &str) -> Result<String, String> {
    let clean = location.split(['?', '#']).next().unwrap_or(location).trim();
    if let Some(idx) = clean.find("/releases/tag/") {
        let tag = clean[idx + "/releases/tag/".len()..].trim_matches('/');
        if !tag.is_empty() {
            return Ok(tag.to_string());
        }
    }
    if clean.ends_with("/releases") {
        return Err("В репозитории пока нет опубликованных релизов".to_string());
    }
    Err(format!(
        "Не удалось извлечь тег релиза из заголовка Location: {location}"
    ))
}

// запрашивает /releases/latest и берет тег из заголовка Location; отдельно обрабатывает 404
async fn fetch_latest_tag(owner: &str, repo: &str) -> Result<String, String> {
    let url = format!("https://github.com/{owner}/{repo}/releases/latest");
    let client = build_redirect_client()?;

    let resp = client
        .get(&url)
        .send()
        .await
        .map_err(|e| format!("Запрос последнего релиза GitHub: {e}"))?;

    let status = resp.status();
    if status.is_redirection() {
        let location = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| "GitHub вернул редирект без заголовка Location".to_string())?;
        return extract_tag_from_location(location);
    }

    if status == reqwest::StatusCode::NOT_FOUND {
        return Err("Репозиторий или релизы не найдены (HTTP 404)".to_string());
    }

    Err(format!(
        "Неожиданный ответ GitHub при проверке релиза: HTTP {status}"
    ))
}

/// проверяет последний релиз на GitHub и возвращает ссылку на архив для текущей платформы
pub async fn check_app_update() -> AppUpdateInfo {
    let cur = current_version().to_string();

    let (owner, repo) = match parse_github_repo(PKG_REPOSITORY) {
        Ok(pair) => pair,
        Err(err) => {
            return AppUpdateInfo {
                current: Some(cur),
                latest: None,
                has_update: false,
                download_url: None,
                asset_name: None,
                error: Some(err),
            };
        }
    };

    let (platform, ext) = match platform_asset_spec() {
        Some(spec) => spec,
        None => {
            return AppUpdateInfo {
                current: Some(cur),
                latest: None,
                has_update: false,
                download_url: None,
                asset_name: None,
                error: Some("Автообновление поддерживается только на Linux и Windows".to_string()),
            };
        }
    };

    match fetch_latest_tag(&owner, &repo).await {
        Ok(tag) => {
            let latest = normalize_version(&tag).to_string();
            let has_update = is_newer_version(&latest, &cur);
            let asset_name = format!("pluck-v{latest}-{platform}{ext}");
            let download_url =
                format!("https://github.com/{owner}/{repo}/releases/download/{tag}/{asset_name}");

            AppUpdateInfo {
                current: Some(cur),
                latest: Some(latest),
                has_update,
                download_url: Some(download_url),
                asset_name: Some(asset_name),
                error: None,
            }
        }
        Err(err) => AppUpdateInfo {
            current: Some(cur),
            latest: None,
            has_update: false,
            download_url: None,
            asset_name: None,
            error: Some(err),
        },
    }
}

// скачивает архив чанками и шлет прогресс не чаще раза в 100 мс
async fn download_archive<F>(
    url: &str,
    dest: &Path,
    version: &str,
    on_progress: &mut F,
) -> Result<(), String>
where
    F: FnMut(UpdateProgress),
{
    let client = build_download_client()?;
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Не удалось скачать архив: {e}"))?
        .error_for_status()
        .map_err(|e| format!("Ошибка скачивания архива: {e}"))?;

    let total = resp.content_length();
    let mut file =
        fs::File::create(dest).map_err(|e| format!("Не удалось создать временный архив: {e}"))?;

    let started = Instant::now();
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut downloaded: u64 = 0;

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Обрыв загрузки архива: {e}"))?
    {
        file.write_all(&chunk)
            .map_err(|e| format!("Ошибка записи архива: {e}"))?;
        downloaded += chunk.len() as u64;

        if last_emit.elapsed() >= Duration::from_millis(100) {
            let elapsed = started.elapsed().as_secs_f64().max(0.001);
            on_progress(UpdateProgress {
                component: "pluck",
                version: Some(version.to_string()),
                stage: "downloading",
                downloaded,
                total,
                speed_bps: (downloaded as f64 / elapsed) as u64,
            });
            last_emit = Instant::now();
        }
    }

    file.flush()
        .map_err(|e| format!("Ошибка сброса буфера архива: {e}"))?;

    let elapsed = started.elapsed().as_secs_f64().max(0.001);
    on_progress(UpdateProgress {
        component: "pluck",
        version: Some(version.to_string()),
        stage: "downloading",
        downloaded,
        total,
        speed_bps: (downloaded as f64 / elapsed) as u64,
    });

    Ok(())
}

// достает бинарник pluck из tar.gz, пропуская служебные записи архива
#[cfg(target_os = "linux")]
fn extract_binary_from_archive(archive_path: &Path, out_bin: &Path) -> Result<(), String> {
    let file =
        fs::File::open(archive_path).map_err(|e| format!("Не удалось открыть архив: {e}"))?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);

    let entries = archive
        .entries()
        .map_err(|e| format!("Ошибка чтения tar.gz: {e}"))?;

    for entry in entries {
        let mut entry = entry.map_err(|e| format!("Поврежденная запись в tar.gz: {e}"))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|e| format!("Некорректный путь в tar.gz: {e}"))?;
        if path.file_name().and_then(|n| n.to_str()) == Some(BINARY_NAME) {
            let mut out = fs::File::create(out_bin)
                .map_err(|e| format!("Не удалось создать временный бинарник: {e}"))?;
            std::io::copy(&mut entry, &mut out)
                .map_err(|e| format!("Ошибка распаковки бинарника: {e}"))?;
            out.sync_all()
                .map_err(|e| format!("Ошибка записи на диск: {e}"))?;
            return Ok(());
        }
    }

    Err(format!("В архиве не найден файл {BINARY_NAME}"))
}

// рекурсивно ищет файл по имени без учета регистра в распакованном zip
#[cfg(target_os = "windows")]
fn find_file_recursive(dir: &Path, target_name: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file_recursive(&path, target_name) {
                return Some(found);
            }
        } else if path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(target_name))
        {
            return Some(path);
        }
    }
    None
}

// распаковывает zip во временную папку и находит внутри pluck.exe
#[cfg(target_os = "windows")]
fn extract_binary_from_archive(archive_path: &Path, out_bin: &Path) -> Result<(), String> {
    let extract_dir = out_bin
        .parent()
        .ok_or_else(|| "Не удалось определить временную папку распаковки".to_string())?
        .join("extracted");
    fs::create_dir_all(&extract_dir)
        .map_err(|e| format!("Не удалось создать папку распаковки: {e}"))?;

    let file =
        fs::File::open(archive_path).map_err(|e| format!("Не удалось открыть архив: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("Ошибка чтения zip: {e}"))?;
    archive
        .extract(&extract_dir)
        .map_err(|e| format!("Ошибка распаковки zip: {e}"))?;

    let found = find_file_recursive(&extract_dir, BINARY_NAME)
        .ok_or_else(|| format!("В архиве не найден файл {BINARY_NAME}"))?;

    fs::rename(&found, out_bin)
        .or_else(|_| fs::copy(&found, out_bin).map(|_| ()))
        .map_err(|e| format!("Не удалось переместить распакованный бинарник: {e}"))?;

    Ok(())
}

// на остальных платформах самообновление не поддерживается
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn extract_binary_from_archive(_archive_path: &Path, _out_bin: &Path) -> Result<(), String> {
    Err("Автообновление поддерживается только на Linux и Windows".to_string())
}

/// проверяет обновление, скачивает и распаковывает новый бинарник; возвращает None, если версия актуальна
pub async fn prepare_app_update<F>(mut on_progress: F) -> Result<Option<PreparedUpdate>, String>
where
    F: FnMut(UpdateProgress),
{
    on_progress(UpdateProgress {
        component: "pluck",
        version: None,
        stage: "checking",
        downloaded: 0,
        total: None,
        speed_bps: 0,
    });

    let info = check_app_update().await;
    if let Some(err) = info.error {
        return Err(err);
    }

    let Some(latest) = info.latest else {
        return Err("Не удалось определить последнюю версию".to_string());
    };

    if !info.has_update {
        on_progress(UpdateProgress {
            component: "pluck",
            version: Some(latest),
            stage: "done",
            downloaded: 0,
            total: None,
            speed_bps: 0,
        });
        return Ok(None);
    }

    let download_url = info
        .download_url
        .ok_or_else(|| "Не найдена ссылка для скачивания релиза".to_string())?;
    let asset_name = info
        .asset_name
        .unwrap_or_else(|| "pluck-update".to_string());

    let tmp_dir = TempDirGuard::create()?;
    let archive_path = tmp_dir.path().join(&asset_name);

    download_archive(&download_url, &archive_path, &latest, &mut on_progress).await?;

    on_progress(UpdateProgress {
        component: "pluck",
        version: Some(latest.clone()),
        stage: "extracting",
        downloaded: 0,
        total: None,
        speed_bps: 0,
    });

    let extracted_bin = tmp_dir.path().join(BINARY_NAME);
    let archive_for_task = archive_path.clone();
    let bin_for_task = extracted_bin.clone();

    tokio::task::spawn_blocking(move || {
        extract_binary_from_archive(&archive_for_task, &bin_for_task)
    })
    .await
    .map_err(|e| format!("Ошибка задачи распаковки: {e}"))??;

    // пустой бинарник считаем ошибкой, чтобы не подменить рабочее приложение
    let size = fs::metadata(&extracted_bin)
        .map_err(|e| format!("Распакованный бинарник недоступен: {e}"))?
        .len();
    if size == 0 {
        return Err("Распакованный бинарник пуст".to_string());
    }

    // архив больше не нужен, освобождаем место сразу
    let _ = fs::remove_file(&archive_path);

    Ok(Some(PreparedUpdate {
        version: latest,
        extracted_bin,
        _tmp_dir: tmp_dir,
    }))
}

// подменяет текущий бинарник: копирует новый рядом как .new; на Windows сначала переименовывает старый в .old
fn replace_current_binary(extracted_bin: &Path, current_exe: &Path) -> Result<(), String> {
    let exe_dir = current_exe
        .parent()
        .ok_or_else(|| "Не удалось определить директорию текущего бинарника".to_string())?;

    let staged_new = exe_dir.join(format!("{BINARY_NAME}.new"));
    let _ = fs::remove_file(&staged_new);

    fs::copy(extracted_bin, &staged_new).map_err(|e| {
        format!(
            "Не удалось скопировать новый бинарник в {}: {e}",
            exe_dir.display()
        )
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // на Unix сразу даем новому файлу права на исполнение
        fs::set_permissions(&staged_new, fs::Permissions::from_mode(0o755))
            .map_err(|e| format!("Не удалось выставить права +x: {e}"))?;
    }

    #[cfg(target_os = "windows")]
    {
        // на Windows работающий exe нельзя заменить, поэтому делаем два rename с откатом
        let backup_old = exe_dir.join(format!("{BINARY_NAME}.old"));
        let _ = fs::remove_file(&backup_old);

        if let Err(e) = fs::rename(current_exe, &backup_old) {
            let _ = fs::remove_file(&staged_new);
            return Err(format!("Не удалось переименовать текущий exe: {e}"));
        }

        if let Err(e) = fs::rename(&staged_new, current_exe) {
            let _ = fs::rename(&backup_old, current_exe);
            let _ = fs::remove_file(&staged_new);
            return Err(format!("Не удалось подменить exe новым файлом: {e}"));
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Err(e) = fs::rename(&staged_new, current_exe) {
            let _ = fs::remove_file(&staged_new);
            return Err(format!("Не удалось заменить бинарник: {e}"));
        }
    }

    Ok(())
}

/// заменяет текущий бинарник и удаляет временную папку с остатками обновления; возвращает путь к новому бинарнику
pub fn apply_prepared_update(prepared: PreparedUpdate) -> Result<PathBuf, String> {
    // захватываем путь до замены (на Linux /proc/self/exe после rename помечается "(deleted)")
    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Не удалось определить путь к текущему бинарнику: {e}"))?;

    replace_current_binary(&prepared.extracted_bin, &current_exe)?;

    // явно удаляем tmp-директорию до перезапуска/выхода
    drop(prepared);

    Ok(current_exe)
}

/// запускает обновленный бинарник с теми же аргументами командной строки
pub fn spawn_restarted(exe_path: &Path) -> Result<(), String> {
    let mut cmd = Command::new(exe_path);
    cmd.args(std::env::args_os().skip(1));
    cmd.spawn()
        .map_err(|e| format!("Не удалось запустить обновленный бинарник: {e}"))?;
    Ok(())
}

/// удаляет оставшиеся после обновления .old и .new файлы рядом с бинарником
pub fn cleanup_old_binary() {
    let Ok(current_exe) = std::env::current_exe() else {
        return;
    };
    let Some(exe_dir) = current_exe.parent() else {
        return;
    };

    let old_path = exe_dir.join(format!("{BINARY_NAME}.old"));
    let new_path = exe_dir.join(format!("{BINARY_NAME}.new"));
    let _ = fs::remove_file(&new_path);

    if old_path.exists() && fs::remove_file(&old_path).is_err() {
        // на Windows старый процесс может еще завершаться пару сотен миллисекунд
        tauri::async_runtime::spawn(async move {
            for delay_ms in [400_u64, 1200, 2500] {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                if fs::remove_file(&old_path).is_ok() || !old_path.exists() {
                    break;
                }
            }
        });
    }
}
