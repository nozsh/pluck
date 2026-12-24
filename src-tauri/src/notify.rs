// канал отправки in-app уведомлений из Rust во фронтенд (frontend/js/components/notifications.js)
// через общее Tauri-событие app-notify и подписку в frontend/js/store.js
#![allow(dead_code)]

use std::collections::BTreeMap;

use serde::Serialize;
use tauri::Emitter;

// имя Tauri-события, на которое подписан store.js
const EVENT_NAME: &str = "app-notify";

// предикат для пропуска false-флагов в JSON-пейлоаде
fn is_false(v: &bool) -> bool {
    !*v
}

/// пресеты длительности показа уведомления (соответствуют URGENCY_MS на фронтенде)
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Urgency {
    Trivial,
    Normal,
    Important,
    Critical,
}

/// декларативное действие кнопки уведомления, выполняемое фронтендом без передачи коллбеков
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ActionKind {
    Route {
        hash: String,
    },
    Command {
        command: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        args: Option<serde_json::Value>,
    },
    Action {
        name: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        payload: Option<serde_json::Value>,
    },
}

/// описание кнопки действия внутри карточки уведомления
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationAction {
    pub label: String,
    #[serde(flatten)]
    pub kind: ActionKind,
    #[serde(default, skip_serializing_if = "is_false")]
    pub primary: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub dismiss: bool,
}

impl NotificationAction {
    /// создает кнопку перехода на маршрут SPA (например "#/update")
    pub fn route(label: impl Into<String>, hash: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            kind: ActionKind::Route { hash: hash.into() },
            primary: false,
            dismiss: false,
        }
    }

    /// создает кнопку вызова IPC-команды Tauri с необязательными аргументами
    pub fn command(
        label: impl Into<String>,
        command: impl Into<String>,
        args: Option<serde_json::Value>,
    ) -> Self {
        Self {
            label: label.into(),
            kind: ActionKind::Command {
                command: command.into(),
                args,
            },
            primary: false,
            dismiss: false,
        }
    }

    /// создает кнопку вызова именованного фронтового экшена из registerNotificationAction
    pub fn custom(
        label: impl Into<String>,
        name: impl Into<String>,
        payload: Option<serde_json::Value>,
    ) -> Self {
        Self {
            label: label.into(),
            kind: ActionKind::Action {
                name: name.into(),
                payload,
            },
            primary: false,
            dismiss: false,
        }
    }

    /// выделяет кнопку основным акцентом bp-btn--primary
    pub fn primary(mut self) -> Self {
        self.primary = true;
        self
    }

    /// включает закрытие уведомления после нажатия на кнопку (по умолчанию false)
    pub fn dismiss_on_click(mut self) -> Self {
        self.dismiss = true;
        self
    }
}

/// единая структура уведомления, отправляемая во фронтенд по событию app-notify
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotificationPayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_alt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub urgency: Option<Urgency>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<NotificationAction>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vars: Option<BTreeMap<String, String>>,
}

impl NotificationPayload {
    /// создает пустую заготовку полноценного уведомления для наполнения методами with_*
    pub fn new() -> Self {
        Self::default()
    }

    /// создает безымянное компактное уведомление для короткого отклика
    pub fn compact(message: impl Into<String>) -> Self {
        Self {
            message: Some(message.into()),
            ..Self::default()
        }
    }

    /// задает явный ключ дедупликации и точечного обновления карточки
    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// задает короткий текст (используется для компактной плашки или тела без описания)
    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }

    /// задает заголовок уведомления
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// задает описание уведомления
    pub fn with_description(mut self, description: impl Into<String>) -> Self {
        self.description = Some(description.into());
        self
    }

    /// задает URL квадратной картинки сбоку
    pub fn with_image(mut self, url: impl Into<String>) -> Self {
        self.image = Some(url.into());
        self
    }

    /// задает альтернативный текст для картинки
    pub fn with_image_alt(mut self, alt: impl Into<String>) -> Self {
        self.image_alt = Some(alt.into());
        self
    }

    /// задает пресет времени автоудаления
    pub fn with_urgency(mut self, urgency: Urgency) -> Self {
        self.urgency = Some(urgency);
        self
    }

    /// добавляет кнопку действия в нижнюю панель карточки
    pub fn with_action(mut self, action: NotificationAction) -> Self {
        self.actions.push(action);
        self
    }

    /// задает именованный вариант стилизации (атрибут data-variant на карточке)
    pub fn with_variant(mut self, variant: impl Into<String>) -> Self {
        self.variant = Some(variant.into());
        self
    }

    /// добавляет пользовательские CSS-классы на корень карточки
    pub fn with_class_name(mut self, class_name: impl Into<String>) -> Self {
        self.class_name = Some(class_name.into());
        self
    }

    /// передает CSS-переменную вида "--notif-*" прямо на элемент карточки
    pub fn with_var(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.vars
            .get_or_insert_with(BTreeMap::new)
            .insert(key.into(), value.into());
        self
    }
}

// минимальный пейлоад для программного закрытия карточки с бэкенда
#[derive(Debug, Clone, Serialize)]
struct DismissPayload {
    id: String,
    dismiss: bool,
}

/// отправляет уведомление во фронтенд через событие app-notify
pub fn emit(app: &tauri::AppHandle, payload: NotificationPayload) -> tauri::Result<()> {
    app.emit(EVENT_NAME, payload)
}

/// закрывает активное уведомление на фронтенде по его id
pub fn dismiss(app: &tauri::AppHandle, id: impl Into<String>) -> tauri::Result<()> {
    app.emit(
        EVENT_NAME,
        DismissPayload {
            id: id.into(),
            dismiss: true,
        },
    )
}
