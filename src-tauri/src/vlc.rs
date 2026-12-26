// интеграция с внешним VLC: поиск бинарника в системе (Linux/Windows), запуск с HTTP-интерфейсом
// на случайном локальном порту, отслеживание прогресса и корректное завершение сессии;
// команды vlc_info, open_in_vlc и close_vlc_session вызываются из vlc-bridge.js

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::TcpListener;
#[cfg(target_os = "windows")]
use std::path::Path;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

use crate::i18n;

// счетчик сессий и реестр активных сессий для close_vlc_session
static SESSION_SEQ: AtomicU64 = AtomicU64::new(1);
static ACTIVE_SESSIONS: OnceLock<Mutex<HashMap<u64, SessionControl>>> = OnceLock::new();

// флаги отмены и завершения фоновой задачи сессии VLC плюс данные для HTTP-управления
struct SessionControl {
    cancel: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    stream_url: String,
    headers: HashMap<String, String>,
    status_url: String,
    password: String,
}

// при удалении помечает сессию завершенной и убирает ее из реестра
struct SessionGuard {
    session_id: u64,
    done: Arc<AtomicBool>,
}

impl Drop for SessionGuard {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
        if let Ok(mut map) = active_sessions().lock() {
            map.remove(&self.session_id);
        }
    }
}

// ленивая инициализация реестра активных сессий
fn active_sessions() -> &'static Mutex<HashMap<u64, SessionControl>> {
    ACTIVE_SESSIONS.get_or_init(|| Mutex::new(HashMap::new()))
}

// создает управляющие флаги новой сессии и кладет их в реестр вместе с параметрами HTTP-интерфейса
fn register_session(
    session_id: u64,
    stream_url: String,
    headers: HashMap<String, String>,
    status_url: String,
    password: String,
) -> (Arc<AtomicBool>, Arc<AtomicBool>) {
    let cancel = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    if let Ok(mut map) = active_sessions().lock() {
        map.insert(
            session_id,
            SessionControl {
                cancel: cancel.clone(),
                done: done.clone(),
                stream_url,
                headers,
                status_url,
                password,
            },
        );
    }
    (cancel, done)
}

// ждет заданное время короткими шагами и досрочно выходит, если сессию отменили
async fn sleep_or_cancel(total: Duration, cancel: &AtomicBool) -> bool {
    let step = Duration::from_millis(50);
    let mut elapsed = Duration::ZERO;
    while elapsed < total {
        if cancel.load(Ordering::Relaxed) {
            return true;
        }
        let chunk = step.min(total - elapsed);
        tokio::time::sleep(chunk).await;
        elapsed += chunk;
    }
    cancel.load(Ordering::Relaxed)
}

// просит VLC остановиться через HTTP, при Flatpak дополнительно убивает контейнер и завершает процесс
async fn stop_vlc_process(
    child: &mut std::process::Child,
    client: &reqwest::Client,
    status_url: &str,
    password: &str,
    is_flatpak: bool,
) {
    let stop_url = format!("{status_url}?command=pl_stop");
    let _ = client
        .get(&stop_url)
        .basic_auth("", Some(password))
        .timeout(Duration::from_millis(300))
        .send()
        .await;

    #[cfg(target_os = "linux")]
    if is_flatpak {
        // flatpak-запуск может не завершиться от child.kill, поэтому зовем flatpak kill
        let _ = Command::new("flatpak")
            .args(["kill", "org.videolan.VLC"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(target_os = "linux"))]
    let _ = is_flatpak;

    let _ = child.kill();
    let _ = child.wait();
}

// способ запуска VLC: обычный бинарник или flatpak run
#[derive(Debug, Clone)]
enum VlcCommand {
    Binary(PathBuf),
    #[cfg(target_os = "linux")]
    Flatpak,
}

// найденный VLC с путем для отображения и источником обнаружения
#[derive(Debug, Clone)]
struct VlcCandidate {
    cmd: VlcCommand,
    display_path: String,
    source: &'static str,
}

/// информация о наличии VLC для vlc_info (vlc-bridge.js)
#[derive(Debug, Clone, Serialize)]
pub struct VlcInfo {
    pub available: bool,
    pub path: Option<String>,
    pub source: Option<String>,
}

/// запрос open_in_vlc от vlc-bridge.js: URL, метаданные и параметры запуска
#[derive(Debug, Clone, Deserialize)]
pub struct VlcOpenRequest {
    pub url: String,
    pub title: Option<String>,
    // стартовая позиция в секундах
    pub start_time: Option<f64>,
    // URL внешних субтитров (VTT/SRT/ASS)
    pub subtitles: Option<Vec<String>>,
    pub referer: Option<String>,
    pub user_agent: Option<String>,
    // необязательный ручной путь к vlc или vlc.exe
    pub custom_path: Option<String>,
    // ограничение максимальной высоты для HLS (None = максимум)
    pub max_height: Option<u32>,
}

/// результат запуска VLC: id сессии и путь к запущенному VLC
#[derive(Debug, Clone, Serialize)]
pub struct VlcLaunchResult {
    pub session_id: u64,
    pub vlc_path: String,
}

/// событие прогресса vlc:progress, которое слушает vlc-bridge.js
#[derive(Debug, Clone, Serialize)]
pub struct VlcProgressEvent {
    pub session_id: u64,
    pub time: f64,
    pub duration: f64,
    pub state: String,
    pub finished: bool,
}

/// событие завершения vlc:exit для vlc-bridge.js
#[derive(Debug, Clone, Serialize)]
pub struct VlcExitEvent {
    pub session_id: u64,
    pub time: f64,
    pub duration: f64,
    pub finished: bool,
}

/// данные активной VLC-сессии для запуска распознавания Shazam из фронтенда
#[derive(Debug, Clone, Serialize)]
pub struct VlcShazamContext {
    pub stream_url: String,
    pub headers: HashMap<String, String>,
    pub time: f64,
}

// ищет исполняемый файл в директориях PATH
fn find_in_path(bin_name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(bin_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

// на Linux ищем VLC в PATH, стандартных каталогах, snap и flatpak
#[cfg(target_os = "linux")]
fn find_vlc() -> Option<VlcCandidate> {
    if let Some(p) = find_in_path("vlc") {
        return Some(VlcCandidate {
            display_path: p.display().to_string(),
            cmd: VlcCommand::Binary(p),
            source: "PATH",
        });
    }

    for (raw, source) in [
        ("/usr/bin/vlc", "system"),
        ("/usr/local/bin/vlc", "system"),
        ("/snap/bin/vlc", "snap"),
    ] {
        let p = PathBuf::from(raw);
        if p.is_file() {
            return Some(VlcCandidate {
                display_path: raw.to_string(),
                cmd: VlcCommand::Binary(p),
                source,
            });
        }
    }

    // flatpak считаем доступным, только если пакет org.videolan.VLC реально установлен
    if find_in_path("flatpak").is_some() {
        let ok = Command::new("flatpak")
            .args(["info", "org.videolan.VLC"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if ok {
            return Some(VlcCandidate {
                cmd: VlcCommand::Flatpak,
                display_path: "flatpak run org.videolan.VLC".to_string(),
                source: "flatpak",
            });
        }
    }

    None
}

// проверяет, что путь указывает на существующий vlc.exe (без учета регистра)
#[cfg(target_os = "windows")]
fn is_vlc_exe(path: &Path) -> bool {
    path.is_file()
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("vlc.exe"))
}

// вытаскивает путь к vlc.exe из командной строки реестра, включая вариант в кавычках
#[cfg(target_os = "windows")]
fn extract_vlc_exe_from_command(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let candidate_str = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        let lower = trimmed.to_ascii_lowercase();
        if let Some(idx) = lower.find(".exe") {
            &trimmed[..idx + 4]
        } else {
            trimmed.split_whitespace().next().unwrap_or("")
        }
    };

    let path = PathBuf::from(candidate_str.trim());
    is_vlc_exe(&path).then_some(path)
}

// на Windows ищем vlc.exe в PATH, реестре, ассоциациях файлов и стандартных папках установки
#[cfg(target_os = "windows")]
fn find_vlc() -> Option<VlcCandidate> {
    use winreg::RegKey;
    use winreg::enums::*;

    let make = |p: PathBuf, source: &'static str| VlcCandidate {
        display_path: p.display().to_string(),
        cmd: VlcCommand::Binary(p),
        source,
    };

    if let Some(p) = find_in_path("vlc.exe") {
        return Some(make(p, "PATH"));
    }

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let hkcr = RegKey::predef(HKEY_CLASSES_ROOT);

    // ключи VideoLAN хранят InstallDir или путь в значении по умолчанию
    for subkey in [
        r"SOFTWARE\VideoLAN\VLC",
        r"SOFTWARE\WOW6432Node\VideoLAN\VLC",
    ] {
        if let Ok(key) = hklm.open_subkey(subkey) {
            if let Ok(dir) = key.get_value::<String, _>("InstallDir") {
                let p = PathBuf::from(dir).join("vlc.exe");
                if is_vlc_exe(&p) {
                    return Some(make(p, "registry:VideoLAN"));
                }
            }
            if let Ok(exe) = key.get_value::<String, _>("") {
                let p = PathBuf::from(exe.trim_matches('"'));
                if is_vlc_exe(&p) {
                    return Some(make(p, "registry:VideoLAN"));
                }
            }
        }
    }

    // App Paths и обработчик открытия из Classes\Applications
    for root in [&hklm, &hkcu] {
        if let Ok(key) =
            root.open_subkey(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\vlc.exe")
        {
            if let Ok(exe) = key.get_value::<String, _>("") {
                let p = PathBuf::from(exe.trim_matches('"'));
                if is_vlc_exe(&p) {
                    return Some(make(p, "registry:AppPaths"));
                }
            }
        }
    }

    if let Ok(key) = hkcu.open_subkey(r"Software\Classes\Applications\vlc.exe\shell\open\command") {
        if let Ok(cmd) = key.get_value::<String, _>("") {
            if let Some(p) = extract_vlc_exe_from_command(&cmd) {
                return Some(make(p, "registry:Applications"));
            }
        }
    }

    // ассоциации расширений видео с VLC
    for subkey in [
        r"Applications\vlc.exe\shell\open\command",
        r"VLC.mkv\shell\open\command",
        r"VLC.mp4\shell\open\command",
        r"VLC.ts\shell\open\command",
    ] {
        if let Ok(key) = hkcr.open_subkey(subkey) {
            if let Ok(cmd) = key.get_value::<String, _>("") {
                if let Some(p) = extract_vlc_exe_from_command(&cmd) {
                    return Some(make(p, "registry:VLCAssoc"));
                }
            }
        }
    }

    // если пользователь назначил VLC программой по умолчанию для .mkv/.mp4/.ts
    for ext in [".mkv", ".mp4", ".ts"] {
        let choice_path = format!(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{ext}\UserChoice"
        );
        if let Ok(choice_key) = hkcu.open_subkey(&choice_path) {
            if let Ok(prog_id) = choice_key.get_value::<String, _>("ProgId") {
                let cmd_path = format!(r"{prog_id}\shell\open\command");
                if let Ok(cmd_key) = hkcr.open_subkey(&cmd_path) {
                    if let Ok(cmd) = cmd_key.get_value::<String, _>("") {
                        if let Some(p) = extract_vlc_exe_from_command(&cmd) {
                            return Some(make(p, "registry:UserChoice"));
                        }
                    }
                }
            }
        }
    }

    // в конце проверяем типовые папки установки в ProgramFiles и LOCALAPPDATA
    for env_var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Ok(base) = std::env::var(env_var) {
            let p = PathBuf::from(base)
                .join("VideoLAN")
                .join("VLC")
                .join("vlc.exe");
            if is_vlc_exe(&p) {
                return Some(make(p, "ProgramFiles"));
            }
        }
    }

    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local)
            .join("Programs")
            .join("VideoLAN")
            .join("VLC")
            .join("vlc.exe");
        if is_vlc_exe(&p) {
            return Some(make(p, "LocalAppData"));
        }
    }

    None
}

// на неподдерживаемых платформах внешний VLC не ищем
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn find_vlc() -> Option<VlcCandidate> {
    None
}

// выбирает VLC по ручному пути из настроек или ищет автоматически; возвращает понятную ошибку
fn resolve_vlc(custom_path: Option<&str>) -> Result<VlcCandidate, String> {
    if let Some(raw) = custom_path.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(raw);
        if p.is_file() {
            return Ok(VlcCandidate {
                display_path: p.display().to_string(),
                cmd: VlcCommand::Binary(p),
                source: "custom",
            });
        }
        return Err(i18n::tf(
            "backend.vlc.err_custom_path_missing",
            &[("path", &raw)],
        ));
    }

    find_vlc().ok_or_else(|| i18n::t("backend.vlc.err_not_found"))
}

// подбирает свободный локальный порт: биндит 127.0.0.1:0 и сразу освобождает
fn pick_free_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| i18n::tf("backend.vlc.err_pick_free_port", &[("err", &e)]))?;
    let port = listener
        .local_addr()
        .map_err(|e| i18n::tf("backend.vlc.err_get_port", &[("err", &e)]))?
        .port();
    drop(listener);
    Ok(port)
}

// генерирует случайный пароль для HTTP-интерфейса VLC из pid, id сессии и времени
fn generate_http_password(session_id: u64) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    format!("p{pid:x}s{session_id:x}t{nanos:x}")
}

// создает команду запуска VLC для найденного способа (бинарник или flatpak)
fn build_command(candidate: &VlcCandidate) -> Command {
    match &candidate.cmd {
        VlcCommand::Binary(path) => Command::new(path),
        #[cfg(target_os = "linux")]
        VlcCommand::Flatpak => {
            let mut cmd = Command::new("flatpak");
            cmd.args(["run", "org.videolan.VLC"]);
            cmd
        }
    }
}

/// проверяет доступность VLC и возвращает путь и источник для vlc-bridge.js
#[tauri::command]
pub fn vlc_info(custom_path: Option<String>) -> VlcInfo {
    match resolve_vlc(custom_path.as_deref()) {
        Ok(found) => VlcInfo {
            available: true,
            path: Some(found.display_path),
            source: Some(found.source.to_string()),
        },
        Err(_) => VlcInfo {
            available: false,
            path: None,
            source: None,
        },
    }
}

/// отменяет активную сессию VLC и ждет ее завершения до 1.5 секунд (vlc-bridge.js)
#[tauri::command]
pub async fn close_vlc_session(session_id: u64) -> bool {
    let ctrl = active_sessions()
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&session_id));

    let Some(ctrl) = ctrl else {
        return false;
    };

    // ставим флаг отмены и ждем, пока фоновая задача завершит процесс VLC и снимет сессию
    ctrl.cancel.store(true, Ordering::Relaxed);

    for _ in 0..50 {
        if ctrl.done.load(Ordering::Relaxed) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }

    true
}

/// запускает VLC на потоке с локальным HTTP-интерфейсом и фоновым опросом прогресса для vlc-bridge.js
#[tauri::command]
pub fn open_in_vlc(app: AppHandle, req: VlcOpenRequest) -> Result<VlcLaunchResult, String> {
    let url = req.url.trim();
    if url.is_empty() {
        return Err(i18n::t("backend.vlc.err_empty_stream_url"));
    }

    let candidate = resolve_vlc(req.custom_path.as_deref())?;
    let session_id = SESSION_SEQ.fetch_add(1, Ordering::Relaxed);
    let port = pick_free_port()?;
    let password = generate_http_password(session_id);

    let start_time = req
        .start_time
        .filter(|t| t.is_finite() && *t > 1.0)
        .unwrap_or(0.0);

    let mut cmd = build_command(&candidate);
    // служебный HTTP-интерфейс VLC слушает только localhost на случайном порту со своим паролем
    cmd.arg("--no-one-instance")
        .arg("--adaptive-logic=highest")
        .arg("--extraintf=http")
        .arg("--http-host=127.0.0.1")
        .arg(format!("--http-port={port}"))
        .arg(format!("--http-password={password}"));

    if let Some(max_h) = req.max_height.filter(|h| *h > 0) {
        cmd.arg(format!("--adaptive-maxheight={max_h}"));
    }

    if let Some(title) = req
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cmd.arg(format!("--meta-title={title}"));
    }

    // перемотка задается аргументом запуска; для HLS ниже дополнительно пробуем seek через HTTP
    if start_time >= 1.0 {
        cmd.arg(format!("--start-time={}", start_time.floor() as u64));
    }

    // внешние субтитры VLC принимает списком через разделитель #
    if let Some(subs) = req.subtitles.as_ref() {
        let joined: Vec<&str> = subs
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if !joined.is_empty() {
            cmd.arg(format!("--input-slave={}", joined.join("#")));
        }
    }

    if let Some(referer) = req
        .referer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cmd.arg(format!("--http-referrer={referer}"));
    }

    if let Some(ua) = req
        .user_agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cmd.arg(format!("--http-user-agent={ua}"));
    }

    cmd.arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    let mut child = cmd.spawn().map_err(|e| {
        i18n::tf(
            "backend.vlc.err_spawn",
            &[("path", &candidate.display_path), ("err", &e)],
        )
    })?;

    let vlc_path = candidate.display_path.clone();
    #[cfg(target_os = "linux")]
    let is_flatpak = matches!(candidate.cmd, VlcCommand::Flatpak);
    #[cfg(not(target_os = "linux"))]
    let is_flatpak = false;

    let status_url = format!("http://127.0.0.1:{port}/requests/status.json");
    let mut vlc_headers = HashMap::new();
    if let Some(referer) = req
        .referer
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        vlc_headers.insert("Referer".to_string(), referer.to_string());
    }
    if let Some(ua) = req
        .user_agent
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        vlc_headers.insert("User-Agent".to_string(), ua.to_string());
    }

    let (cancel, done) = register_session(
        session_id,
        url.to_string(),
        vlc_headers,
        status_url.clone(),
        password.clone(),
    );

    tauri::async_runtime::spawn(async move {
        let _guard = SessionGuard { session_id, done };

        let client = match reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .no_proxy()
            .build()
        {
            Ok(c) => c,
            Err(_) => return,
        };

        // для HLS при старте дальше 10 секунд VLC иногда игнорирует --start-time, поэтому перематываем через HTTP
        let mut need_hls_seek = start_time >= 10.0;
        let mut last_time = 0.0_f64;
        let mut last_duration = 0.0_f64;
        let mut last_emitted_time = -1.0_f64;
        let mut last_state = String::new();
        let mut was_playing = false;
        let mut finished = false;

        // HTTP-интерфейс VLC стартует не мгновенно, поэтому даем ему короткую паузу
        if sleep_or_cancel(Duration::from_millis(800), &cancel).await {
            stop_vlc_process(&mut child, &client, &status_url, &password, is_flatpak).await;
            return;
        }

        loop {
            if cancel.load(Ordering::Relaxed) {
                stop_vlc_process(&mut child, &client, &status_url, &password, is_flatpak).await;
                break;
            }

            match child.try_wait() {
                Ok(Some(_)) | Err(_) => {
                    let _ = app.emit(
                        "vlc:exit",
                        VlcExitEvent {
                            session_id,
                            time: last_time,
                            duration: last_duration,
                            finished,
                        },
                    );
                    break;
                }
                Ok(None) => {}
            }

            if let Ok(resp) = client
                .get(&status_url)
                .basic_auth("", Some(&password))
                .send()
                .await
            {
                if cancel.load(Ordering::Relaxed) {
                    stop_vlc_process(&mut child, &client, &status_url, &password, is_flatpak).await;
                    break;
                }

                if let Ok(text) = resp.text().await {
                    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
                        let state = json
                            .get("state")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let length = json.get("length").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        let raw_time = json.get("time").and_then(|v| v.as_f64()).unwrap_or(-1.0);
                        let position = json.get("position").and_then(|v| v.as_f64()).unwrap_or(0.0);

                        let time = if raw_time >= 0.0 {
                            raw_time
                        } else if length > 0.0 && position > 0.0 {
                            position * length
                        } else {
                            0.0
                        };

                        if need_hls_seek && state == "playing" && (length > 0.0 || time >= 0.0) {
                            need_hls_seek = false;
                            if time < 10.0 && (start_time - time).abs() > 8.0 {
                                let seek_url = format!(
                                    "{status_url}?command=seek&val={}",
                                    start_time.floor() as u64
                                );
                                let _ = client
                                    .get(&seek_url)
                                    .basic_auth("", Some(&password))
                                    .send()
                                    .await;
                                if sleep_or_cancel(Duration::from_millis(1200), &cancel).await {
                                    stop_vlc_process(
                                        &mut child,
                                        &client,
                                        &status_url,
                                        &password,
                                        is_flatpak,
                                    )
                                    .await;
                                    break;
                                }
                                continue;
                            }
                        }

                        if state == "playing" {
                            was_playing = true;
                        }

                        if length > 0.0 && time >= 0.0 {
                            last_time = time;
                            last_duration = length;

                            // порог 90 процентов или 15 секунд до конца считаем завершением просмотра
                            if time >= length * 0.90 || (length - time) <= 15.0 {
                                finished = true;
                            }

                            let time_changed = (time - last_emitted_time).abs() >= 1.5;
                            let state_changed = state != last_state;

                            // шлем vlc:progress при смене позиции на 1.5 секунды или смене состояния
                            if time_changed || state_changed {
                                last_emitted_time = time;
                                last_state = state.clone();
                                let _ = app.emit(
                                    "vlc:progress",
                                    VlcProgressEvent {
                                        session_id,
                                        time,
                                        duration: length,
                                        state,
                                        finished,
                                    },
                                );
                            }
                        } else if state == "stopped" && was_playing && last_duration > 0.0 {
                            if last_time >= last_duration * 0.85
                                || (last_duration - last_time) <= 20.0
                            {
                                finished = true;
                                last_time = last_duration;
                            }
                            if state != last_state {
                                last_state = state.clone();
                                let _ = app.emit(
                                    "vlc:progress",
                                    VlcProgressEvent {
                                        session_id,
                                        time: last_time,
                                        duration: last_duration,
                                        state,
                                        finished,
                                    },
                                );
                            }
                        }
                    }
                }
            }

            // опрашиваем status.json раз в 2 секунды, но прерываемся сразу при отмене сессии
            if sleep_or_cancel(Duration::from_secs(2), &cancel).await {
                stop_vlc_process(&mut child, &client, &status_url, &password, is_flatpak).await;
                break;
            }
        }
    });

    Ok(VlcLaunchResult {
        session_id,
        vlc_path,
    })
}

/// получает живой таймкод и URL активной сессии VLC и снимает ее с паузы перед захватом Shazam
#[tauri::command]
pub async fn vlc_prepare_shazam(session_id: u64) -> Result<VlcShazamContext, String> {
    let (stream_url, headers, status_url, password) = {
        let map = active_sessions()
            .lock()
            .map_err(|_| i18n::t("backend.vlc.err_session_not_found"))?;
        let ctrl = map
            .get(&session_id)
            .ok_or_else(|| i18n::t("backend.vlc.err_session_not_found"))?;
        (
            ctrl.stream_url.clone(),
            ctrl.headers.clone(),
            ctrl.status_url.clone(),
            ctrl.password.clone(),
        )
    };

    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(2))
        .build()
        .map_err(|e| i18n::tf("backend.vlc.err_http_query", &[("err", &e)]))?;

    let resp = client
        .get(&status_url)
        .basic_auth("", Some(&password))
        .send()
        .await
        .map_err(|e| i18n::tf("backend.vlc.err_http_query", &[("err", &e)]))?;

    let text = resp
        .text()
        .await
        .map_err(|e| i18n::tf("backend.vlc.err_http_query", &[("err", &e)]))?;
    let json: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| i18n::tf("backend.vlc.err_http_query", &[("err", &e)]))?;

    let state = json.get("state").and_then(|v| v.as_str()).unwrap_or("");
    let length = json.get("length").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let raw_time = json.get("time").and_then(|v| v.as_f64()).unwrap_or(-1.0);
    let position = json.get("position").and_then(|v| v.as_f64()).unwrap_or(0.0);

    let time = if raw_time >= 0.0 {
        raw_time
    } else if length > 0.0 && position > 0.0 {
        position * length
    } else {
        0.0
    };

    // если VLC стоит на паузе, снимаем паузу, чтобы аудио играло синхронно с захватом вперед
    if state == "paused" {
        let resume_url = format!("{status_url}?command=pl_pause");
        let _ = client
            .get(&resume_url)
            .basic_auth("", Some(&password))
            .send()
            .await;
    }

    Ok(VlcShazamContext {
        stream_url,
        headers,
        time,
    })
}
