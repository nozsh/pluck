// жизненный цикл дочернего процесса Lampac: запуск на выбранных версиях .NET и Lampac,
// синхронизация конфигов и симлинков, чтение stdout/stderr, health-check и корректная остановка

use serde::Serialize;
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;
use tauri::{Emitter, Manager};

use crate::{i18n, runtime, tmdb};

// столько последних строк лога держим в памяти для get_server_logs
const MAX_BUFFERED_LOGS: usize = 200;

/// фаза процесса Lampac, которую frontend получает через get_runtime_status и событие server-status
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ServerPhase {
    Stopped,
    Starting,
    Running,
}

// запущенный процесс вместе с признаком готовности и Windows Job Object для гарантированного завершения
struct RunningProcess {
    child: Child,
    ready: bool,
    #[cfg(windows)]
    _job: Option<WinJob>,
}

#[derive(Default)]
struct ServerInner {
    running: Option<RunningProcess>,
    logs: VecDeque<String>,
}

/// общее состояние сервера: процесс Lampac, буфер логов и мьютекс доступа
#[derive(Default)]
pub struct LampacState {
    inner: Mutex<ServerInner>,
}

impl LampacState {
    /// возвращает текущую фазу сервера, попутно очищая завершившийся процесс
    pub fn phase(&self) -> ServerPhase {
        let Ok(mut inner) = self.inner.lock() else {
            return ServerPhase::Stopped;
        };
        match inner.running {
            Some(ref mut proc) => match proc.child.try_wait() {
                Ok(None) => {
                    if proc.ready {
                        ServerPhase::Running
                    } else {
                        ServerPhase::Starting
                    }
                }
                _ => {
                    inner.running = None;
                    ServerPhase::Stopped
                }
            },
            None => ServerPhase::Stopped,
        }
    }

    /// проверяет, что Lampac запущен или находится в процессе старта
    pub fn is_active(&self) -> bool {
        self.phase() != ServerPhase::Stopped
    }

    /// копия буфера последних логов для get_server_logs
    pub fn recent_logs(&self) -> Vec<String> {
        let Ok(inner) = self.inner.lock() else {
            return Vec::new();
        };
        inner.logs.iter().cloned().collect()
    }

    // добавляет строку в кольцевой буфер и шлет ее фронтенду событием lampac-log (store.js)
    fn push_log(&self, app: &tauri::AppHandle, line: String) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.logs.push_back(line.clone());
            while inner.logs.len() > MAX_BUFFERED_LOGS {
                inner.logs.pop_front();
            }
        }
        let _ = app.emit("lampac-log", line);
    }

    // проверяет, что процесс с данным pid все еще жив и принадлежит текущей сессии
    fn is_same_pid_alive(&self, pid: u32) -> bool {
        let Ok(mut inner) = self.inner.lock() else {
            return false;
        };
        match inner.running {
            Some(ref mut proc) if proc.child.id() == pid => {
                matches!(proc.child.try_wait(), Ok(None))
            }
            _ => false,
        }
    }

    // переводит процесс в состояние Running после успешного health-check
    fn mark_ready(&self, pid: u32) -> bool {
        let Ok(mut inner) = self.inner.lock() else {
            return false;
        };
        if let Some(ref mut proc) = inner.running {
            if proc.child.id() == pid && !proc.ready {
                proc.ready = true;
                return true;
            }
        }
        false
    }

    // сбрасывает состояние, только если завершился тот же процесс, что был запущен
    fn clear_if_same_pid(&self, pid: u32) -> bool {
        let Ok(mut inner) = self.inner.lock() else {
            return false;
        };
        if inner.running.as_ref().is_some_and(|p| p.child.id() == pid) {
            inner.running = None;
            return true;
        }
        false
    }

    /// готовит конфиги и запускает Lampac на выбранных версиях .NET и Lampac; возвращает сообщение для UI
    pub fn start(&self, app: tauri::AppHandle) -> Result<String, String> {
        let mut inner = self.inner.lock().map_err(|e| e.to_string())?;

        if let Some(ref mut existing) = inner.running {
            match existing.child.try_wait() {
                Ok(None) => return Err(i18n::t("backend.server.err_already_running")),
                _ => inner.running = None,
            }
        }

        let state = runtime::load_state()?;
        let dotnet_ver = state
            .dotnet
            .current
            .ok_or_else(|| i18n::t("backend.server.err_dotnet_not_installed"))?;
        let lampac_ver = state
            .lampac
            .current
            .ok_or_else(|| i18n::t("backend.server.err_lampac_not_installed"))?;

        let dotnet_dir = runtime::dotnet_version_dir(&dotnet_ver)?;
        let dotnet_bin = runtime::dotnet_bin_in(&dotnet_dir);
        if !dotnet_bin.is_file() {
            return Err(i18n::tf(
                "backend.server.err_dotnet_missing",
                &[("path", &dotnet_bin.display())],
            ));
        }

        let lampac_dir = runtime::lampac_version_dir(&lampac_ver)?;
        if !lampac_dir.join("Core.dll").is_file() {
            return Err(i18n::tf(
                "backend.server.err_core_dll_missing",
                &[("path", &lampac_dir.display())],
            ));
        }

        prepare_config(&lampac_dir)?;

        let mut cmd = Command::new(&dotnet_bin);
        // запускаем Core.dll из папки версии и пробрасываем DOTNET_ROOT на локальный рантайм
        cmd.arg("Core.dll")
            .current_dir(&lampac_dir)
            .env("DOTNET_ROOT", &dotnet_dir)
            .env("DOTNET_CLI_TELEMETRY_OPTOUT", "1")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x08000000;
            // на Windows скрываем консольное окно дочернего процесса
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::CommandExt;
            let parent_pid = unsafe { libc::getpid() };
            unsafe {
                // на Linux Lampac получает SIGTERM при аварийном завершении Pluck
                cmd.pre_exec(move || {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() != parent_pid {
                        libc::raise(libc::SIGTERM);
                    }
                    Ok(())
                });
            }
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| i18n::tf("backend.server.err_dotnet_spawn", &[("err", &e)]))?;

        // на Windows добавляем процесс в Job Object, чтобы Lampac умер вместе с приложением
        #[cfg(windows)]
        let (job, job_warn) = match WinJob::attach(&child) {
            Ok(job) => (Some(job), None),
            Err(e) => (None, Some(e)),
        };

        let pid = child.id();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        inner.running = Some(RunningProcess {
            child,
            ready: false,
            #[cfg(windows)]
            _job: job,
        });
        drop(inner);

        #[cfg(windows)]
        if let Some(warn) = job_warn {
            self.push_log(&app, i18n::tf("backend.server.log_job_warn", &[("warn", &warn)]));
        }

        // сообщаем фронтенду о старте до запуска health-check
        let _ = app.emit("server-status", ServerPhase::Starting);

        // stdout процесса пишем в буфер логов с префиксом [out]
        if let Some(stdout) = stdout {
            let app_out = app.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    app_out
                        .state::<LampacState>()
                        .push_log(&app_out, format!("[out] {line}"));
                }
            });
        }

        // stderr пишем с префиксом [err]; после закрытия потока проверяем, не завершился ли процесс
        if let Some(stderr) = stderr {
            let app_err = app.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    app_err
                        .state::<LampacState>()
                        .push_log(&app_err, format!("[err] {line}"));
                }
                std::thread::sleep(Duration::from_millis(50));
                if app_err.state::<LampacState>().clear_if_same_pid(pid) {
                    let _ = app_err.emit("server-status", ServerPhase::Stopped);
                }
            });
        }

        let app_health = app.clone();
        tauri::async_runtime::spawn(async move {
            let base_url = tmdb::lampac_base_url();
            let client = tmdb::build_probe_client();

            // опрашиваем /version?type=hash до 60 раз по 250 мс; при успехе переводим сервер в Running
            for _ in 0..60 {
                let state = app_health.state::<LampacState>();
                if !state.is_same_pid_alive(pid) {
                    return;
                }

                match tmdb::probe_once(&client, &base_url).await {
                    Ok(_) => {
                        if state.mark_ready(pid) {
                            state.push_log(
                                &app_health,
                                i18n::tf(
                                    "backend.server.log_ready",
                                    &[("base_url", &base_url)],
                                ),
                            );
                            let _ = app_health.emit("server-status", ServerPhase::Running);
                        }
                        return;
                    }
                    Err(e) if e.is_connect() || e.is_timeout() => {
                        tokio::time::sleep(Duration::from_millis(250)).await;
                    }
                    Err(e) => {
                        state.push_log(
                            &app_health,
                            i18n::tf(
                                "backend.server.log_health_error",
                                &[("err", &tmdb::format_err(&e))],
                            ),
                        );
                        return;
                    }
                }
            }

            app_health.state::<LampacState>().push_log(
                &app_health,
                i18n::tf("backend.server.log_timeout", &[("base_url", &base_url)]),
            );
        });

        Ok(i18n::tf(
            "backend.server.status_starting",
            &[
                ("lampac", &lampac_ver),
                ("dotnet", &dotnet_ver),
                ("pid", &pid),
            ],
        ))
    }

    /// завершает процесс Lampac и уведомляет фронтенд событием server-status; None используется при выходе приложения
    pub fn stop(&self, app: Option<&tauri::AppHandle>) -> Result<String, String> {
        let taken = {
            let mut inner = self.inner.lock().map_err(|e| e.to_string())?;
            inner.running.take()
        };

        if let Some(mut proc) = taken {
            let _ = proc.child.kill();
            let _ = proc.child.wait();
            if let Some(app) = app {
                let _ = app.emit("server-status", ServerPhase::Stopped);
            }
            Ok(i18n::t("backend.server.status_stopped"))
        } else {
            Ok(i18n::t("backend.server.status_not_running"))
        }
    }
}

// синхронизирует симлинки data/cache и data/database, создает passwd и копирует init.conf в папку версии Lampac
fn prepare_config(lampac_dir: &Path) -> Result<(), String> {
    let cfg_dir = runtime::config_dir()?;
    let data_dir = runtime::data_dir()?;
    std::fs::create_dir_all(&cfg_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&data_dir).map_err(|e| e.to_string())?;

    runtime::sync_active_lampac_links(lampac_dir)?;

    let user_init = crate::config::ensure_user_init_conf()?;

    let user_passwd = cfg_dir.join("passwd");
    if !user_passwd.is_file() {
        std::fs::write(&user_passwd, "localhost").map_err(|e| e.to_string())?;
    }

    if user_init.is_file() {
        std::fs::copy(&user_init, lampac_dir.join("init.conf")).map_err(|e| e.to_string())?;
    }
    std::fs::copy(&user_passwd, lampac_dir.join("passwd")).map_err(|e| e.to_string())?;

    Ok(())
}

// Win32 Job Object с флагом KILL_ON_JOB_CLOSE: закрытие дескриптора завершает дочерний процесс
#[cfg(windows)]
struct WinJob(windows_sys::Win32::Foundation::HANDLE);

#[cfg(windows)]
unsafe impl Send for WinJob {}

#[cfg(windows)]
impl WinJob {
    // создает Job Object с убийством при закрытии и назначает ему дочерний процесс
    fn attach(child: &Child) -> Result<Self, String> {
        use std::ffi::c_void;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        };

        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return Err(format!(
                    "CreateJobObjectW: {}",
                    std::io::Error::last_os_error()
                ));
            }

            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;

            let ok_set = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok_set == 0 {
                let err = std::io::Error::last_os_error();
                CloseHandle(job);
                return Err(format!("SetInformationJobObject: {err}"));
            }

            let ok_assign = AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE);
            if ok_assign == 0 {
                let err = std::io::Error::last_os_error();
                CloseHandle(job);
                return Err(format!("AssignProcessToJobObject: {err}"));
            }

            Ok(Self(job))
        }
    }
}

#[cfg(windows)]
impl Drop for WinJob {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}
