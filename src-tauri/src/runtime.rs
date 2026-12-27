// управление версиями .NET 10 и Lampac: скачивание и распаковка, хранение до трех версий в runtime/,
// откат к предыдущей версии, state.json и симлинки data/cache и data/database на активную версию

use crate::i18n;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;

// сколько версий каждого компонента храним на диске (текущая, предыдущая и запас)
const MAX_VERSIONS: usize = 3;
const DOTNET_CHANNEL: &str = "10.0";
const LAMPAC_LATEST_URL: &str = "https://github.com/lampac-nextgen/lampac/releases/latest";
const LAMPAC_DOWNLOAD_BASE: &str = "https://github.com/lampac-nextgen/lampac/releases/download";
const USER_AGENT: &str = "lampac-client/0.1";

/// сохраненное в runtime/state.json состояние установленных версий .NET и Lampac
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct RuntimeState {
    #[serde(default)]
    pub dotnet: ComponentState,
    #[serde(default)]
    pub lampac: ComponentState,
}

/// текущая, предыдущая и недавно установленные версии одного компонента
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ComponentState {
    pub current: Option<String>,
    pub previous: Option<String>,
    #[serde(default)]
    pub installed: Vec<String>,
}

// результат HEAD-запроса к aka.ms: версия, прямая ссылка и формат архива
struct DotnetRelease {
    version: String,
    url: String,
    is_zip: bool,
}

/// информация об обновлении одного компонента для check_updates
#[derive(Debug, Serialize)]
pub struct ComponentUpdate {
    pub current: Option<String>,
    pub latest: Option<String>,
    pub has_update: bool,
    pub error: Option<String>,
}

/// результат проверки обновлений .NET и Lampac для check_updates
#[derive(Debug, Serialize)]
pub struct UpdatesReport {
    pub dotnet: ComponentUpdate,
    pub lampac: ComponentUpdate,
}

/// событие прогресса, которое lib.rs транслирует фронтенду как runtime-progress (store.js)
#[derive(Debug, Clone, Serialize)]
pub struct ProgressEvent {
    pub component: &'static str, // компонент: "dotnet" или "lampac"
    pub stage: &'static str,     // стадия: "checking", "downloading", "extracting" или "done"
    pub version: Option<String>,
    pub downloaded: u64,
    pub total: Option<u64>,
    pub speed_bps: u64,
}

/// папка, в которой лежит исполняемый файл Pluck; рядом хранятся runtime/, config/ и data/
pub fn app_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    exe.parent()
        .map(|p| p.to_path_buf())
        .ok_or_else(|| i18n::t("backend.runtime.err_app_dir"))
}

/// папка webview/ с профилем и кешем встроенного WebView
pub fn webview_dir() -> Result<PathBuf, String> {
    Ok(app_dir()?.join("webview"))
}

/// папка runtime/ с установленными версиями .NET/Lampac и state.json
pub fn runtime_dir() -> Result<PathBuf, String> {
    Ok(app_dir()?.join("runtime"))
}

/// папка config/ с пользовательскими init.conf и passwd
pub fn config_dir() -> Result<PathBuf, String> {
    Ok(app_dir()?.join("config"))
}

/// папка data/ с кешем и базами Lampac
pub fn data_dir() -> Result<PathBuf, String> {
    Ok(app_dir()?.join("data"))
}

/// путь к runtime/state.json
pub fn state_path() -> Result<PathBuf, String> {
    Ok(runtime_dir()?.join("state.json"))
}

/// читает state.json; при отсутствии файла возвращает пустое состояние
pub fn load_state() -> Result<RuntimeState, String> {
    let path = state_path()?;
    if !path.is_file() {
        return Ok(RuntimeState::default());
    }
    let raw = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
    serde_json::from_str(&raw)
        .map_err(|e| i18n::tf("backend.runtime.err_invalid_state", &[("err", &e)]))
}

/// сохраняет state.json, создавая папку runtime/ при необходимости
pub fn save_state(state: &RuntimeState) -> Result<(), String> {
    let dir = runtime_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(state).map_err(|e| e.to_string())?;
    std::fs::write(state_path()?, json).map_err(|e| e.to_string())
}

// приводит версию к имени папки вида vX.Y.Z и запрещает опасные символы в пути
fn format_version_dir(version: &str) -> Result<String, String> {
    let clean = version.trim();
    if clean.is_empty() || clean.contains('/') || clean.contains('\\') || clean.contains("..") {
        return Err(i18n::tf(
            "backend.runtime.err_invalid_version",
            &[("version", &clean)],
        ));
    }
    if clean.starts_with('v') {
        Ok(clean.to_string())
    } else {
        Ok(format!("v{clean}"))
    }
}

/// папка конкретной версии .NET внутри runtime/dotnet
pub fn dotnet_version_dir(version: &str) -> Result<PathBuf, String> {
    Ok(runtime_dir()?
        .join("dotnet")
        .join(format_version_dir(version)?))
}

/// путь к исполняемому файлу dotnet в папке версии
pub fn dotnet_bin_in(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        dir.join("dotnet.exe")
    } else {
        dir.join("dotnet")
    }
}

/// папка конкретной версии Lampac внутри runtime/lampac
pub fn lampac_version_dir(version: &str) -> Result<PathBuf, String> {
    Ok(runtime_dir()?
        .join("lampac")
        .join(format_version_dir(version)?))
}

// определяет RID, расширение архива и формат zip/tar.gz для текущей платформы
fn dotnet_platform() -> Result<(&'static str, &'static str, bool), String> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Ok(("linux-x64", "tar.gz", false)),
        ("linux", "aarch64") => Ok(("linux-arm64", "tar.gz", false)),
        ("windows", "x86_64") => Ok(("win-x64", "zip", true)),
        ("windows", "aarch64") => Ok(("win-arm64", "zip", true)),
        (os, arch) => Err(i18n::tf(
            "backend.runtime.err_unsupported_platform",
            &[("os", &os), ("arch", &arch)],
        )),
    }
}

// узнает актуальный патч .NET 10 и прямую ссылку на архив через редирект aka.ms
async fn latest_dotnet_release() -> Result<DotnetRelease, String> {
    let (rid, ext, is_zip) = dotnet_platform()?;
    let aka_url = format!("https://aka.ms/dotnet/{DOTNET_CHANNEL}/aspnetcore-runtime-{rid}.{ext}");

    let client = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client
        .head(&aka_url)
        .send()
        .await
        .map_err(|e| e.to_string())?;

    if !resp.status().is_redirection() {
        return Err(i18n::tf(
            "backend.runtime.err_aka_redirect",
            &[("status", &resp.status())],
        ));
    }

    let location = resp
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| i18n::t("backend.runtime.err_aka_location"))?;

    let version = location
        .split_once("/Runtime/")
        .and_then(|(_, rest)| rest.split('/').next())
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            i18n::tf(
                "backend.runtime.err_aka_version",
                &[("location", &location)],
            )
        })?;

    Ok(DotnetRelease {
        version: version.to_string(),
        url: location.to_string(),
        is_zip,
    })
}

// узнает последний тег релиза Lampac через заголовок Location редиректа GitHub
async fn latest_lampac_tag() -> Result<String, String> {
    let client = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;

    let resp = client
        .head(LAMPAC_LATEST_URL)
        .send()
        .await
        .map_err(|e| e.to_string())?;

    if !resp.status().is_redirection() {
        return Err(i18n::tf(
            "backend.runtime.err_github_redirect",
            &[("status", &resp.status())],
        ));
    }

    let location = resp
        .headers()
        .get(reqwest::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| i18n::t("backend.runtime.err_github_location"))?;

    let tag = location
        .rsplit_once("/releases/tag/")
        .map(|(_, t)| t.split('?').next().unwrap_or(t))
        .filter(|t| !t.is_empty())
        .ok_or_else(|| i18n::tf("backend.runtime.err_github_tag", &[("location", &location)]))?;

    Ok(tag.to_string())
}

// скачивает файл чанками и вызывает on_chunk не чаще раза в 80 мс для обновления прогресса
async fn download_to_file(
    url: &str,
    dest: &Path,
    on_chunk: &mut impl FnMut(u64, Option<u64>, u64),
) -> Result<(), String> {
    let client = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .build()
        .map_err(|e| e.to_string())?;

    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?;

    let total = resp.content_length();
    let mut file = tokio::fs::File::create(dest)
        .await
        .map_err(|e| e.to_string())?;

    let mut downloaded: u64 = 0;
    let start = Instant::now();
    let mut last_emit = Instant::now();

    on_chunk(0, total, 0);

    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        file.write_all(&chunk).await.map_err(|e| e.to_string())?;
        downloaded += chunk.len() as u64;

        if last_emit.elapsed() >= Duration::from_millis(80) {
            let elapsed = start.elapsed().as_secs_f64().max(0.001);
            let speed_bps = (downloaded as f64 / elapsed) as u64;
            on_chunk(downloaded, total, speed_bps);
            last_emit = Instant::now();
        }
    }

    file.flush().await.map_err(|e| e.to_string())?;
    let elapsed = start.elapsed().as_secs_f64().max(0.001);
    let speed_bps = (downloaded as f64 / elapsed) as u64;
    on_chunk(downloaded, total, speed_bps);
    Ok(())
}

// скачивает архив Lampac, пробуя тег с префиксом v и без него на случай отличий в именовании релизов
async fn download_lampac_archive(
    tag: &str,
    dest: &Path,
    on_chunk: &mut impl FnMut(u64, Option<u64>, u64),
) -> Result<(), String> {
    let primary = format!("{LAMPAC_DOWNLOAD_BASE}/{tag}/lampac-nextgen.zip");
    match download_to_file(&primary, dest, on_chunk).await {
        Ok(()) => Ok(()),
        Err(first_err) => {
            let alt_tag = match tag.strip_prefix('v') {
                Some(stripped) => stripped.to_string(),
                None => format!("v{tag}"),
            };
            let fallback = format!("{LAMPAC_DOWNLOAD_BASE}/{alt_tag}/lampac-nextgen.zip");
            download_to_file(&fallback, dest, on_chunk)
                .await
                .map_err(|_| first_err)
        }
    }
}

// распаковывает zip-архив (Windows-сборки .NET и релизы Lampac)
fn extract_zip(archive_path: &Path, target_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(target_dir).map_err(|e| e.to_string())?;
    let file = std::fs::File::open(archive_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    archive.extract(target_dir).map_err(|e| e.to_string())?;
    Ok(())
}

// распаковывает tar.gz-архив (Linux-сборка .NET)
fn extract_tar_gz(archive_path: &Path, target_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(target_dir).map_err(|e| e.to_string())?;
    let file = std::fs::File::open(archive_path).map_err(|e| e.to_string())?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(gz);
    archive.unpack(target_dir).map_err(|e| e.to_string())?;
    Ok(())
}

// добавляет версию в конец списка недавних, избегая дублей
fn push_recent(list: &mut Vec<String>, version: &str) {
    list.retain(|v| v != version);
    list.push(version.to_string());
}

// дописывает к итоговому сообщению суффикс об удаленных старых версиях с учетом плюрализации
fn append_removed_suffix(msg: &mut String, removed: &[String]) {
    if !removed.is_empty() {
        let joined = removed.join(", ");
        let suffix = i18n::tp(
            "backend.runtime.removed_old",
            removed.len() as u64,
            &[("list", &joined)],
        );
        msg.push_str(&format!(" ({suffix})"));
    }
}

// удаляет старые версии сверх лимита, не трогая защищенные; для Lampac предварительно снимает симлинки data
fn prune_versions(
    installed: &mut Vec<String>,
    protected: &[Option<&str>],
    base_dir: &Path,
    unlink_lampac: bool,
) -> Result<Vec<String>, String> {
    let mut removed = Vec::new();

    while installed.len() > MAX_VERSIONS {
        let idx = installed
            .iter()
            .position(|v| !protected.iter().any(|p| *p == Some(v.as_str())));

        let Some(idx) = idx else { break };
        let old = installed.remove(idx);

        if let Ok(dir_name) = format_version_dir(&old) {
            let dir = base_dir.join(dir_name);
            if unlink_lampac {
                unlink_if_symlink(&dir.join("database"))?;
                unlink_if_symlink(&dir.join("cache"))?;
            }
            if dir.exists() {
                std::fs::remove_dir_all(&dir).map_err(|e| {
                    i18n::tf(
                        "backend.runtime.err_prune_failed",
                        &[("path", &dir.display()), ("err", &e)],
                    )
                })?;
            }
        }
        removed.push(old);
    }

    Ok(removed)
}

// публичный лимит хранимых версий для get_runtime_status
pub const MAX_STORED_VERSIONS: usize = MAX_VERSIONS;

// строит прямую ссылку на архив конкретной версии .NET для текущей платформы
fn dotnet_archive_url(version: &str) -> Result<(String, bool), String> {
    let (rid, ext, is_zip) = dotnet_platform()?;
    let clean = version.trim().trim_start_matches('v');
    let url = format!(
        "https://builds.dotnet.microsoft.com/dotnet/aspnetcore/Runtime/{clean}/aspnetcore-runtime-{clean}-{rid}.{ext}"
    );
    Ok((url, is_zip))
}

// скачивает архив .NET во временную папку, распаковывает в целевую и удаляет архив; шлет ProgressEvent
async fn download_and_extract_dotnet(
    version: &str,
    url: &str,
    is_zip: bool,
    target_dir: &Path,
    on_progress: &mut impl FnMut(ProgressEvent),
) -> Result<(), String> {
    let ext = if is_zip { "zip" } else { "tar.gz" };
    let archive_path = std::env::temp_dir().join(format!("lampac-dotnet-{version}.{ext}"));

    let ver_ref = version.to_string();
    download_to_file(url, &archive_path, &mut |downloaded, total, speed_bps| {
        on_progress(ProgressEvent {
            component: "dotnet",
            stage: "downloading",
            version: Some(ver_ref.clone()),
            downloaded,
            total,
            speed_bps,
        });
    })
    .await?;

    on_progress(ProgressEvent {
        component: "dotnet",
        stage: "extracting",
        version: Some(version.to_string()),
        downloaded: 0,
        total: None,
        speed_bps: 0,
    });

    // распаковка синхронная, поэтому уводим ее в blocking-пул tokio
    let archive_clone = archive_path.clone();
    let target_clone = target_dir.to_path_buf();
    let res = tokio::task::spawn_blocking(move || {
        if is_zip {
            extract_zip(&archive_clone, &target_clone)
        } else {
            extract_tar_gz(&archive_clone, &target_clone)
        }
    })
    .await;

    let _ = tokio::fs::remove_file(&archive_path).await;
    res.map_err(|e| e.to_string())??;
    Ok(())
}

/// устанавливает или обновляет .NET 10, запоминает previous, хранит не более 3 версий и шлет прогресс
pub async fn update_dotnet(mut on_progress: impl FnMut(ProgressEvent)) -> Result<String, String> {
    on_progress(ProgressEvent {
        component: "dotnet",
        stage: "checking",
        version: None,
        downloaded: 0,
        total: None,
        speed_bps: 0,
    });

    let release = latest_dotnet_release().await?;
    let mut state = load_state()?;
    let target_dir = dotnet_version_dir(&release.version)?;

    // если версия уже текущая и бинарь на месте, повторно не качаем
    if state.dotnet.current.as_deref() == Some(release.version.as_str())
        && dotnet_bin_in(&target_dir).is_file()
    {
        on_progress(ProgressEvent {
            component: "dotnet",
            stage: "done",
            version: Some(release.version.clone()),
            downloaded: 0,
            total: None,
            speed_bps: 0,
        });
        return Ok(i18n::tf(
            "backend.runtime.dotnet_up_to_date",
            &[("version", &release.version)],
        ));
    }

    if !dotnet_bin_in(&target_dir).is_file() {
        download_and_extract_dotnet(
            &release.version,
            &release.url,
            release.is_zip,
            &target_dir,
            &mut on_progress,
        )
        .await?;
    }

    // старую версию сохраняем как previous для последующего отката
    let old = state.dotnet.current.replace(release.version.clone());
    if let Some(ref prev) = old {
        if prev != &release.version {
            state.dotnet.previous = Some(prev.clone());
        }
    }
    push_recent(&mut state.dotnet.installed, &release.version);

    let current_ref = state.dotnet.current.clone();
    let prev_ref = state.dotnet.previous.clone();
    let removed = prune_versions(
        &mut state.dotnet.installed,
        &[current_ref.as_deref(), prev_ref.as_deref(), old.as_deref()],
        &runtime_dir()?.join("dotnet"),
        false,
    )?;

    save_state(&state)?;

    on_progress(ProgressEvent {
        component: "dotnet",
        stage: "done",
        version: Some(release.version.clone()),
        downloaded: 0,
        total: None,
        speed_bps: 0,
    });

    let mut msg = match old {
        Some(prev) => i18n::tf(
            "backend.runtime.dotnet_updated",
            &[("prev", &prev), ("version", &release.version)],
        ),
        None => i18n::tf(
            "backend.runtime.dotnet_installed",
            &[("version", &release.version)],
        ),
    };
    if !removed.is_empty() {
        let joined = removed.join(", ");
        let suffix = i18n::tp(
            "backend.runtime.removed_old",
            removed.len() as u64,
            &[("list", &joined)],
        );
        msg.push_str(&format!(" ({suffix})"));
    }
    Ok(msg)
}

/// откатывает .NET на previous: из локальной папки или повторным скачиванием, затем чистит лишние версии
pub async fn downgrade_dotnet(
    mut on_progress: impl FnMut(ProgressEvent),
) -> Result<String, String> {
    let mut state = load_state()?;

    let target_ver = state
        .dotnet
        .previous
        .clone()
        .ok_or_else(|| i18n::t("backend.runtime.dotnet_downgrade_unavailable"))?;

    if state.dotnet.current.as_deref() == Some(target_ver.as_str()) {
        return Err(i18n::tf(
            "backend.runtime.dotnet_already_active",
            &[("version", &target_ver)],
        ));
    }

    let target_dir = dotnet_version_dir(&target_ver)?;
    // если папка предыдущей версии еще на диске, перекачивать архив не нужно
    let redownloaded = if dotnet_bin_in(&target_dir).is_file() {
        false
    } else {
        let (url, is_zip) = dotnet_archive_url(&target_ver)?;
        download_and_extract_dotnet(&target_ver, &url, is_zip, &target_dir, &mut on_progress)
            .await?;
        true
    };

    let from = state.dotnet.current.replace(target_ver.clone());
    state.dotnet.previous = None;
    push_recent(&mut state.dotnet.installed, &target_ver);

    let current_ref = state.dotnet.current.clone();
    let removed = prune_versions(
        &mut state.dotnet.installed,
        &[current_ref.as_deref(), from.as_deref()],
        &runtime_dir()?.join("dotnet"),
        false,
    )?;

    save_state(&state)?;

    on_progress(ProgressEvent {
        component: "dotnet",
        stage: "done",
        version: Some(target_ver.clone()),
        downloaded: 0,
        total: None,
        speed_bps: 0,
    });

    let source = if redownloaded {
        i18n::t("backend.runtime.source_redownloaded")
    } else {
        i18n::t("backend.runtime.source_local")
    };
    let from_ver = from.unwrap_or_else(|| i18n::t("common.unknown"));
    let mut msg = i18n::tf(
        "backend.runtime.dotnet_downgraded",
        &[
            ("from", &from_ver),
            ("to", &target_ver),
            ("source", &source),
        ],
    );
    append_removed_suffix(&mut msg, &removed);
    Ok(msg)
}

/// обновляет Lampac до последнего тега: скачивает zip, распаковывает и переключает state; шлет прогресс
pub async fn update_lampac(mut on_progress: impl FnMut(ProgressEvent)) -> Result<String, String> {
    on_progress(ProgressEvent {
        component: "lampac",
        stage: "checking",
        version: None,
        downloaded: 0,
        total: None,
        speed_bps: 0,
    });

    let tag = latest_lampac_tag().await?;
    let mut state = load_state()?;
    let target_dir = lampac_version_dir(&tag)?;

    // если тег уже текущий и Core.dll на месте, повторно не качаем
    if state.lampac.current.as_deref() == Some(tag.as_str())
        && target_dir.join("Core.dll").is_file()
    {
        on_progress(ProgressEvent {
            component: "lampac",
            stage: "done",
            version: Some(tag.clone()),
            downloaded: 0,
            total: None,
            speed_bps: 0,
        });
        return Ok(i18n::tf(
            "backend.runtime.lampac_up_to_date",
            &[("version", &tag)],
        ));
    }

    if !target_dir.join("Core.dll").is_file() {
        let archive_path = std::env::temp_dir().join(format!("lampac-{tag}.zip"));
        let tag_ref = tag.clone();
        download_lampac_archive(&tag, &archive_path, &mut |downloaded, total, speed_bps| {
            on_progress(ProgressEvent {
                component: "lampac",
                stage: "downloading",
                version: Some(tag_ref.clone()),
                downloaded,
                total,
                speed_bps,
            });
        })
        .await?;

        on_progress(ProgressEvent {
            component: "lampac",
            stage: "extracting",
            version: Some(tag.clone()),
            downloaded: 0,
            total: None,
            speed_bps: 0,
        });

        let archive_clone = archive_path.clone();
        let target_clone = target_dir.clone();
        let res =
            tokio::task::spawn_blocking(move || extract_zip(&archive_clone, &target_clone)).await;

        let _ = tokio::fs::remove_file(&archive_path).await;
        res.map_err(|e| e.to_string())??;
    }

    // прежнюю версию сохраняем как previous для отката
    let old = state.lampac.current.replace(tag.clone());
    if let Some(ref prev) = old {
        if prev != &tag {
            state.lampac.previous = Some(prev.clone());
        }
    }
    push_recent(&mut state.lampac.installed, &tag);

    let current_ref = state.lampac.current.clone();
    let prev_ref = state.lampac.previous.clone();
    let removed = prune_versions(
        &mut state.lampac.installed,
        &[current_ref.as_deref(), prev_ref.as_deref()],
        &runtime_dir()?.join("lampac"),
        true,
    )?;

    save_state(&state)?;

    on_progress(ProgressEvent {
        component: "lampac",
        stage: "done",
        version: Some(tag.clone()),
        downloaded: 0,
        total: None,
        speed_bps: 0,
    });

    let mut msg = match old {
        Some(prev) => i18n::tf(
            "backend.runtime.lampac_updated",
            &[("prev", &prev), ("version", &tag)],
        ),
        None => i18n::tf("backend.runtime.lampac_installed", &[("version", &tag)]),
    };
    append_removed_suffix(&mut msg, &removed);
    Ok(msg)
}

/// откатывает Lampac на previous и при необходимости скачивает архив заново
pub async fn downgrade_lampac(
    mut on_progress: impl FnMut(ProgressEvent),
) -> Result<String, String> {
    let mut state = load_state()?;

    let target_tag = state
        .lampac
        .previous
        .clone()
        .ok_or_else(|| i18n::t("backend.runtime.lampac_downgrade_unavailable"))?;

    if state.lampac.current.as_deref() == Some(target_tag.as_str()) {
        return Err(i18n::tf(
            "backend.runtime.lampac_already_active",
            &[("version", &target_tag)],
        ));
    }

    let target_dir = lampac_version_dir(&target_tag)?;
    // если папка предыдущей версии еще на диске, архив не нужен
    let redownloaded = if target_dir.join("Core.dll").is_file() {
        false
    } else {
        let archive_path = std::env::temp_dir().join(format!("lampac-{target_tag}.zip"));
        let tag_ref = target_tag.clone();
        download_lampac_archive(
            &target_tag,
            &archive_path,
            &mut |downloaded, total, speed_bps| {
                on_progress(ProgressEvent {
                    component: "lampac",
                    stage: "downloading",
                    version: Some(tag_ref.clone()),
                    downloaded,
                    total,
                    speed_bps,
                });
            },
        )
        .await?;

        on_progress(ProgressEvent {
            component: "lampac",
            stage: "extracting",
            version: Some(target_tag.clone()),
            downloaded: 0,
            total: None,
            speed_bps: 0,
        });

        let archive_clone = archive_path.clone();
        let target_clone = target_dir.clone();
        let res =
            tokio::task::spawn_blocking(move || extract_zip(&archive_clone, &target_clone)).await;

        let _ = tokio::fs::remove_file(&archive_path).await;
        res.map_err(|e| e.to_string())??;
        true
    };

    let from = state.lampac.current.replace(target_tag.clone());
    state.lampac.previous = None;
    push_recent(&mut state.lampac.installed, &target_tag);

    let current_ref = state.lampac.current.clone();
    let removed = prune_versions(
        &mut state.lampac.installed,
        &[current_ref.as_deref(), from.as_deref()],
        &runtime_dir()?.join("lampac"),
        true,
    )?;

    save_state(&state)?;

    on_progress(ProgressEvent {
        component: "lampac",
        stage: "done",
        version: Some(target_tag.clone()),
        downloaded: 0,
        total: None,
        speed_bps: 0,
    });

    let source = if redownloaded {
        i18n::t("backend.runtime.source_redownloaded")
    } else {
        i18n::t("backend.runtime.source_local")
    };
    let from_ver = from.unwrap_or_else(|| i18n::t("common.unknown"));
    let mut msg = i18n::tf(
        "backend.runtime.lampac_downgraded",
        &[
            ("from", &from_ver),
            ("to", &target_tag),
            ("source", &source),
        ],
    );
    append_removed_suffix(&mut msg, &removed);
    Ok(msg)
}

/// проверяет новые версии .NET и Lampac легкими HEAD-запросами без скачивания; вызывается check_updates из lib.rs
pub async fn check_updates() -> Result<UpdatesReport, String> {
    let state = load_state()?;

    let dotnet = match latest_dotnet_release().await {
        Ok(rel) => {
            let has_update = state.dotnet.current.as_deref() != Some(rel.version.as_str());
            ComponentUpdate {
                current: state.dotnet.current,
                latest: Some(rel.version),
                has_update,
                error: None,
            }
        }
        Err(err) => ComponentUpdate {
            current: state.dotnet.current,
            latest: None,
            has_update: false,
            error: Some(err),
        },
    };

    let lampac = match latest_lampac_tag().await {
        Ok(tag) => {
            let has_update = state.lampac.current.as_deref() != Some(tag.as_str());
            ComponentUpdate {
                current: state.lampac.current,
                latest: Some(tag),
                has_update,
                error: None,
            }
        }
        Err(err) => ComponentUpdate {
            current: state.lampac.current,
            latest: None,
            has_update: false,
            error: Some(err),
        },
    };

    Ok(UpdatesReport { dotnet, lampac })
}

/// снимает симлинки data/cache и data/database со всех неактивных версий Lampac и создает их только в active_dir
pub fn sync_active_lampac_links(active_dir: &Path) -> Result<(), String> {
    let lampac_base = runtime_dir()?.join("lampac");
    let active_name = active_dir.file_name();

    if lampac_base.is_dir() {
        for entry in std::fs::read_dir(&lampac_base)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
        {
            let path = entry.path();
            if path.is_dir() && path.file_name() != active_name {
                unlink_if_symlink(&path.join("database"))?;
                unlink_if_symlink(&path.join("cache"))?;
            }
        }
    }

    let data = data_dir()?;
    link_dir(&data.join("database"), &active_dir.join("database"))?;
    link_dir(&data.join("cache"), &active_dir.join("cache"))?;
    Ok(())
}

/// переносит симлинки на текущую версию из state.json; нужно, когда обновление прошло при остановленном сервере
pub fn sync_active_lampac_links_from_state() -> Result<(), String> {
    let state = load_state()?;
    if let Some(ver) = state.lampac.current {
        let dir = lampac_version_dir(&ver)?;
        if dir.is_dir() {
            sync_active_lampac_links(&dir)?;
        }
    }
    Ok(())
}

// хелперы симлинков (symlink на Unix, junction на Windows)

/// создает симлинк на папку, заменяя существующий симлинк; обычную папку не трогает и возвращает ошибку
pub fn link_dir(real_target: &Path, link_path: &Path) -> Result<(), String> {
    std::fs::create_dir_all(real_target).map_err(|e| e.to_string())?;

    match std::fs::symlink_metadata(link_path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            remove_dir_link(link_path)?;
        }
        Ok(_) => {
            return Err(i18n::tf(
                "backend.runtime.err_path_exists_not_symlink",
                &[
                    ("path", &link_path.display()),
                    ("target", &real_target.display()),
                ],
            ));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }

    create_dir_link(real_target, link_path)
}

/// удаляет ссылку, только если путь является симлинком или junction
pub fn unlink_if_symlink(link_path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(link_path) {
        Ok(meta) if meta.file_type().is_symlink() => remove_dir_link(link_path),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

// создает обычный symlink на Unix
#[cfg(unix)]
fn create_dir_link(real_target: &Path, link_path: &Path) -> Result<(), String> {
    std::os::unix::fs::symlink(real_target, link_path).map_err(|e| {
        i18n::tf(
            "backend.runtime.err_symlink_create",
            &[("path", &link_path.display()), ("err", &e)],
        )
    })
}

// удаляет symlink на Unix
#[cfg(unix)]
fn remove_dir_link(link_path: &Path) -> Result<(), String> {
    std::fs::remove_file(link_path).map_err(|e| {
        i18n::tf(
            "backend.runtime.err_symlink_remove",
            &[("path", &link_path.display()), ("err", &e)],
        )
    })
}

// создает junction через mklink /J без окна консоли
#[cfg(windows)]
fn create_dir_link(real_target: &Path, link_path: &Path) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    let status = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link_path)
        .arg(real_target)
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map_err(|e| i18n::tf("backend.runtime.err_mklink_spawn", &[("err", &e)]))?;

    if !status.success() {
        return Err(i18n::tf(
            "backend.runtime.err_mklink_failed",
            &[("path", &link_path.display())],
        ));
    }
    Ok(())
}

// удаляет junction на Windows через remove_dir, не затрагивая целевую папку
#[cfg(windows)]
fn remove_dir_link(link_path: &Path) -> Result<(), String> {
    std::fs::remove_dir(link_path).map_err(|e| {
        i18n::tf(
            "backend.runtime.err_junction_remove",
            &[("path", &link_path.display()), ("err", &e)],
        )
    })
}
