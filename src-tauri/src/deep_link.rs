// обработка deep-link ссылок pluck://<type>/<id>: строгая валидация, очередь cold/warm start
// и пользовательская регистрация схемы протокола в реестре Windows (на Linux схему настраивает start.sh)

use serde::Serialize;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::Emitter;

use crate::i18n;
use crate::notify::{self, NotificationPayload};

const SCHEME_PREFIX: &str = "pluck://";
const EVENT_NAME: &str = "deep-link";
const MAX_TMDB_ID: u64 = 9_999_999_999;

/// допустимый тип сущности в deep-link маршруте приложения
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DeepLinkKind {
    Movie,
    Tv,
    Person,
}

/// провалидированная цель deep-link для передачи во фронтенд (router.js)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DeepLinkTarget {
    pub kind: DeepLinkKind,
    pub id: u64,
}

// отложенный результат разбора ссылки до готовности фронтенда
enum PendingDeepLink {
    Valid(DeepLinkTarget),
    Invalid,
}

/// состояние доставки deep-link: буферизует cold start и ранний warm start до take_pending_deep_link
pub struct DeepLinkState {
    pending: Mutex<Option<PendingDeepLink>>,
    frontend_ready: AtomicBool,
}

impl DeepLinkState {
    /// создает пустое состояние до инициализации фронтенда
    pub fn new() -> Self {
        Self {
            pending: Mutex::new(None),
            frontend_ready: AtomicBool::new(false),
        }
    }

    /// ищет pluck:// среди аргументов запуска и либо сразу отправляет в UI, либо откладывает до его готовности
    pub fn handle_args(&self, app: &tauri::AppHandle, args: &[String]) {
        let Some(parsed) = extract_from_args(args) else {
            return;
        };

        if self.frontend_ready.load(Ordering::Acquire) {
            dispatch_result(app, parsed);
            return;
        }

        // перепроверяем флаг под мьютексом, чтобы исключить гонку с take_pending
        let to_dispatch = {
            let Ok(mut guard) = self.pending.lock() else {
                return;
            };
            if self.frontend_ready.load(Ordering::Acquire) {
                Some(parsed)
            } else {
                *guard = Some(match parsed {
                    Ok(target) => PendingDeepLink::Valid(target),
                    Err(()) => PendingDeepLink::Invalid,
                });
                None
            }
        };

        if let Some(result) = to_dispatch {
            dispatch_result(app, result);
        }
    }

    /// помечает фронтенд готовым и забирает отложенный deep-link; при битой ссылке шлет уведомление
    pub fn take_pending(&self, app: &tauri::AppHandle) -> Option<DeepLinkTarget> {
        let item = {
            let Ok(mut guard) = self.pending.lock() else {
                return None;
            };
            self.frontend_ready.store(true, Ordering::Release);
            guard.take()
        };

        match item {
            Some(PendingDeepLink::Valid(target)) => Some(target),
            Some(PendingDeepLink::Invalid) => {
                emit_invalid_notice(app);
                None
            }
            None => None,
        }
    }
}

/// проверяет, начинается ли аргумент с префикса схемы pluck:// без учета регистра
pub fn is_deep_link_arg(arg: &str) -> bool {
    let trimmed = arg.trim();
    trimmed
        .get(..SCHEME_PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(SCHEME_PREFIX))
}

/// разбирает и строго валидирует URL вида pluck://<movie|tv|person>/<id>
pub fn parse_deep_link_url(raw: &str) -> Result<DeepLinkTarget, ()> {
    let trimmed = raw.trim();
    if !is_deep_link_arg(trimmed) {
        return Err(());
    }

    let rest = &trimmed[SCHEME_PREFIX.len()..];
    // запрещаем query, fragment и лишние сегменты; допускаем только один завершающий "/"
    if rest.contains('?') || rest.contains('#') {
        return Err(());
    }
    let clean = rest.strip_suffix('/').unwrap_or(rest);

    let mut segments = clean.split('/');
    let kind_raw = segments.next().ok_or(())?;
    let id_raw = segments.next().ok_or(())?;
    if segments.next().is_some() {
        return Err(());
    }

    let kind = if kind_raw.eq_ignore_ascii_case("movie") {
        DeepLinkKind::Movie
    } else if kind_raw.eq_ignore_ascii_case("tv") {
        DeepLinkKind::Tv
    } else if kind_raw.eq_ignore_ascii_case("person") {
        DeepLinkKind::Person
    } else {
        return Err(());
    };

    if id_raw.is_empty()
        || id_raw.len() > 10
        || id_raw.starts_with('0')
        || !id_raw.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(());
    }

    let id = id_raw.parse::<u64>().map_err(|_| ())?;
    if id == 0 || id > MAX_TMDB_ID {
        return Err(());
    }

    Ok(DeepLinkTarget { kind, id })
}

// находит первый аргумент со схемой pluck:// и валидирует его
fn extract_from_args(args: &[String]) -> Option<Result<DeepLinkTarget, ()>> {
    args.iter()
        .find(|arg| is_deep_link_arg(arg))
        .map(|arg| parse_deep_link_url(arg))
}

// отправляет валидный маршрут событием deep-link или уведомление об ошибке через notify.rs
fn dispatch_result(app: &tauri::AppHandle, parsed: Result<DeepLinkTarget, ()>) {
    match parsed {
        Ok(target) => {
            let _ = app.emit(EVENT_NAME, target);
        }
        Err(()) => emit_invalid_notice(app),
    }
}

// показывает компактное in-app уведомление о некорректной ссылке pluck://
fn emit_invalid_notice(app: &tauri::AppHandle) {
    let payload = NotificationPayload::compact(i18n::t("backend.deep_link.err_invalid"))
        .with_id("deep-link-invalid");
    let _ = notify::emit(app, payload);
}

/// на Windows регистрирует обработчик схемы pluck:// в HKCU в фоне; на Linux ничего не делает
pub fn register_protocol() {
    #[cfg(target_os = "windows")]
    std::thread::spawn(|| {
        if let Err(err) = register_protocol_windows() {
            eprintln!("[deep-link] не удалось зарегистрировать протокол pluck://: {err}");
        }
    });
}

#[cfg(target_os = "windows")]
fn register_protocol_windows() -> Result<(), String> {
    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_raw = exe.to_string_lossy();
    // убираем verbatim-префикс, который плохо поддерживается оболочкой Windows
    let exe_str = exe_raw.strip_prefix(r"\\?\").unwrap_or(&exe_raw);

    let desired_cmd = format!("\"{exe_str}\" \"%1\"");
    let desired_icon = format!("\"{exe_str}\",0");

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);

    // не перезаписываем реестр на каждом запуске, если путь к exe и маркер протокола актуальны
    let already_ok = hkcu
        .open_subkey(r"Software\Classes\pluck")
        .ok()
        .and_then(|root| {
            root.get_value::<String, _>("URL Protocol").ok()?;
            let cmd_key = root.open_subkey(r"shell\open\command").ok()?;
            let cur_cmd: String = cmd_key.get_value("").ok()?;
            Some(cur_cmd == desired_cmd)
        })
        .unwrap_or(false);

    if already_ok {
        return Ok(());
    }

    let (root_key, _) = hkcu
        .create_subkey(r"Software\Classes\pluck")
        .map_err(|e| e.to_string())?;
    root_key
        .set_value("", &"URL:Pluck Protocol")
        .map_err(|e| e.to_string())?;
    root_key
        .set_value("URL Protocol", &"")
        .map_err(|e| e.to_string())?;

    let (icon_key, _) = root_key
        .create_subkey("DefaultIcon")
        .map_err(|e| e.to_string())?;
    icon_key
        .set_value("", &desired_icon)
        .map_err(|e| e.to_string())?;

    let (cmd_key, _) = root_key
        .create_subkey(r"shell\open\command")
        .map_err(|e| e.to_string())?;
    cmd_key
        .set_value("", &desired_cmd)
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_deep_links() {
        assert_eq!(
            parse_deep_link_url("pluck://movie/438631"),
            Ok(DeepLinkTarget {
                kind: DeepLinkKind::Movie,
                id: 438631,
            })
        );
        assert_eq!(
            parse_deep_link_url("PLUCK://TV/1399/"),
            Ok(DeepLinkTarget {
                kind: DeepLinkKind::Tv,
                id: 1399,
            })
        );
        assert_eq!(
            parse_deep_link_url("  pluck://person/287  "),
            Ok(DeepLinkTarget {
                kind: DeepLinkKind::Person,
                id: 287,
            })
        );
    }

    #[test]
    fn rejects_invalid_deep_links() {
        for bad in [
            "pluck://",
            "pluck://movie",
            "pluck://movie/",
            "pluck://movie/0",
            "pluck://movie/0438631",
            "pluck://movie/abc",
            "pluck://movie/438631/extra",
            "pluck://movie/438631?tl=dune",
            "pluck://movie/438631#hash",
            "pluck://movie/99999999999",
            "pluck://collection/123",
            "https://pluck.nzsh.cc/share?type=movie&id=438631",
        ] {
            assert!(
                parse_deep_link_url(bad).is_err(),
                "ожидалась ошибка для {bad}"
            );
        }
    }

    #[test]
    fn extracts_first_deep_link_from_args() {
        let args = vec![
            "--flag".to_string(),
            "pluck://movie/438631".to_string(),
            "pluck://tv/100".to_string(),
        ];
        assert_eq!(
            extract_from_args(&args),
            Some(Ok(DeepLinkTarget {
                kind: DeepLinkKind::Movie,
                id: 438631,
            }))
        );

        let no_link = vec!["--flag".to_string()];
        assert_eq!(extract_from_args(&no_link), None);
    }
}
