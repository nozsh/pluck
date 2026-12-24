// клиентский движок локализации: загружает словарь из Rust (get_i18n_bundle),
// форматирует строки с интерполяцией и плюрализацией (Intl.PluralRules) и переводит DOM по data-i18n*
const { invoke } = window.__TAURI__.core;

let currentLocale = "ru";
let messages = Object.create(null);
let pluralRules = new Intl.PluralRules(currentLocale);
let initialized = false;

// однопроходная подстановка {name} без повторной замены внутри значений
function interpolate(template, params) {
  if (!params) return template;
  return template.replace(/\{([a-zA-Z0-9_]+)\}/g, (match, name) => {
    if (
      Object.prototype.hasOwnProperty.call(params, name) &&
      params[name] !== undefined &&
      params[name] !== null
    ) {
      return String(params[name]);
    }
    return match;
  });
}

// ищет точную строку по ключу, а при наличии числового count выбирает форму плюрализации
function resolveTemplate(key, params) {
  if (Object.prototype.hasOwnProperty.call(messages, key)) {
    return messages[key];
  }

  if (params && typeof params.count === "number") {
    if (params.count === 0) {
      const zeroKey = `${key}.zero`;
      if (Object.prototype.hasOwnProperty.call(messages, zeroKey)) {
        return messages[zeroKey];
      }
    }

    const category = pluralRules.select(params.count);
    const exactKey = `${key}.${category}`;
    if (Object.prototype.hasOwnProperty.call(messages, exactKey)) {
      return messages[exactKey];
    }

    const fallbackKey = `${key}.other`;
    if (Object.prototype.hasOwnProperty.call(messages, fallbackKey)) {
      return messages[fallbackKey];
    }
  }

  return null;
}

// загружает активный словарь из Rust один раз при старте приложения
export async function initI18n() {
  if (initialized) return;
  const bundle = await invoke("get_i18n_bundle");
  currentLocale = bundle.locale || "ru";
  messages = Object.assign(Object.create(null), bundle.messages || {});
  pluralRules = new Intl.PluralRules(currentLocale);
  document.documentElement.lang = currentLocale;
  initialized = true;
}

// возвращает код активной локали
export function getLocale() {
  return currentLocale;
}

// возвращает переведенную строку; при передаче { count } автоматически применяет плюрализацию
export function t(key, params = null) {
  const tpl = resolveTemplate(key, params);
  if (tpl === null) {
    console.warn(`[i18n] missing key: ${key}`);
    return key;
  }
  return interpolate(tpl, params);
}

// явная обертка для плюрализации: подставляет count и дополнительные параметры
export function tp(key, count, params = {}) {
  return t(key, { ...params, count });
}

// применяет переводы к узлу и всем его потомкам по атрибутам data-i18n*
export function applyI18n(root = document) {
  if (!root) return;

  const applyForAttr = (attr, setter) => {
    if (root.nodeType === 1 && root.hasAttribute(attr)) {
      setter(root, t(root.getAttribute(attr)));
    }
    for (const el of root.querySelectorAll(`[${attr}]`)) {
      setter(el, t(el.getAttribute(attr)));
    }
  };

  applyForAttr("data-i18n", (el, val) => {
    el.textContent = val;
  });
  applyForAttr("data-i18n-placeholder", (el, val) => {
    el.setAttribute("placeholder", val);
  });
  applyForAttr("data-i18n-title", (el, val) => {
    el.setAttribute("title", val);
  });
  applyForAttr("data-i18n-aria", (el, val) => {
    el.setAttribute("aria-label", val);
  });
  applyForAttr("data-i18n-label", (el, val) => {
    el.setAttribute("data-label", val);
  });
}
