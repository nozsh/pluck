// контроль единственного экземпляра Pluck: на Linux через Unix-сокет и flock во временной папке,
// на Windows через Named Pipe с передачей права фокуса через AllowSetForegroundWindow

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

const APP_ID: &str = "app.jk.pluck";
// ограничиваем размер входящего сообщения, чтобы сторонний локальный процесс не переполнил память
const MAX_MESSAGE_BYTES: usize = 64 * 1024;

// формат сообщения от второго экземпляра к первому; args заложены под будущие deep-links
#[derive(Debug, Serialize, Deserialize)]
struct InstanceMessage {
    args: Vec<String>,
}

/// результат попытки занять слот единственного экземпляра при старте приложения (lib.rs)
pub enum AcquireOutcome {
    /// текущий процесс стал основным и удерживает блокировку
    Primary(SingleInstanceState),
    /// сигнал активации передан уже запущенному экземпляру, текущий процесс должен завершиться
    Secondary,
}

/// состояние блокировки и фонового слушателя; хранится в managed state Tauri и освобождается при выходе или обновлении
pub struct SingleInstanceState {
    inner: Mutex<PlatformState>,
}

impl SingleInstanceState {
    /// проверяет наличие запущенной копии; при наличии пересылает ей аргументы запуска и возвращает Secondary
    pub fn acquire() -> AcquireOutcome {
        acquire_with_id(APP_ID, collect_cli_args())
    }

    /// запускает фоновый поток приема сигналов от повторных запусков и вызывает on_activate с их аргументами
    pub fn start_listener<F>(&self, on_activate: F)
    where
        F: Fn(Vec<String>) + Send + 'static,
    {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        guard.start_listener(on_activate);
    }

    /// останавливает слушатель и освобождает сокет/pipe; вызывается в RunEvent::Exit и перед updater::spawn_restarted
    pub fn release(&self) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        guard.release();
    }
}

impl Drop for SingleInstanceState {
    fn drop(&mut self) {
        self.release();
    }
}

// собирает аргументы командной строки без пути к бинарнику, безопасно преобразуя не-UTF-8 пути
fn collect_cli_args() -> Vec<String> {
    std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect()
}

// разбирает первую строку JSON-сообщения от повторного запуска
fn parse_message(raw: &[u8]) -> Option<InstanceMessage> {
    let text = std::str::from_utf8(raw).ok()?;
    let line = text.lines().next()?.trim();
    if line.is_empty() {
        return None;
    }
    serde_json::from_str(line).ok()
}

// сериализует аргументы в однострочный JSON с переводом строки как маркером конца сообщения
fn encode_message(args: Vec<String>) -> Vec<u8> {
    let mut payload = serde_json::to_vec(&InstanceMessage { args }).unwrap_or_default();
    payload.push(b'\n');
    payload
}

#[cfg(target_os = "linux")]
use platform_linux::{PlatformState, acquire_with_id};

#[cfg(target_os = "windows")]
use platform_windows::{PlatformState, acquire_with_id};

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
use platform_stub::{PlatformState, acquire_with_id};

#[cfg(target_os = "linux")]
mod platform_linux {
    use super::*;
    use std::fs::{self, File, OpenOptions};
    use std::io::{Read, Write};
    use std::net::Shutdown;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    // лимит sun_path в Linux составляет 108 байт; берем запас под суффикс и нулевой байт
    const MAX_UNIX_SOCK_PATH: usize = 100;

    pub(super) enum PlatformState {
        Pending {
            listener: UnixListener,
            sock_path: PathBuf,
            lock_path: PathBuf,
            _lock_file: File,
        },
        Running {
            shutdown: Arc<AtomicBool>,
            join_handle: JoinHandle<()>,
            sock_path: PathBuf,
            lock_path: PathBuf,
            _lock_file: File,
        },
        Empty,
    }

    impl PlatformState {
        pub(super) fn start_listener<F>(&mut self, on_activate: F)
        where
            F: Fn(Vec<String>) + Send + 'static,
        {
            let prev = std::mem::replace(self, PlatformState::Empty);
            let PlatformState::Pending {
                listener,
                sock_path,
                lock_path,
                _lock_file,
            } = prev
            else {
                *self = prev;
                return;
            };

            let shutdown = Arc::new(AtomicBool::new(false));
            let shutdown_flag = Arc::clone(&shutdown);

            let join_handle = std::thread::spawn(move || {
                loop {
                    if shutdown_flag.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok((stream, _)) = listener.accept() else {
                        if shutdown_flag.load(Ordering::Acquire) {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    };
                    if shutdown_flag.load(Ordering::Acquire) {
                        break;
                    }

                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let mut raw = Vec::new();
                    let _ = stream.take(MAX_MESSAGE_BYTES as u64).read_to_end(&mut raw);

                    if let Some(msg) = parse_message(&raw) {
                        on_activate(msg.args);
                    }
                }
            });

            *self = PlatformState::Running {
                shutdown,
                join_handle,
                sock_path,
                lock_path,
                _lock_file,
            };
        }

        pub(super) fn release(&mut self) {
            match std::mem::replace(self, PlatformState::Empty) {
                PlatformState::Pending {
                    listener,
                    sock_path,
                    lock_path,
                    _lock_file,
                } => {
                    drop(listener);
                    let _ = fs::remove_file(&sock_path);
                    let _ = fs::remove_file(&lock_path);
                    drop(_lock_file);
                }
                PlatformState::Running {
                    shutdown,
                    join_handle,
                    sock_path,
                    lock_path,
                    _lock_file,
                } => {
                    shutdown.store(true, Ordering::Release);
                    // фиктивное подключение будит блокирующий listener.accept()
                    let _ = UnixStream::connect(&sock_path);
                    let _ = join_handle.join();
                    let _ = fs::remove_file(&sock_path);
                    let _ = fs::remove_file(&lock_path);
                    drop(_lock_file);
                }
                PlatformState::Empty => {}
            }
        }
    }

    // формирует пути сокета и lock-файла во временной папке с привязкой к UID пользователя
    fn socket_and_lock_paths(id: &str) -> (PathBuf, PathBuf) {
        let uid = unsafe { libc::geteuid() };
        let sock_name = format!("{id}-{uid}.sock");
        let lock_name = format!("{id}-{uid}.lock");

        let mut dir = std::env::temp_dir();
        if dir.join(&sock_name).as_os_str().len() >= MAX_UNIX_SOCK_PATH {
            dir = PathBuf::from("/tmp");
        }
        (dir.join(sock_name), dir.join(lock_name))
    }

    // пытается подключиться к сокету первого экземпляра и передать аргументы
    fn notify_primary(sock_path: &Path, args: Vec<String>) -> bool {
        let payload = encode_message(args);
        // короткие ретраи на случай, если первый процесс только что взял flock и еще вызывает bind
        for _ in 0..10 {
            match UnixStream::connect(sock_path) {
                Ok(mut stream) => {
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    if stream.write_all(&payload).is_ok() {
                        let _ = stream.flush();
                        let _ = stream.shutdown(Shutdown::Write);
                        // ждем закрытия соединения сервером, чтобы гарантировать чтение до выхода
                        let mut ack = [0_u8; 1];
                        let _ = stream.read(&mut ack);
                        return true;
                    }
                    return false;
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
        false
    }

    pub(super) fn acquire_with_id(id: &str, args: Vec<String>) -> AcquireOutcome {
        let (sock_path, lock_path) = socket_and_lock_paths(id);

        let lock_file = match OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&lock_path)
        {
            Ok(file) => file,
            Err(err) => {
                eprintln!("[single-instance] не удалось открыть lock-файл: {err}");
                return AcquireOutcome::Primary(SingleInstanceState {
                    inner: Mutex::new(PlatformState::Empty),
                });
            }
        };

        let rc = unsafe { libc::flock(lock_file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            let raw = err.raw_os_error();
            if raw == Some(libc::EWOULDBLOCK) || raw == Some(libc::EAGAIN) {
                if !notify_primary(&sock_path, args) {
                    eprintln!("[single-instance] не удалось связаться с запущенным экземпляром");
                }
                return AcquireOutcome::Secondary;
            }
            eprintln!("[single-instance] ошибка flock: {err}");
            return AcquireOutcome::Primary(SingleInstanceState {
                inner: Mutex::new(PlatformState::Empty),
            });
        }

        // после получения flock любой оставшийся сокет принадлежит умершему процессу
        let _ = fs::remove_file(&sock_path);
        let listener = match UnixListener::bind(&sock_path) {
            Ok(listener) => listener,
            Err(err) => {
                eprintln!("[single-instance] не удалось создать сокет: {err}");
                return AcquireOutcome::Primary(SingleInstanceState {
                    inner: Mutex::new(PlatformState::Empty),
                });
            }
        };

        // ограничиваем доступ к сокету только текущим пользователем
        let _ = fs::set_permissions(&sock_path, fs::Permissions::from_mode(0o600));

        AcquireOutcome::Primary(SingleInstanceState {
            inner: Mutex::new(PlatformState::Pending {
                listener,
                sock_path,
                lock_path,
                _lock_file: lock_file,
            }),
        })
    }
}

#[cfg(target_os = "windows")]
mod platform_windows {
    use super::*;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY,
        ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, OPEN_EXISTING,
        PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId,
        PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT, WaitNamedPipeW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

    // обертка позволяет передать HANDLE серверного Named Pipe в фоновый поток слушателя
    pub(super) struct SendHandle(HANDLE);
    unsafe impl Send for SendHandle {}

    impl SendHandle {
        // принимает self по значению, чтобы замыкание захватывало обертку целиком, а не сырой HANDLE
        fn into_raw(self) -> HANDLE {
            self.0
        }
    }

    pub(super) enum PlatformState {
        Pending {
            pipe: SendHandle,
            pipe_name: Vec<u16>,
        },
        Running {
            shutdown: Arc<AtomicBool>,
            join_handle: JoinHandle<()>,
            pipe_name: Vec<u16>,
        },
        Empty,
    }

    impl PlatformState {
        pub(super) fn start_listener<F>(&mut self, on_activate: F)
        where
            F: Fn(Vec<String>) + Send + 'static,
        {
            let prev = std::mem::replace(self, PlatformState::Empty);
            let PlatformState::Pending { pipe, pipe_name } = prev else {
                *self = prev;
                return;
            };

            let shutdown = Arc::new(AtomicBool::new(false));
            let shutdown_flag = Arc::clone(&shutdown);

            let join_handle = std::thread::spawn(move || {
                let handle = pipe.into_raw();
                loop {
                    if shutdown_flag.load(Ordering::Acquire) {
                        break;
                    }

                    let connected = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) };
                    let ok = connected != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;

                    if shutdown_flag.load(Ordering::Acquire) {
                        if ok {
                            unsafe { DisconnectNamedPipe(handle) };
                        }
                        break;
                    }
                    if !ok {
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    }

                    let raw = read_pipe_message(handle);
                    unsafe { DisconnectNamedPipe(handle) };

                    if let Some(msg) = parse_message(&raw) {
                        on_activate(msg.args);
                    }
                }
                unsafe { CloseHandle(handle) };
            });

            *self = PlatformState::Running {
                shutdown,
                join_handle,
                pipe_name,
            };
        }

        pub(super) fn release(&mut self) {
            match std::mem::replace(self, PlatformState::Empty) {
                PlatformState::Pending { pipe, .. } => {
                    unsafe { CloseHandle(pipe.0) };
                }
                PlatformState::Running {
                    shutdown,
                    join_handle,
                    pipe_name,
                } => {
                    shutdown.store(true, Ordering::Release);
                    // фиктивное подключение будит блокирующий ConnectNamedPipe
                    wake_pipe(&pipe_name);
                    let _ = join_handle.join();
                }
                PlatformState::Empty => {}
            }
        }
    }

    // хэш FNV-1a 64-bit для изоляции имени pipe по пользователю без проблем с не-ASCII именами
    fn fnv1a_64(bytes: &[u8]) -> u64 {
        let mut hash: u64 = 0xcbf29ce484222325;
        for &b in bytes {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash
    }

    fn pipe_name_wide(id: &str) -> Vec<u16> {
        let user = std::env::var("USERNAME").unwrap_or_else(|_| "default".to_string());
        let hash = fnv1a_64(user.as_bytes());
        let full = format!(r"\\.\pipe\{id}-{hash:016x}");
        full.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn create_primary_pipe(pipe_name: &[u16]) -> HANDLE {
        unsafe {
            CreateNamedPipeW(
                pipe_name.as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                1,
                4096,
                4096,
                0,
                std::ptr::null(),
            )
        }
    }

    // читает сообщение до перевода строки или закрытия канала, чтобы не блокировать FlushFileBuffers клиента
    fn read_pipe_message(pipe: HANDLE) -> Vec<u8> {
        let mut out = Vec::new();
        let mut chunk = [0_u8; 1024];

        while out.len() < MAX_MESSAGE_BYTES {
            let mut read: u32 = 0;
            let ok = unsafe {
                ReadFile(
                    pipe,
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    &mut read,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                if err != ERROR_BROKEN_PIPE {
                    break;
                }
                if read == 0 {
                    break;
                }
            }
            if read == 0 {
                break;
            }
            let take = (read as usize).min(MAX_MESSAGE_BYTES - out.len());
            out.extend_from_slice(&chunk[..take]);
            if out.contains(&b'\n') {
                break;
            }
        }

        out
    }

    fn wake_pipe(pipe_name: &[u16]) {
        let client = unsafe {
            CreateFileW(
                pipe_name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if client != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(client) };
        }
    }

    enum NotifyResult {
        Sent,
        PipeGone,
        Failed,
    }

    fn notify_primary(pipe_name: &[u16], args: Vec<String>) -> NotifyResult {
        let payload = encode_message(args);

        for _ in 0..10 {
            let client = unsafe {
                CreateFileW(
                    pipe_name.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    0,
                    std::ptr::null_mut(),
                )
            };

            if client != INVALID_HANDLE_VALUE {
                // передаем первому процессу право поднять окно поверх остальных
                let mut server_pid: u32 = 0;
                if unsafe { GetNamedPipeServerProcessId(client, &mut server_pid) } != 0
                    && server_pid != 0
                {
                    unsafe { AllowSetForegroundWindow(server_pid) };
                }

                let mut offset = 0;
                let mut write_ok = true;
                while offset < payload.len() {
                    let mut written: u32 = 0;
                    let ok = unsafe {
                        WriteFile(
                            client,
                            payload[offset..].as_ptr().cast(),
                            (payload.len() - offset) as u32,
                            &mut written,
                            std::ptr::null_mut(),
                        )
                    };
                    if ok == 0 || written == 0 {
                        write_ok = false;
                        break;
                    }
                    offset += written as usize;
                }

                if write_ok {
                    unsafe { FlushFileBuffers(client) };
                }
                unsafe { CloseHandle(client) };
                return if write_ok {
                    NotifyResult::Sent
                } else {
                    NotifyResult::Failed
                };
            }

            let err = unsafe { GetLastError() };
            if err == ERROR_PIPE_BUSY {
                unsafe { WaitNamedPipeW(pipe_name.as_ptr(), 200) };
            } else if err == ERROR_FILE_NOT_FOUND {
                return NotifyResult::PipeGone;
            } else {
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        NotifyResult::Failed
    }

    pub(super) fn acquire_with_id(id: &str, args: Vec<String>) -> AcquireOutcome {
        let pipe_name = pipe_name_wide(id);

        for attempt in 0..2 {
            let handle = create_primary_pipe(&pipe_name);
            if handle != INVALID_HANDLE_VALUE {
                return AcquireOutcome::Primary(SingleInstanceState {
                    inner: Mutex::new(PlatformState::Pending {
                        pipe: SendHandle(handle),
                        pipe_name,
                    }),
                });
            }

            let err = unsafe { GetLastError() };
            if err != ERROR_ACCESS_DENIED && err != ERROR_PIPE_BUSY {
                eprintln!("[single-instance] не удалось создать Named Pipe: error {err}");
                return AcquireOutcome::Primary(SingleInstanceState {
                    inner: Mutex::new(PlatformState::Empty),
                });
            }

            match notify_primary(&pipe_name, args.clone()) {
                NotifyResult::Sent => return AcquireOutcome::Secondary,
                NotifyResult::PipeGone if attempt == 0 => continue,
                NotifyResult::PipeGone | NotifyResult::Failed => {
                    eprintln!("[single-instance] не удалось связаться с запущенным экземпляром");
                    return AcquireOutcome::Secondary;
                }
            }
        }

        AcquireOutcome::Secondary
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
mod platform_stub {
    use super::*;

    pub(super) struct PlatformState;

    impl PlatformState {
        pub(super) fn start_listener<F>(&mut self, _on_activate: F)
        where
            F: Fn(Vec<String>) + Send + 'static,
        {
        }

        pub(super) fn release(&mut self) {}
    }

    pub(super) fn acquire_with_id(_id: &str, _args: Vec<String>) -> AcquireOutcome {
        AcquireOutcome::Primary(SingleInstanceState {
            inner: Mutex::new(PlatformState),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    fn unique_test_id(suffix: &str) -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("app.jk.pluck.t-{suffix}-{}-{nanos}", std::process::id())
    }

    #[test]
    fn forwards_args_and_allows_reacquire_after_release() {
        let id = unique_test_id("flow");

        let primary = match acquire_with_id(&id, vec![]) {
            AcquireOutcome::Primary(state) => state,
            AcquireOutcome::Secondary => panic!("первый захват должен стать Primary"),
        };

        let (tx, rx) = mpsc::channel();
        primary.start_listener(move |args| {
            let _ = tx.send(args);
        });

        let expected = vec!["pluck://movie/438631".to_string()];
        let second = acquire_with_id(&id, expected.clone());
        assert!(matches!(second, AcquireOutcome::Secondary));

        let received = rx
            .recv_timeout(Duration::from_secs(2))
            .expect("первый экземпляр должен получить аргументы от второго");
        assert_eq!(received, expected);

        // проверяем сценарий самообновления: release() должен сразу освободить слот
        primary.release();

        let restarted = match acquire_with_id(&id, vec![]) {
            AcquireOutcome::Primary(state) => state,
            AcquireOutcome::Secondary => {
                panic!("после release() новый процесс должен стать Primary")
            }
        };
        restarted.release();
    }
}
