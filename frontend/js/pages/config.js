// страница настроек: общие настройки приложения (config/app.json), редактор config/init.conf
// с проверкой JSON без комментариев и управление очисткой data/ через get_data_stats и clear_lampac_data
import {
  store,
  invoke,
  appendLog,
  refreshStatus,
  invalidateWatchingList,
  invalidateViewedList,
  notifyShazamHistoryChanged,
} from "../store.js";
import { t, tp } from "../i18n.js";
import { setStatus } from "../utils/media.js";

// экранирует спецсимволы перед вставкой текста в html-подсветку
function escapeHtml(str) {
  return str.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

// переводит байты в читаемый формат B/KB/MB/GB
function fmtBytes(bytes) {
  const b = Number(bytes || 0);
  if (b < 1024) return t("page.config.units.b", { value: b });
  if (b < 1024 * 1024) {
    return t("page.config.units.kb", { value: (b / 1024).toFixed(1) });
  }
  if (b < 1024 * 1024 * 1024) {
    return t("page.config.units.mb", { value: (b / (1024 * 1024)).toFixed(2) });
  }
  return t("page.config.units.gb", {
    value: (b / (1024 * 1024 * 1024)).toFixed(2),
  });
}

// читает вложенное значение из объекта настроек по пути вида "shazam.use_proxy"
function getByPath(obj, path) {
  return path.split(".").reduce((acc, key) => (acc && typeof acc === "object" ? acc[key] : undefined), obj);
}

// строит вложенный JSON-патч из пути вида "shazam.use_proxy" и значения
function buildPatch(path, value) {
  const keys = path.split(".");
  const root = {};
  let cur = root;
  for (let i = 0; i < keys.length - 1; i++) {
    cur[keys[i]] = {};
    cur = cur[keys[i]];
  }
  cur[keys[keys.length - 1]] = value;
  return root;
}

// читает значение из DOM-контрола настройки с учетом типа поля
function readControlValue(control) {
  if (control.type === "checkbox") return Boolean(control.checked);
  if (control.type === "number" || control.type === "range") return Number(control.value);
  return control.value;
}

// записывает значение в DOM-контрол настройки
function writeControlValue(control, value) {
  if (control.type === "checkbox") {
    control.checked = Boolean(value);
  } else if (value !== undefined && value !== null) {
    control.value = String(value);
  }
}

// проверяет, задан ли в распарсенном init.conf хотя бы один непустой адрес в proxy.list
function hasInitConfProxies(parsed) {
  const list = parsed?.proxy?.list;
  return Array.isArray(list) && list.some((v) => typeof v === "string" && v.trim().length > 0);
}

// ищет комментарии // и /* */ строго вне строковых литералов, чтобы показать позицию ошибки в init.conf
function findJsonComment(text) {
  let inString = false;
  let escape = false;
  let line = 1;
  let col = 1;

  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (inString) {
      if (escape) escape = false;
      else if (c === "\\") escape = true;
      else if (c === '"') inString = false;
    } else {
      if (c === '"') {
        inString = true;
      } else if (c === "/") {
        const next = text[i + 1];
        if (next === "/") return { kind: "//", line, col };
        if (next === "*") return { kind: "/* ... */", line, col };
      }
    }

    if (c === "\n") {
      line += 1;
      col = 1;
    } else {
      col += 1;
    }
  }
  return null;
}

// проверяет непустой JSON-объект без комментариев; дублирует validate_init_conf в config.rs
function validateJsonText(text) {
  if (!text.trim()) {
    return { ok: false, error: t("page.config.err.empty_file") };
  }

  const comment = findJsonComment(text);
  if (comment) {
    return {
      ok: false,
      error: t("page.config.err.comments_unsupported", {
        kind: comment.kind,
        line: comment.line,
        col: comment.col,
      }),
    };
  }

  try {
    const parsed = JSON.parse(text);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return {
        ok: false,
        error: t("page.config.err.root_object"),
      };
    }
    return { ok: true, parsed };
  } catch (err) {
    return {
      ok: false,
      error: t("page.config.err.json_syntax", { err: err.message }),
    };
  }
}

// безопасная подсветка синтаксиса JSON с экранированием HTML; комментарии подсвечиваются как ошибки
const JSON_TOKEN_RE =
  /("(?:\\.|[^"\\])*"\s*:)|("(?:\\.|[^"\\])*")|(\/\/[^\n]*|\/\*[\s\S]*?(?:\*\/|$))|(\b(?:true|false)\b)|(\bnull\b)|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)|([{}[\]:,])/g;

// токенизирует JSON для подсветки, не изменяя исходный текст редактора
function highlightJson(text) {
  let out = "";
  let lastIndex = 0;

  for (const m of text.matchAll(JSON_TOKEN_RE)) {
    const idx = m.index ?? 0;
    if (idx > lastIndex) {
      out += escapeHtml(text.slice(lastIndex, idx));
    }

    const [full, key, str, comment, bool, nil, num, punct] = m;
    if (key) {
      const colonIdx = key.lastIndexOf(":");
      out += `<span class="json-hl__key">${escapeHtml(key.slice(0, colonIdx))}</span><span class="json-hl__punct">${escapeHtml(key.slice(colonIdx))}</span>`;
    } else if (str) {
      out += `<span class="json-hl__string">${escapeHtml(str)}</span>`;
    } else if (comment) {
      out += `<span class="json-hl__comment">${escapeHtml(comment)}</span>`;
    } else if (bool) {
      out += `<span class="json-hl__bool">${escapeHtml(bool)}</span>`;
    } else if (nil) {
      out += `<span class="json-hl__null">${escapeHtml(nil)}</span>`;
    } else if (num) {
      out += `<span class="json-hl__number">${escapeHtml(num)}</span>`;
    } else if (punct) {
      out += `<span class="json-hl__punct">${escapeHtml(punct)}</span>`;
    } else {
      out += escapeHtml(full);
    }

    lastIndex = idx + full.length;
  }

  if (lastIndex < text.length) {
    out += escapeHtml(text.slice(lastIndex));
  }
  if (text.endsWith("\n")) {
    out += " ";
  }
  return out;
}

// тексты двухшагового подтверждения для областей очистки cache, database и all
const SCOPE_DESCRIPTIONS = {
  cache: {
    title: t("page.config.scope.cache.title"),
    step1: t("page.config.scope.cache.step1"),
    step2: t("page.config.scope.cache.step2"),
  },
  database: {
    title: t("page.config.scope.database.title"),
    step1: t("page.config.scope.database.step1"),
    step2: t("page.config.scope.database.step2"),
  },
  all: {
    title: t("page.config.scope.all.title"),
    step1: t("page.config.scope.all.step1"),
    step2: t("page.config.scope.all.step2"),
  },
};

// монтирует страницу и возвращает функцию очистки; все асинхронные ответы проверяют флаг destroyed
export function mount(root) {
  const q = (sel) => root.querySelector(sel);
  const el = {
    meta: q("#config-meta"),
    btnDownload: q("#btn-config-download"),
    btnFormat: q("#btn-config-format"),
    btnReload: q("#btn-config-reload"),
    btnSave: q("#btn-config-save"),
    validation: q("#config-validation"),
    status: q("#config-status"),
    highlight: q("#config-highlight"),
    code: q("#config-code"),
    textarea: q("#config-textarea"),
    // диалоги скачивания актуального init.conf
    downloadConfirmModal: q("#download-confirm-modal"),
    btnDownloadConfirm: q("#btn-download-confirm"),
    downloadErrorModal: q("#download-error-modal"),
    downloadErrorText: q("#download-error-text"),
    // ссылки на элементы секции управления data/
    dataMeta: q("#data-stats-meta"),
    dataStatus: q("#data-status"),
    statCache: q("#data-stat-cache"),
    statDb: q("#data-stat-db"),
    statAll: q("#data-stat-all"),
    clearButtons: Array.from(root.querySelectorAll("[data-clear-scope]")),
    // диалоги двойного подтверждения очистки
    modal1: q("#confirm-modal-1"),
    confirm1Title: q("#confirm-1-title"),
    confirm1Text: q("#confirm-1-text"),
    btnConfirm1Next: q("#btn-confirm-1-next"),
    modal2: q("#confirm-modal-2"),
    confirm2Title: q("#confirm-2-title"),
    confirm2Text: q("#confirm-2-text"),
    btnConfirm2Exec: q("#btn-confirm-2-exec"),
    // ссылки на элементы секции настроек приложения (config/app.json)
    appSettingsPanel: q("#app-settings-panel"),
    appSettingsStatus: q("#app-settings-status"),
    settingControls: Array.from(root.querySelectorAll("[data-setting]")),
    shazamProxyHint: q("#shazam-proxy-hint"),
  };

  let destroyed = false;
  let originalText = "";
  let busy = false;
  let pendingScope = null;
  let appSettings = {};

  // общие настройки приложения (config/app.json)

  // раскладывает объект настроек по всем контролам с data-setting
  function applyAppSettings(settings) {
    appSettings = settings && typeof settings === "object" ? settings : {};
    for (const ctrl of el.settingControls) {
      writeControlValue(ctrl, getByPath(appSettings, ctrl.dataset.setting));
    }
  }

  // показывает предупреждение по Shazam, если в сохраненном init.conf пуст proxy.list
  function updateShazamProxyHint(initConfText) {
    if (!el.shazamProxyHint) return;
    const check = validateJsonText(initConfText);
    el.shazamProxyHint.hidden = check.ok && hasInitConfProxies(check.parsed);
  }

  // загружает config/app.json через get_app_settings
  async function loadAppSettings() {
    try {
      const settings = await invoke("get_app_settings");
      if (destroyed) return;
      applyAppSettings(settings);
    } catch (err) {
      if (destroyed) return;
      setStatus(el.appSettingsStatus, "error", t("page.config.app.err_load", { err }));
    }
  }

  // единый обработчик для всех контролов настроек приложения с откатом при ошибке записи
  el.appSettingsPanel?.addEventListener("change", async (e) => {
    const ctrl = e.target.closest("[data-setting]");
    if (!ctrl) return;
    const path = ctrl.dataset.setting;
    const prevValue = getByPath(appSettings, path);
    const nextValue = readControlValue(ctrl);

    ctrl.disabled = true;
    try {
      const updated = await invoke("update_app_settings", {
        patch: buildPatch(path, nextValue),
      });
      if (destroyed) return;
      applyAppSettings(updated);
      setStatus(el.appSettingsStatus, "ok", "");
    } catch (err) {
      if (destroyed) return;
      writeControlValue(ctrl, prevValue);
      setStatus(el.appSettingsStatus, "error", t("page.config.app.err_save", { err }));
    } finally {
      if (!destroyed) {
        ctrl.disabled = false;
      }
    }
  });

  // редактор config/init.conf

  // синхронизирует прокрутку скрытой подсветки с textarea
  function syncScroll() {
    el.highlight.scrollTop = el.textarea.scrollTop;
    el.highlight.scrollLeft = el.textarea.scrollLeft;
  }

  // пересчитывает подсветку, валидацию и доступность кнопок при каждом изменении текста
  function updateEditorState() {
    const text = el.textarea.value;
    el.code.innerHTML = highlightJson(text);
    syncScroll();

    const check = validateJsonText(text);
    const dirty = text !== originalText;

    if (check.ok) {
      el.validation.dataset.status = "ok";
      el.validation.textContent = dirty ? t("page.config.validation.dirty") : t("page.config.validation.ok");
    } else {
      el.validation.dataset.status = "error";
      el.validation.textContent = check.error;
    }

    el.btnDownload.disabled = busy;
    el.btnFormat.disabled = busy || !check.ok;
    el.btnSave.disabled = busy || !check.ok || !dirty;
    el.btnReload.disabled = busy;
  }

  // читает init.conf через get_init_conf и запоминает исходный текст для отслеживания изменений
  async function loadConfig() {
    busy = true;
    updateEditorState();
    setStatus(el.status, "busy", t("page.config.status.loading"));
    try {
      const text = await invoke("get_init_conf");
      if (destroyed) return;
      originalText = text;
      el.textarea.value = text;
      updateShazamProxyHint(text);
      setStatus(el.status, "ok", "");
    } catch (err) {
      if (destroyed) return;
      setStatus(el.status, "error", t("page.config.err.load_config", { err }));
    } finally {
      busy = false;
      if (!destroyed) updateEditorState();
    }
  }

  // валидирует JSON и вызывает save_init_conf, Rust сохраняет файл и перезапускает Lampac;
  // после успеха сбрасываем кеши ленты и списков и обновляем статус
  async function saveConfig() {
    const text = el.textarea.value;
    const check = validateJsonText(text);
    if (!check.ok || busy) return;

    busy = true;
    updateEditorState();
    setStatus(el.status, "busy", t("page.config.status.saving"));

    try {
      const msg = await invoke("save_init_conf", { content: text });
      if (destroyed) return;
      originalText = text;
      updateShazamProxyHint(text);
      store.homeFeed = null;
      invalidateWatchingList();
      invalidateViewedList();
      appendLog(t("page.config.log.saved", { msg }));
      await refreshStatus();
      if (destroyed) return;
      setStatus(el.status, "ok", t("page.config.status.saved_ok"));
    } catch (err) {
      if (destroyed) return;
      setStatus(el.status, "error", t("page.config.err.save_config", { err }));
    } finally {
      busy = false;
      if (!destroyed) updateEditorState();
    }
  }

  // скачивает актуальный init.conf.default из репозитория, заменяет init.conf и перезапускает Lampac
  async function downloadDefaultConfig() {
    if (busy) return;
    if (el.downloadConfirmModal.open) el.downloadConfirmModal.close();

    busy = true;
    setClearButtonsDisabled(true);
    updateEditorState();
    setStatus(el.status, "busy", t("page.config.status.downloading"));

    try {
      const res = await invoke("download_default_init_conf");
      if (destroyed) return;
      originalText = res.content;
      el.textarea.value = res.content;
      updateShazamProxyHint(res.content);
      store.homeFeed = null;
      invalidateWatchingList();
      invalidateViewedList();
      appendLog(t("page.config.log.downloaded", { msg: res.message }));
      await refreshStatus();
      if (destroyed) return;
      setStatus(el.status, "ok", t("page.config.status.downloaded_ok"));
    } catch (err) {
      if (destroyed) return;
      const errText = String(err);
      setStatus(el.status, "error", t("page.config.err.download_config", { err: errText }));
      el.downloadErrorText.textContent = errText;
      el.downloadErrorModal.showModal();
      await refreshStatus();
    } finally {
      busy = false;
      if (!destroyed) {
        setClearButtonsDisabled(false);
        updateEditorState();
      }
    }
  }

  // переформатирует JSON с отступом в два пробела
  function formatConfig() {
    const check = validateJsonText(el.textarea.value);
    if (!check.ok) return;
    el.textarea.value = `${JSON.stringify(check.parsed, null, 2)}\n`;
    updateEditorState();
  }

  el.textarea.addEventListener("input", updateEditorState);
  el.textarea.addEventListener("scroll", syncScroll);
  // Tab вставляет два пробела, Ctrl/Cmd+S сохраняет конфиг, если он валиден и изменен
  el.textarea.addEventListener("keydown", (e) => {
    if (e.key === "Tab") {
      e.preventDefault();
      if (!document.execCommand?.("insertText", false, "  ")) {
        const start = el.textarea.selectionStart;
        const end = el.textarea.selectionEnd;
        el.textarea.setRangeText("  ", start, end, "end");
      }
      updateEditorState();
    } else if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "s") {
      e.preventDefault();
      if (!el.btnSave.disabled) saveConfig();
    }
  });

  el.btnDownload.addEventListener("click", () => {
    if (busy) return;
    el.downloadConfirmModal.showModal();
  });
  el.btnDownloadConfirm.addEventListener("click", downloadDefaultConfig);
  for (const closeBtn of root.querySelectorAll("[data-close-download-modal]")) {
    closeBtn.addEventListener("click", () => {
      if (el.downloadConfirmModal.open) el.downloadConfirmModal.close();
      if (el.downloadErrorModal.open) el.downloadErrorModal.close();
    });
  }

  el.btnFormat.addEventListener("click", formatConfig);
  el.btnReload.addEventListener("click", loadConfig);
  el.btnSave.addEventListener("click", saveConfig);

  // управление data/ и двойное подтверждение удаления

  // блокирует кнопки очистки на время выполнения операции
  function setClearButtonsDisabled(disabled) {
    for (const btn of el.clearButtons) {
      btn.disabled = disabled;
    }
  }

  // запрашивает get_data_stats и обновляет размеры cache, database и всего data/
  async function loadDataStats() {
    try {
      const s = await invoke("get_data_stats");
      if (destroyed) return;
      el.dataMeta.textContent = t("page.config.stats.meta", {
        dir: s.data_dir,
        size: fmtBytes(s.total_bytes),
        files: tp("page.config.files", s.total_files),
      });
      el.statCache.textContent = t("page.config.stats.line", {
        size: fmtBytes(s.cache.bytes),
        files: tp("page.config.files", s.cache.files),
      });
      el.statDb.textContent = t("page.config.stats.line", {
        size: fmtBytes(s.database.bytes),
        files: tp("page.config.files", s.database.files),
      });
      el.statAll.textContent = t("page.config.stats.line", {
        size: fmtBytes(s.total_bytes),
        files: tp("page.config.files", s.total_files),
      });
    } catch (err) {
      if (destroyed) return;
      el.dataMeta.textContent = t("page.config.err.read_stats", { err });
    }
  }

  // закрывает все открытые диалоги страницы
  function closeAllModals() {
    if (el.downloadConfirmModal.open) el.downloadConfirmModal.close();
    if (el.downloadErrorModal.open) el.downloadErrorModal.close();
    if (el.modal1.open) el.modal1.close();
    if (el.modal2.open) el.modal2.close();
  }

  // открывает первый шаг подтверждения для выбранной области очистки
  function startDoubleConfirm(scope) {
    const info = SCOPE_DESCRIPTIONS[scope];
    if (!info || busy) return;
    pendingScope = scope;
    el.confirm1Title.textContent = info.title;
    el.confirm1Text.textContent = info.step1;
    el.modal1.showModal();
  }

  // переход ко второй ступени подтверждения с предупреждением о необратимости
  el.btnConfirm1Next.addEventListener("click", () => {
    const info = SCOPE_DESCRIPTIONS[pendingScope];
    if (!info) return;
    el.modal1.close();
    el.confirm2Title.textContent = t("page.config.confirm.step2", {
      title: info.title,
    });
    el.confirm2Text.textContent = info.step2;
    el.modal2.showModal();
  });

  // останавливает Lampac, очищает выбранную область через clear_lampac_data и запускает сервер заново
  el.btnConfirm2Exec.addEventListener("click", async () => {
    const scope = pendingScope;
    pendingScope = null;
    el.modal2.close();
    if (!scope || busy) return;

    busy = true;
    setClearButtonsDisabled(true);
    updateEditorState();
    setStatus(el.dataStatus, "busy", t("page.config.status.clearing"));

    try {
      const msg = await invoke("clear_lampac_data", { scope });
      if (destroyed) return;
      store.homeFeed = null;
      invalidateWatchingList();
      invalidateViewedList();
      if (scope === "all") {
        notifyShazamHistoryChanged();
      }
      appendLog(t("page.config.log.data", { msg }));
      await Promise.all([refreshStatus(), loadDataStats()]);
      if (destroyed) return;
      setStatus(el.dataStatus, "ok", msg);
    } catch (err) {
      if (destroyed) return;
      setStatus(el.dataStatus, "error", t("page.config.err.clear_data", { err }));
      await refreshStatus();
    } finally {
      busy = false;
      if (!destroyed) {
        setClearButtonsDisabled(false);
        updateEditorState();
      }
    }
  });

  // отмена на любом шаге сбрасывает выбранную область и закрывает диалоги
  for (const cancelBtn of root.querySelectorAll("[data-cancel-confirm]")) {
    cancelBtn.addEventListener("click", () => {
      pendingScope = null;
      if (el.modal1.open) el.modal1.close();
      if (el.modal2.open) el.modal2.close();
    });
  }

  for (const btn of el.clearButtons) {
    btn.addEventListener("click", () => {
      startDoubleConfirm(btn.dataset.clearScope);
    });
  }

  loadAppSettings();
  loadConfig();
  loadDataStats();

  // при размонтировании помечаем страницу уничтоженной и закрываем открытые диалоги
  return () => {
    destroyed = true;
    closeAllModals();
  };
}
