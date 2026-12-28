// самообновление Pluck из GitHub Releases: проверка версии по semver, скачивание архива платформы,
// распаковка бинарника (и start.sh на Linux), подмена файлов и перезапуск приложения (update_app в lib.rs)

use serde::Serialize;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::i18n;

const PKG_VERSION: &str = env!("CARGO_PKG_VERSION");
const PKG_REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");

// имя бинарника в релизном архиве зависит от платформы
#[cfg(target_os = "windows")]
const BINARY_NAME: &str = "pluck.exe";
#[cfg(not(target_os = "windows"))]
const BINARY_NAME: &str = "pluck";

#[cfg(target_os = "linux")]
const START_SCRIPT_NAME: &str = "start.sh";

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
        fs::create_dir_all(&dir)
            .map_err(|e| i18n::tf("backend.updater.err_create_temp_dir", &[("err", &e)]))?;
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

// результат распаковки архива во временную папку
struct ExtractedFiles {
    bin: PathBuf,
    #[cfg(target_os = "linux")]
    start_script: Option<PathBuf>,
}

/// готовое к установке обновление: версия, распакованные файлы и владелец временной папки
pub struct PreparedUpdate {
    pub version: String,
    extracted_bin: PathBuf,
    #[cfg(target_os = "linux")]
    extracted_start_script: Option<PathBuf>,
    _tmp_dir: TempDirGuard,
}

/// текущая версия приложения без префикса v (из Cargo.toml)
pub fn current_version() -> &'static str {
    normalize_version(PKG_VERSION)
}

/// URL репозитория приложения из Cargo.toml
pub fn repository_url() -> &'static str {
    PKG_REPOSITORY.trim()
}

/// формирует raw-ссылку на файл в ветке main репозитория из Cargo.toml
pub fn raw_file_url(rel_path: &str) -> Result<String, String> {
    let (owner, repo) = parse_github_repo(PKG_REPOSITORY)?;
    let clean_path = rel_path.trim_start_matches('/');
    Ok(format!(
        "https://raw.githubusercontent.com/{owner}/{repo}/refs/heads/main/{clean_path}"
    ))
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
        return Err(i18n::t("backend.updater.err_repo_not_set"));
    }

    let path = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("github.com/"))
        .or_else(|| trimmed.strip_prefix("git@github.com:"))
        .ok_or_else(|| {
            i18n::tf(
                "backend.updater.err_unsupported_repo_url",
                &[("url", &trimmed)],
            )
        })?;

    let path = path.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = path.split('/');
    let owner = parts.next().unwrap_or("").trim();
    let repo = parts.next().unwrap_or("").trim();

    if owner.is_empty() || repo.is_empty() || parts.next().is_some() {
        return Err(i18n::tf(
            "backend.updater.err_invalid_repo_path",
            &[("url", &trimmed)],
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
        .map_err(|e| i18n::tf("backend.updater.err_create_http_client", &[("err", &e)]))
}

// клиент для скачивания релизного архива с таймаутом подключения
fn build_download_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .user_agent(format!("pluck/{PKG_VERSION}"))
        .connect_timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| i18n::tf("backend.updater.err_create_download_client", &[("err", &e)]))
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
        return Err(i18n::t("backend.updater.err_no_releases"));
    }
    Err(i18n::tf(
        "backend.updater.err_extract_tag",
        &[("location", &location)],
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
        .map_err(|e| i18n::tf("backend.updater.err_fetch_latest", &[("err", &e)]))?;

    let status = resp.status();
    if status.is_redirection() {
        let location = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| i18n::t("backend.updater.err_missing_location"))?;
        return extract_tag_from_location(location);
    }

    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(i18n::t("backend.updater.err_repo_not_found"));
    }

    Err(i18n::tf(
        "backend.updater.err_unexpected_github_status",
        &[("status", &status)],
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
                error: Some(i18n::t("backend.updater.err_unsupported_platform")),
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
        .map_err(|e| i18n::tf("backend.updater.err_download_archive", &[("err", &e)]))?
        .error_for_status()
        .map_err(|e| i18n::tf("backend.updater.err_archive_http_status", &[("err", &e)]))?;

    let total = resp.content_length();
    let mut file = fs::File::create(dest)
        .map_err(|e| i18n::tf("backend.updater.err_create_temp_archive", &[("err", &e)]))?;

    let started = Instant::now();
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut downloaded: u64 = 0;

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| i18n::tf("backend.updater.err_archive_chunk", &[("err", &e)]))?
    {
        file.write_all(&chunk)
            .map_err(|e| i18n::tf("backend.updater.err_write_archive", &[("err", &e)]))?;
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
        .map_err(|e| i18n::tf("backend.updater.err_flush_archive", &[("err", &e)]))?;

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

// достает из tar.gz обязательный бинарник pluck и опциональный start.sh, пропуская служебные записи
#[cfg(target_os = "linux")]
fn extract_files_from_archive(
    archive_path: &Path,
    out_dir: &Path,
) -> Result<ExtractedFiles, String> {
    let out_bin = out_dir.join(BINARY_NAME);
    let out_script = out_dir.join(START_SCRIPT_NAME);

    let file = fs::File::open(archive_path)
        .map_err(|e| i18n::tf("backend.updater.err_open_archive", &[("err", &e)]))?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);

    let entries = archive
        .entries()
        .map_err(|e| i18n::tf("backend.updater.err_read_targz", &[("err", &e)]))?;

    let mut found_bin = false;
    let mut found_script = false;

    for entry in entries {
        let mut entry = entry
            .map_err(|e| i18n::tf("backend.updater.err_corrupt_targz_entry", &[("err", &e)]))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let file_name = entry
            .path()
            .map_err(|e| i18n::tf("backend.updater.err_invalid_targz_path", &[("err", &e)]))?
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned);

        match file_name.as_deref() {
            Some(BINARY_NAME) if !found_bin => {
                let mut out = fs::File::create(&out_bin).map_err(|e| {
                    i18n::tf("backend.updater.err_create_temp_binary", &[("err", &e)])
                })?;
                std::io::copy(&mut entry, &mut out)
                    .map_err(|e| i18n::tf("backend.updater.err_extract_binary", &[("err", &e)]))?;
                out.sync_all()
                    .map_err(|e| i18n::tf("backend.updater.err_sync_binary", &[("err", &e)]))?;
                found_bin = true;
            }
            Some(START_SCRIPT_NAME) if !found_script => {
                // ошибка распаковки вспомогательного start.sh не должна срывать обновление бинарника
                if let Ok(mut out) = fs::File::create(&out_script) {
                    if std::io::copy(&mut entry, &mut out).is_ok() && out.sync_all().is_ok() {
                        found_script = true;
                    } else {
                        let _ = fs::remove_file(&out_script);
                    }
                }
            }
            _ => continue,
        }

        if found_bin && found_script {
            break;
        }
    }

    if !found_bin {
        return Err(i18n::tf(
            "backend.updater.err_binary_not_found",
            &[("name", &BINARY_NAME)],
        ));
    }

    let start_script = found_script
        .then_some(out_script)
        .filter(|p| fs::metadata(p).is_ok_and(|m| m.len() > 0));

    Ok(ExtractedFiles {
        bin: out_bin,
        start_script,
    })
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
fn extract_files_from_archive(
    archive_path: &Path,
    out_dir: &Path,
) -> Result<ExtractedFiles, String> {
    let out_bin = out_dir.join(BINARY_NAME);
    let extract_dir = out_dir.join("extracted");
    fs::create_dir_all(&extract_dir)
        .map_err(|e| i18n::tf("backend.updater.err_create_extract_dir", &[("err", &e)]))?;

    let file = fs::File::open(archive_path)
        .map_err(|e| i18n::tf("backend.updater.err_open_archive", &[("err", &e)]))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| i18n::tf("backend.updater.err_read_zip", &[("err", &e)]))?;
    archive
        .extract(&extract_dir)
        .map_err(|e| i18n::tf("backend.updater.err_extract_zip", &[("err", &e)]))?;

    let found = find_file_recursive(&extract_dir, BINARY_NAME).ok_or_else(|| {
        i18n::tf(
            "backend.updater.err_binary_not_found",
            &[("name", &BINARY_NAME)],
        )
    })?;

    fs::rename(&found, &out_bin)
        .or_else(|_| fs::copy(&found, &out_bin).map(|_| ()))
        .map_err(|e| i18n::tf("backend.updater.err_move_binary", &[("err", &e)]))?;

    Ok(ExtractedFiles { bin: out_bin })
}

// на остальных платформах самообновление не поддерживается
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn extract_files_from_archive(
    _archive_path: &Path,
    _out_dir: &Path,
) -> Result<ExtractedFiles, String> {
    Err(i18n::t("backend.updater.err_unsupported_platform"))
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
        return Err(i18n::t("backend.updater.err_latest_unknown"));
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
        .ok_or_else(|| i18n::t("backend.updater.err_download_url_missing"))?;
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

    let archive_for_task = archive_path.clone();
    let out_dir_for_task = tmp_dir.path().to_path_buf();

    let extracted = tokio::task::spawn_blocking(move || {
        extract_files_from_archive(&archive_for_task, &out_dir_for_task)
    })
    .await
    .map_err(|e| i18n::tf("backend.updater.err_extract_task", &[("err", &e)]))??;

    // пустой бинарник считаем ошибкой, чтобы не подменить рабочее приложение
    let size = fs::metadata(&extracted.bin)
        .map_err(|e| i18n::tf("backend.updater.err_extracted_binary_meta", &[("err", &e)]))?
        .len();
    if size == 0 {
        return Err(i18n::t("backend.updater.err_extracted_binary_empty"));
    }

    // архив больше не нужен, освобождаем место сразу
    let _ = fs::remove_file(&archive_path);

    Ok(Some(PreparedUpdate {
        version: latest,
        extracted_bin: extracted.bin,
        #[cfg(target_os = "linux")]
        extracted_start_script: extracted.start_script,
        _tmp_dir: tmp_dir,
    }))
}

// подменяет текущий бинарник: копирует новый рядом как .new; на Windows сначала переименовывает старый в .old
fn replace_current_binary(extracted_bin: &Path, current_exe: &Path) -> Result<(), String> {
    let exe_dir = current_exe
        .parent()
        .ok_or_else(|| i18n::t("backend.updater.err_current_exe_dir"))?;

    let staged_new = exe_dir.join(format!("{BINARY_NAME}.new"));
    let _ = fs::remove_file(&staged_new);

    fs::copy(extracted_bin, &staged_new).map_err(|e| {
        i18n::tf(
            "backend.updater.err_copy_new_binary",
            &[("dir", &exe_dir.display()), ("err", &e)],
        )
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // на Unix сразу даем новому файлу права на исполнение
        fs::set_permissions(&staged_new, fs::Permissions::from_mode(0o755))
            .map_err(|e| i18n::tf("backend.updater.err_set_exec_permissions", &[("err", &e)]))?;
    }

    #[cfg(target_os = "windows")]
    {
        // на Windows работающий exe нельзя заменить, поэтому делаем два rename с откатом
        let backup_old = exe_dir.join(format!("{BINARY_NAME}.old"));
        let _ = fs::remove_file(&backup_old);

        if let Err(e) = fs::rename(current_exe, &backup_old) {
            let _ = fs::remove_file(&staged_new);
            return Err(i18n::tf(
                "backend.updater.err_rename_current_exe",
                &[("err", &e)],
            ));
        }

        if let Err(e) = fs::rename(&staged_new, current_exe) {
            let _ = fs::rename(&backup_old, current_exe);
            let _ = fs::remove_file(&staged_new);
            return Err(i18n::tf("backend.updater.err_replace_exe", &[("err", &e)]));
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        if let Err(e) = fs::rename(&staged_new, current_exe) {
            let _ = fs::remove_file(&staged_new);
            return Err(i18n::tf(
                "backend.updater.err_rename_binary",
                &[("err", &e)],
            ));
        }
    }

    Ok(())
}

// атомарно обновляет start.sh рядом с бинарником, если скрипт уже присутствует в папке
#[cfg(target_os = "linux")]
fn replace_start_script(extracted_script: &Path, current_exe: &Path) {
    use std::os::unix::fs::PermissionsExt;

    let Some(exe_dir) = current_exe.parent() else {
        return;
    };
    let target = exe_dir.join(START_SCRIPT_NAME);
    if !target.is_file() {
        return;
    }

    let staged = exe_dir.join(format!("{START_SCRIPT_NAME}.new"));
    let _ = fs::remove_file(&staged);

    let res = fs::copy(extracted_script, &staged)
        .and_then(|_| fs::set_permissions(&staged, fs::Permissions::from_mode(0o755)))
        .and_then(|_| fs::rename(&staged, &target));

    if let Err(err) = res {
        let _ = fs::remove_file(&staged);
        eprintln!("[updater] не удалось обновить {START_SCRIPT_NAME}: {err}");
    }
}

/// заменяет текущий бинарник (и start.sh на Linux) и удаляет временную папку; возвращает путь к новому бинарнику
pub fn apply_prepared_update(prepared: PreparedUpdate) -> Result<PathBuf, String> {
    // захватываем путь до замены (на Linux /proc/self/exe после rename помечается "(deleted)")
    let current_exe = std::env::current_exe()
        .map_err(|e| i18n::tf("backend.updater.err_current_exe_path", &[("err", &e)]))?;

    replace_current_binary(&prepared.extracted_bin, &current_exe)?;

    #[cfg(target_os = "linux")]
    if let Some(ref script) = prepared.extracted_start_script {
        replace_start_script(script, &current_exe);
    }

    // явно удаляем tmp-директорию до перезапуска/выхода
    drop(prepared);

    Ok(current_exe)
}

/// запускает обновленный бинарник (или start.sh на Linux, если приложение запускалось через него), исключая deep-link URL
pub fn spawn_restarted(exe_path: &Path) -> Result<(), String> {
    // отбрасываем pluck://, чтобы после самообновления не переоткрывалась старая ссылка
    let args: Vec<OsString> = std::env::args_os()
        .skip(1)
        .filter(|arg| {
            let text = arg.to_string_lossy();
            !crate::deep_link::is_deep_link_arg(&text)
        })
        .collect();

    // если текущий запуск шел через start.sh, перезапускаем через обновленный скрипт для применения нового .desktop
    #[cfg(target_os = "linux")]
    if std::env::var_os("PLUCK_VIA_START_SH").is_some() {
        if let Some(start_script) = exe_path.parent().map(|d| d.join(START_SCRIPT_NAME)) {
            if start_script.is_file() {
                let mut cmd = Command::new(&start_script);
                if std::env::var_os("PLUCK_NO_DESKTOP").is_some() {
                    cmd.arg("--no-desktop");
                }
                cmd.args(&args);
                if cmd.spawn().is_ok() {
                    return Ok(());
                }
            }
        }
    }

    let mut cmd = Command::new(exe_path);
    cmd.args(&args);
    cmd.spawn()
        .map_err(|e| i18n::tf("backend.updater.err_spawn_restarted", &[("err", &e)]))?;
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

    #[cfg(target_os = "linux")]
    {
        let _ = fs::remove_file(exe_dir.join(format!("{START_SCRIPT_NAME}.new")));
    }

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
