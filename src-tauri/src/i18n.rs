// движок локализации: вшивает TOML-словари из locales/, разворачивает их в плоскую карту ключей,
// выполняет интерполяцию и CLDR-плюрализацию в Rust и отдает словарь фронтенду (frontend/js/i18n.js)

use icu_locale_core::Locale;
use icu_plurals::{PluralCategory, PluralRules};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fmt::Display;
use std::sync::{LazyLock, RwLock};

const DEFAULT_LOCALE: &str = "ru";

// реестр вшитых локалей; при добавлении нового языка достаточно дописать ветку и файл в locales/
fn raw_locale_toml(locale: &str) -> Option<&'static str> {
    match locale {
        "ru" => Some(include_str!("../../locales/ru.toml")),
        _ => None,
    }
}

/// список поддерживаемых кодов локалей
pub fn available_locales() -> &'static [&'static str] {
    &["ru"]
}

/// снимок активной локали для передачи во фронтенд командой get_i18n_bundle
#[derive(Debug, Clone, Serialize)]
pub struct I18nBundlePayload {
    pub locale: String,
    pub available: Vec<String>,
    pub messages: BTreeMap<String, String>,
}

struct I18nBundle {
    locale: String,
    messages: BTreeMap<String, String>,
}

impl I18nBundle {
    // загружает словарь по умолчанию и накатывает поверх выбранную локаль для безопасного фолбэка
    fn load(locale: &str) -> Result<Self, String> {
        let mut messages = parse_toml_dict(
            raw_locale_toml(DEFAULT_LOCALE).ok_or_else(|| "missing default locale".to_string())?,
        )?;

        if locale != DEFAULT_LOCALE {
            let raw = raw_locale_toml(locale).ok_or_else(|| format!("unknown locale: {locale}"))?;
            let overlay = parse_toml_dict(raw)?;
            messages.extend(overlay);
        }

        // проверяем код локали и наличие CLDR-правил сразу при загрузке
        let parsed: Locale = locale
            .parse()
            .map_err(|e| format!("invalid locale code {locale}: {e}"))?;
        PluralRules::try_new_cardinal(parsed.into())
            .map_err(|e| format!("failed to init plural rules for {locale}: {e}"))?;

        Ok(Self {
            locale: locale.to_string(),
            messages,
        })
    }

    fn resolve_plural(&self, key: &str, count: u64) -> Option<&str> {
        if count == 0 {
            let zero_key = format!("{key}.zero");
            if let Some(tpl) = self.messages.get(&zero_key) {
                return Some(tpl.as_str());
            }
        }

        if let Ok(parsed) = self.locale.parse::<Locale>() {
            if let Ok(rules) = PluralRules::try_new_cardinal(parsed.into()) {
                let suffix = category_suffix(rules.category_for(count));
                let exact_key = format!("{key}.{suffix}");
                if let Some(tpl) = self.messages.get(&exact_key) {
                    return Some(tpl.as_str());
                }
            }
        }

        let fallback_key = format!("{key}.other");
        self.messages.get(&fallback_key).map(String::as_str)
    }
}

static ACTIVE_BUNDLE: LazyLock<RwLock<I18nBundle>> = LazyLock::new(|| {
    let bundle = I18nBundle::load(DEFAULT_LOCALE)
        .expect("failed to load default locale from locales/ru.toml");
    RwLock::new(bundle)
});

// парсит TOML и разворачивает вложенные таблицы в плоскую карту вида "section.key" -> "текст"
fn parse_toml_dict(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let root: toml::Value =
        toml::from_str(raw).map_err(|e| format!("TOML parse error in locale: {e}"))?;
    let mut out = BTreeMap::new();
    flatten_value("", &root, &mut out)?;
    Ok(out)
}

fn flatten_value(
    prefix: &str,
    value: &toml::Value,
    out: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    match value {
        toml::Value::String(s) => {
            if prefix.is_empty() {
                return Err("locale root must be a TOML table".to_string());
            }
            out.insert(prefix.to_string(), s.clone());
            Ok(())
        }
        toml::Value::Table(table) => {
            for (k, v) in table {
                let next = if prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten_value(&next, v, out)?;
            }
            Ok(())
        }
        other => Err(format!(
            "locale key \"{prefix}\" must be a string or table, got {other:?}"
        )),
    }
}

fn category_suffix(cat: PluralCategory) -> &'static str {
    match cat {
        PluralCategory::Zero => "zero",
        PluralCategory::One => "one",
        PluralCategory::Two => "two",
        PluralCategory::Few => "few",
        PluralCategory::Many => "many",
        PluralCategory::Other => "other",
    }
}

// однопроходная подстановка {name} без риска повторной замены внутри подставленных значений
fn interpolate(template: &str, params: &[(&str, &dyn Display)], count: Option<u64>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;

    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];

        let Some(close) = after_open.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };

        let name = &after_open[..close];
        let valid_name =
            !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');

        if !valid_name {
            out.push('{');
            rest = after_open;
            continue;
        }

        if let Some((_, val)) = params.iter().find(|(k, _)| *k == name) {
            let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{val}"));
        } else if name == "count" {
            if let Some(c) = count {
                let _ = std::fmt::Write::write_fmt(&mut out, format_args!("{c}"));
            } else {
                out.push_str(&rest[open..open + 1 + close + 1]);
            }
        } else {
            out.push_str(&rest[open..open + 1 + close + 1]);
        }

        rest = &after_open[close + 1..];
    }

    out.push_str(rest);
    out
}

/// возвращает перевод по ключу без параметров; при отсутствии ключа возвращает сам ключ
pub fn t(key: &str) -> String {
    let guard = ACTIVE_BUNDLE.read().expect("i18n lock poisoned");
    guard
        .messages
        .get(key)
        .cloned()
        .unwrap_or_else(|| key.to_string())
}

/// возвращает перевод по ключу с подстановкой именованных параметров {name}
pub fn tf(key: &str, params: &[(&str, &dyn Display)]) -> String {
    let guard = ACTIVE_BUNDLE.read().expect("i18n lock poisoned");
    match guard.messages.get(key) {
        Some(tpl) => interpolate(tpl, params, None),
        None => key.to_string(),
    }
}

/// возвращает перевод с плюрализацией по CLDR-правилам активной локали и подстановкой {count} и params
pub fn tp(key: &str, count: u64, params: &[(&str, &dyn Display)]) -> String {
    let guard = ACTIVE_BUNDLE.read().expect("i18n lock poisoned");
    match guard.resolve_plural(key, count) {
        Some(tpl) => interpolate(tpl, params, Some(count)),
        None => key.to_string(),
    }
}

/// возвращает активный словарь и список доступных локалей для IPC-команды get_i18n_bundle
pub fn bundle_payload() -> I18nBundlePayload {
    let guard = ACTIVE_BUNDLE.read().expect("i18n lock poisoned");
    I18nBundlePayload {
        locale: guard.locale.clone(),
        available: available_locales()
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        messages: guard.messages.clone(),
    }
}

/// переключает активную локаль в рантайме (задел под будущий переключатель языка)
#[allow(dead_code)]
pub fn set_locale(locale: &str) -> Result<(), String> {
    let next = I18nBundle::load(locale)?;
    let mut guard = ACTIVE_BUNDLE.write().expect("i18n lock poisoned");
    *guard = next;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_embedded_locales_parse_cleanly() {
        for &code in available_locales() {
            let bundle = I18nBundle::load(code).expect("locale must parse without errors");
            assert!(!bundle.messages.is_empty());
        }
    }

    #[test]
    fn plain_lookup_and_interpolation_work() {
        assert_eq!(t("topbar.nav_update"), "Обновления");
        assert_eq!(
            tf(
                "backend.runtime.dotnet_updated",
                &[("prev", &"10.0.1"), ("version", &"10.0.2")]
            ),
            "Обновлен .NET: 10.0.1 -> 10.0.2"
        );
        assert_eq!(t("missing.key.example"), "missing.key.example");
    }

    #[test]
    fn russian_pluralization_covers_zero_one_few_many() {
        assert_eq!(
            tp("page.update.stored", 0, &[("max", &3), ("list", &"")]),
            "0 / 3"
        );
        assert_eq!(
            tp("backend.runtime.removed_old", 1, &[("list", &"v1")]),
            "удалена старая версия: v1"
        );
        assert_eq!(
            tp("backend.runtime.removed_old", 2, &[("list", &"v1, v2")]),
            "удалены 2 старые версии: v1, v2"
        );
        assert_eq!(
            tp("backend.runtime.removed_old", 5, &[("list", &"v1..v5")]),
            "удалены 5 старых версий: v1..v5"
        );
        assert_eq!(
            tp("backend.runtime.removed_old", 21, &[("list", &"v1..v21")]),
            "удалена старая версия: v1..v21"
        );
    }

    #[test]
    fn interpolation_does_not_double_substitute() {
        let out = interpolate("{a} {b}", &[("a", &"{b}"), ("b", &"ok")], None);
        assert_eq!(out, "{b} ok");
    }
}
