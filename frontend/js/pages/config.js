// редактор config/init.conf: читает и сохраняет файл через get_init_conf и save_init_conf,
// проверяет JSON и запрещает комментарии, а также управляет очисткой data/ через get_data_stats и clear_lampac_data
import {
  store,
  invoke,
  appendLog,
  refreshStatus,
  invalidateWatchingList,
  invalidateViewedList,
} from "../store.js";
import { setStatus } from "../utils/media.js";

// экранирует спецсимволы перед вставкой текста в html-подсветку
function escapeHtml(str) {
  return str.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
}

// переводит байты в читаемый формат B/KB/MB/GB
function fmtBytes(bytes) {
  const b = Number(bytes || 0);
  if (b < 1024) return `${b} B`;
  if (b < 1024 * 1024) return `${(b / 1024).toFixed(1)} KB`;
  if (b < 1024 * 1024 * 1024) return `${(b / (1024 * 1024)).toFixed(2)} MB`;
  return `${(b / (1024 * 1024 * 1024)).toFixed(2)} GB`;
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
    return { ok: false, error: "Файл пуст — ожидается JSON-объект { ... }" };
  }

  const comment = findJsonComment(text);
  if (comment) {
    return {
      ok: false,
      error: `Комментарии (${comment.kind}) не поддерживаются в init.conf — строка ${comment.line}, столбец ${comment.col}`,
    };
  }

  try {
    const parsed = JSON.parse(text);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return {
        ok: false,
        error: "Корнем init.conf должен быть JSON-объект { ... }",
      };
    }
    return { ok: true, parsed };
  } catch (err) {
    return { ok: false, error: `Ошибка синтаксиса JSON: ${err.message}` };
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
    title: "Очистка кэша (data/cache)",
    step1:
      "Будут удалены все временные файлы из data/cache. История просмотров и тайминги не пострадают.",
    step2: "Точно очистить data/cache и перезапустить Lampac?",
  },
  database: {
    title: "Удаление базы данных (data/database)",
    step1:
      "Будут удалены все файлы из data/database: тайминги TimeCode, «Смотрю сейчас» и «Просмотрено».",
    step2:
      "Подтвердите удаление data/database. Вся история просмотров и тайминги будут потеряны.",
  },
  all: {
    title: "Полная очистка data/",
    step1:
      "Будут удалены все данные из data/ (включая cache и database). Ваш config/init.conf останется нетронутым.",
    step2:
      "Подтвердите полное удаление содержимого data/. Восстановить данные будет невозможно.",
  },
};

// монтирует страницу и возвращает функцию очистки; все асинхронные ответы проверяют флаг destroyed
export function mount(root) {
  const q = (sel) => root.querySelector(sel);
  const el = {
    meta: q("#config-meta"),
    btnFormat: q("#btn-config-format"),
    btnReload: q("#btn-config-reload"),
    btnSave: q("#btn-config-save"),
    validation: q("#config-validation"),
    status: q("#config-status"),
    highlight: q("#config-highlight"),
    code: q("#config-code"),
    textarea: q("#config-textarea"),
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
  };

  let destroyed = false;
  let originalText = "";
  let busy = false;
  let pendingScope = null;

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
      el.validation.textContent = dirty
        ? "JSON валиден · есть несохраненные изменения"
        : "JSON валиден";
    } else {
      el.validation.dataset.status = "error";
      el.validation.textContent = check.error;
    }

    el.btnFormat.disabled = busy || !check.ok;
    el.btnSave.disabled = busy || !check.ok || !dirty;
    el.btnReload.disabled = busy;
  }

  // читает init.conf через get_init_conf и запоминает исходный текст для отслеживания изменений
  async function loadConfig() {
    busy = true;
    updateEditorState();
    setStatus(el.status, "busy", "Читаю config/init.conf...");
    try {
      const text = await invoke("get_init_conf");
      if (destroyed) return;
      originalText = text;
      el.textarea.value = text;
      setStatus(el.status, "ok", "");
    } catch (err) {
      if (destroyed) return;
      setStatus(el.status, "error", `Не удалось загрузить init.conf: ${err}`);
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
    setStatus(el.status, "busy", "Сохраняю init.conf и перезапускаю Lampac...");

    try {
      const msg = await invoke("save_init_conf", { content: text });
      if (destroyed) return;
      originalText = text;
      store.homeFeed = null;
      invalidateWatchingList();
      invalidateViewedList();
      appendLog(`[config] init.conf сохранен · ${msg}`);
      await refreshStatus();
      if (destroyed) return;
      setStatus(el.status, "ok", "Конфиг сохранен, Lampac перезапущен.");
    } catch (err) {
      if (destroyed) return;
      setStatus(el.status, "error", `Ошибка сохранения: ${err}`);
    } finally {
      busy = false;
      if (!destroyed) updateEditorState();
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
      el.dataMeta.textContent = `${s.data_dir} · ${fmtBytes(s.total_bytes)} (${s.total_files} файлов)`;
      el.statCache.textContent = `${fmtBytes(s.cache.bytes)} · ${s.cache.files} файлов`;
      el.statDb.textContent = `${fmtBytes(s.database.bytes)} · ${s.database.files} файлов`;
      el.statAll.textContent = `${fmtBytes(s.total_bytes)} · ${s.total_files} файлов`;
    } catch (err) {
      if (destroyed) return;
      el.dataMeta.textContent = `Ошибка чтения data/: ${err}`;
    }
  }

  // закрывает оба диалога подтверждения
  function closeConfirmModals() {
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
    el.confirm2Title.textContent = `${info.title} — шаг 2 из 2`;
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
    setStatus(
      el.dataStatus,
      "busy",
      "Останавливаю Lampac, очищаю данные и запускаю сервер...",
    );

    try {
      const msg = await invoke("clear_lampac_data", { scope });
      if (destroyed) return;
      store.homeFeed = null;
      invalidateWatchingList();
      invalidateViewedList();
      appendLog(`[data] ${msg}`);
      await Promise.all([refreshStatus(), loadDataStats()]);
      if (destroyed) return;
      setStatus(el.dataStatus, "ok", msg);
    } catch (err) {
      if (destroyed) return;
      setStatus(el.dataStatus, "error", `Ошибка очистки: ${err}`);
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
      closeConfirmModals();
    });
  }

  for (const btn of el.clearButtons) {
    btn.addEventListener("click", () => {
      startDoubleConfirm(btn.dataset.clearScope);
    });
  }

  loadConfig();
  loadDataStats();

  // при размонтировании помечаем страницу уничтоженной и закрываем открытые диалоги
  return () => {
    destroyed = true;
    closeConfirmModals();
  };
}
