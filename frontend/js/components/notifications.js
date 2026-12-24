// движок in-app уведомлений: поддержка компактных и полных карточек,
// пресетов времени жизни со стартовой паузой, SVG-таймера на кнопке закрытия,
// выборочной дедупликации по id и переноса контейнера в fullscreen (WebView2 и WebKitGTK)
import { invoke, subscribe } from "../store.js";
import { t } from "../i18n.js";

// пресеты времени жизни уведомлений:
// delayMs - стартовая пауза на 100% перед началом убывания обводки (для компактных плашек всегда 0);
// durationMs - длительность самого обратного отсчета до закрытия;
// critical (null) означает ручное закрытие без таймера
export const URGENCY_CONFIG = Object.freeze({
  trivial: Object.freeze({ delayMs: 1000, durationMs: 2200 }),
  normal: Object.freeze({ delayMs: 1500, durationMs: 5000 }),
  important: Object.freeze({ delayMs: 1500, durationMs: 9000 }),
  critical: null,
});

// лимит одновременно видимых карточек в одном стеке
const MAX_VISIBLE = 5;
// длительность анимации скрытия карточки перед удалением из DOM
const EXIT_ANIM_MS = 160;
// имена событий, которые блокируем на стеках, чтобы клики не доходили до ArtPlayer
const ISOLATED_POINTER_EVENTS = [
  "click",
  "dblclick",
  "mousedown",
  "mouseup",
  "pointerdown",
  "contextmenu",
];

// активные уведомления по id (история не хранится, при закрытии запись удаляется)
const activeEntries = new Map();
// реестр именованных фронтовых обработчиков для декларативных кнопок из Rust
const actionRegistry = new Map();

let normalHost = null;
let fullscreenHost = null;
let initialized = false;
let seqCounter = 0;

let isFullscreen = false;
let explicitFullscreen = false;
let explicitFsTarget = null;
let wasNativeFullscreen = false;
let dialogObserver = null;

// генерирует уникальный id для уведомлений без явного ключа дедупликации
function nextId() {
  seqCounter += 1;
  return `notif-${Date.now().toString(36)}-${seqCounter}`;
}

// возвращает текущий элемент нативного DOM Fullscreen API с учетом префикса WebKit
function getNativeFullscreenEl() {
  return document.fullscreenElement || document.webkitFullscreenElement || null;
}

// проверяет, создает ли элемент новый containing block, ломающий position: fixed у потомков
function hasFixedContainingBlock(el) {
  const style = window.getComputedStyle(el);
  if (style.transform && style.transform !== "none") return true;
  if (style.perspective && style.perspective !== "none") return true;
  if (style.filter && style.filter !== "none") return true;
  if (style.backdropFilter && style.backdropFilter !== "none") return true;
  if (style.contain && /(paint|layout|strict|content)/.test(style.contain)) {
    return true;
  }
  return false;
}

// находит верхний открытый модальный dialog, чтобы уведомления не прятались под его backdrop
function getTopModalDialog() {
  const dialogs = document.querySelectorAll("dialog[open]");
  for (let i = dialogs.length - 1; i >= 0; i -= 1) {
    const dlg = dialogs[i];
    let isModal = false;
    try {
      isModal = dlg.matches(":modal");
    } catch (_) {
      isModal = true;
    }
    if (isModal && !hasFixedContainingBlock(dlg)) {
      return dlg;
    }
  }
  return null;
}

// вешает перехват событий мыши на стек, чтобы взаимодействие с карточкой не ставило видео на паузу
function isolateHostEvents(host) {
  for (const evName of ISOLATED_POINTER_EVENTS) {
    host.addEventListener(evName, (e) => {
      e.stopPropagation();
    });
  }
}

// создает и настраивает DOM-контейнер стека уведомлений
function createHost(id, mode) {
  const host = document.createElement("div");
  host.id = id;
  host.className = `notif-stack notif-stack--${mode}`;
  host.dataset.mode = mode;
  host.setAttribute("role", "region");
  host.setAttribute("aria-live", "polite");
  host.setAttribute("aria-label", t("component.notifications.region_aria"));
  isolateHostEvents(host);
  return host;
}

// гарантирует существование обоих контейнеров стеков
function ensureHosts() {
  if (!normalHost) {
    const existing = document.getElementById("notif-stack-normal");
    if (existing) {
      normalHost = existing;
      normalHost.classList.add("notif-stack", "notif-stack--normal");
      normalHost.dataset.mode = "normal";
      isolateHostEvents(normalHost);
    } else {
      normalHost = createHost("notif-stack-normal", "normal");
      document.body.appendChild(normalHost);
    }
  }
  if (!fullscreenHost) {
    fullscreenHost = createHost("notif-stack-fullscreen", "fullscreen");
    fullscreenHost.hidden = true;
    document.body.appendChild(fullscreenHost);
  }
}

// обновляет aria-label стеков после инициализации локализации
function refreshHostAria() {
  const label = t("component.notifications.region_aria");
  if (normalHost) normalHost.setAttribute("aria-label", label);
  if (fullscreenHost) fullscreenHost.setAttribute("aria-label", label);
}

// вычисляет стартовую задержку и длительность таймера по пресету;
// для компактных безымянных плашек стартовая задержка всегда отключена
function resolveTiming(opts) {
  const preset = URGENCY_CONFIG[opts.urgency];
  if (!preset) {
    return { delayMs: 0, durationMs: null, totalMs: null };
  }
  const delayMs = opts.isCompact ? 0 : preset.delayMs;
  const durationMs = preset.durationMs;
  return {
    delayMs,
    durationMs,
    totalMs: delayMs + durationMs,
  };
}

// подстраивает viewBox и периметр SVG-пути под фактический размер кнопки bp-btn--sm в пикселях,
// чтобы исключить расхождения WebKitGTK/WebView2 с vector-effect: non-scaling-stroke
function syncTimerGeometry(entry) {
  if (!entry.timerSvgEl || !entry.timerPathEl || !entry.closeBtnEl) return;

  const rawW = Math.round(entry.closeBtnEl.offsetWidth);
  const rawH = Math.round(entry.closeBtnEl.offsetHeight);
  if ((!rawW || !rawH) && entry.timerPathLength > 0) return;

  const w = rawW || 28;
  const h = rawH || 28;
  const i = 0.5;
  const right = w - i;
  const bottom = h - i;
  const midX = w / 2;

  // путь идет против часовой от верха центра, чтобы рост stroke-dashoffset от 0 к длине
  // стирал обводку строго по часовой стрелке начиная с 12 часов
  entry.timerSvgEl.setAttribute("viewBox", `0 0 ${w} ${h}`);
  entry.timerPathEl.setAttribute(
    "d",
    `M ${midX} ${i} H ${i} V ${bottom} H ${right} V ${i} Z`,
  );

  let len = 0;
  try {
    len = entry.timerPathEl.getTotalLength();
  } catch (_) {}
  if (!Number.isFinite(len) || len <= 0) {
    len = 2 * (w - i * 2 + (h - i * 2));
  }

  entry.timerPathLength = len;
  entry.timerPathEl.style.strokeDasharray = String(len);
}

// вычисляет текущий strokeDashoffset с учетом фазы стартовой задержки и фазы убывания
function computeCurrentOffset(entry) {
  const len = entry.timerPathLength;
  if (!len || entry.totalMs === null || !entry.durationMs) return 0;

  const elapsedMs = Math.max(0, entry.totalMs - entry.remainingMs);
  if (elapsedMs <= entry.delayMs) return 0;

  const drainProgress = Math.min(
    1,
    Math.max(0, (elapsedMs - entry.delayMs) / entry.durationMs),
  );
  return len * drainProgress;
}

// останавливает текущий таймер и WAAPI-анимацию, фиксируя текущую позицию обводки перед cancel()
function snapshotTimer(entry) {
  if (entry.totalMs === null) return null;

  if (entry.running && entry.startedAt !== null) {
    const elapsed = performance.now() - entry.startedAt;
    entry.remainingMs = Math.max(0, entry.remainingMs - elapsed);
  }

  entry.timerGen += 1;
  entry.running = false;
  entry.startedAt = null;

  if (entry.timeoutId !== null) {
    clearTimeout(entry.timeoutId);
    entry.timeoutId = null;
  }

  // закрепляем актуальный strokeDashoffset в inline-стиле до cancel(),
  // иначе при сбросе WAAPI рамка прыгнет обратно в 100% на время exit-анимации
  if (entry.timerPathEl && entry.timerPathLength > 0) {
    entry.timerPathEl.style.strokeDashoffset = String(
      computeCurrentOffset(entry),
    );
  }

  if (entry.borderAnim) {
    try {
      entry.borderAnim.cancel();
    } catch (_) {}
    entry.borderAnim = null;
  }

  return entry.remainingMs;
}

// запускает или восстанавливает обратный отсчет с учетом стартовой задержки и остатка времени
function startTimerFromRemaining(entry) {
  if (entry.totalMs === null || entry.closing) return;
  if (entry.remainingMs <= 0) {
    dismissNotification(entry.id);
    return;
  }

  entry.timerGen += 1;
  const gen = entry.timerGen;
  const remaining = entry.remainingMs;

  if (entry.timerPathEl && typeof entry.timerPathEl.animate === "function") {
    syncTimerGeometry(entry);
    const len = entry.timerPathLength;
    const elapsedMs = Math.max(0, entry.totalMs - remaining);
    const startOffset = computeCurrentOffset(entry);

    let keyframes;
    if (elapsedMs < entry.delayMs) {
      const remDelay = entry.delayMs - elapsedMs;
      const holdOffset = Math.min(0.99, Math.max(0, remDelay / remaining));
      keyframes =
        holdOffset > 0.005
          ? [
              { strokeDashoffset: 0, offset: 0 },
              { strokeDashoffset: 0, offset: holdOffset },
              { strokeDashoffset: len, offset: 1 },
            ]
          : [
              { strokeDashoffset: 0, offset: 0 },
              { strokeDashoffset: len, offset: 1 },
            ];
    } else {
      keyframes = [
        { strokeDashoffset: startOffset, offset: 0 },
        { strokeDashoffset: len, offset: 1 },
      ];
    }

    entry.timerPathEl.style.strokeDashoffset = String(startOffset);
    const anim = entry.timerPathEl.animate(keyframes, {
      duration: remaining,
      easing: "linear",
      fill: "forwards",
    });
    entry.borderAnim = anim;
    anim.onfinish = () => {
      if (entry.timerGen !== gen || entry.closing) return;
      entry.remainingMs = 0;
      entry.running = false;
      entry.startedAt = null;
      dismissNotification(entry.id);
    };

    if (entry.hovered) {
      anim.pause();
      entry.running = false;
      entry.startedAt = null;
    } else {
      entry.running = true;
      entry.startedAt = performance.now();
    }
    return;
  }

  // фолбэк и таймер для компактных плашек без кнопки закрытия
  if (entry.hovered) {
    entry.running = false;
    entry.startedAt = null;
    return;
  }

  entry.running = true;
  entry.startedAt = performance.now();
  entry.timeoutId = setTimeout(() => {
    if (entry.timerGen !== gen || entry.closing) return;
    entry.remainingMs = 0;
    entry.running = false;
    entry.startedAt = null;
    dismissNotification(entry.id);
  }, remaining);
}

// ставит таймер и обводку карточки на паузу при наведении курсора
function pauseEntry(entry) {
  if (entry.hovered || entry.closing) return;
  entry.hovered = true;
  if (entry.totalMs === null) return;

  if (entry.running && entry.startedAt !== null) {
    const elapsed = performance.now() - entry.startedAt;
    entry.remainingMs = Math.max(0, entry.remainingMs - elapsed);
  }
  entry.running = false;
  entry.startedAt = null;

  if (entry.borderAnim) {
    try {
      entry.borderAnim.pause();
    } catch (_) {}
  }
  if (entry.timeoutId !== null) {
    clearTimeout(entry.timeoutId);
    entry.timeoutId = null;
  }
}

// возобновляет таймер и обводку карточки после ухода курсора
function resumeEntry(entry) {
  if (!entry.hovered || entry.closing) return;
  entry.hovered = false;
  if (entry.totalMs === null) return;

  if (entry.remainingMs <= 0) {
    dismissNotification(entry.id);
    return;
  }

  if (entry.borderAnim) {
    try {
      entry.running = true;
      entry.startedAt = performance.now();
      entry.borderAnim.play();
      return;
    } catch (_) {
      // если движок сбросил анимацию, пересоздаем ее с сохраненного остатка
      entry.borderAnim = null;
    }
  }

  startTimerFromRemaining(entry);
}

// переносит DOM-контейнер normalHost в новый родитель с сохранением прогресса всех WAAPI-таймеров
function reparentNormalHost(targetParent) {
  if (!normalHost || normalHost.parentElement === targetParent) return;

  const normalEntries = [];
  for (const entry of activeEntries.values()) {
    if (entry.hostMode === "normal" && !entry.closing) {
      snapshotTimer(entry);
      normalEntries.push(entry);
    }
  }

  targetParent.appendChild(normalHost);

  for (const entry of normalEntries) {
    entry.hovered = false;
    startTimerFromRemaining(entry);
  }
}

// синхронизирует родителя normalHost с открытым модальным dialog, когда приложение не в fullscreen
function syncNormalHostParent() {
  if (!normalHost || isFullscreen) return;
  const target = getTopModalDialog() || document.body;
  reparentNormalHost(target);
}

// вытесняет самые старые не-critical карточки в указанном стеке при превышении лимита
function enforceStackLimit(hostMode, reserveSlot = 0) {
  const entries = [];
  for (const entry of activeEntries.values()) {
    if (entry.hostMode === hostMode && !entry.closing) {
      entries.push(entry);
    }
  }

  let overflow = entries.length + reserveSlot - MAX_VISIBLE;
  if (overflow <= 0) return;

  for (const entry of entries) {
    if (overflow <= 0) break;
    if (entry.urgency === "critical") continue;
    removeEntryImmediately(entry);
    overflow -= 1;
  }
}

// переносит уведомления, полученные в fullscreen, в обычный стек без анимации появления
function migrateFullscreenEntriesToNormal() {
  const toMigrate = [];
  for (const entry of activeEntries.values()) {
    if (entry.hostMode === "fullscreen" && !entry.closing) {
      toMigrate.push(entry);
    }
  }
  if (toMigrate.length === 0) return;

  for (const entry of toMigrate) {
    snapshotTimer(entry);
    // снимаем классы анимаций, чтобы карточка оказалась снизу справа мгновенно
    entry.el.classList.remove("notif-card--enter", "notif-card--pulse");
    entry.hostMode = "normal";
    entry.hovered = false;
    normalHost.appendChild(entry.el);
    startTimerFromRemaining(entry);
  }

  enforceStackLimit("normal", 0);
}

// синхронизирует видимость и расположение обоих контейнеров при входе и выходе из fullscreen
function updateFullscreenLayout() {
  ensureHosts();

  const nativeFsEl = getNativeFullscreenEl();
  const nextActive = Boolean(nativeFsEl || explicitFullscreen);
  const mountTarget = nativeFsEl || explicitFsTarget || document.body;

  if (nextActive) {
    if (!isFullscreen) {
      isFullscreen = true;
      // уведомления из обычного режима не показываются поверх полноэкранного плеера
      normalHost.hidden = true;
      fullscreenHost.hidden = false;
    }

    if (fullscreenHost.parentElement !== mountTarget) {
      const fsEntries = [];
      for (const entry of activeEntries.values()) {
        if (entry.hostMode === "fullscreen" && !entry.closing) {
          snapshotTimer(entry);
          fsEntries.push(entry);
        }
      }
      mountTarget.appendChild(fullscreenHost);
      for (const entry of fsEntries) {
        entry.hovered = false;
        startTimerFromRemaining(entry);
      }
    }
    return;
  }

  if (isFullscreen) {
    isFullscreen = false;
    fullscreenHost.hidden = true;
    if (fullscreenHost.parentElement !== document.body) {
      document.body.appendChild(fullscreenHost);
    }
    syncNormalHostParent();
    normalHost.hidden = false;
    // все активные карточки из fullscreen переносим в правый нижний угол без анимации
    migrateFullscreenEntriesToNormal();
  }
}

// обрабатывает нативное событие fullscreenchange браузера/WebView
function handleNativeFullscreenChange() {
  const nativeEl = getNativeFullscreenEl();
  if (nativeEl) {
    wasNativeFullscreen = true;
  } else if (wasNativeFullscreen) {
    wasNativeFullscreen = false;
    explicitFullscreen = false;
    explicitFsTarget = null;
  }
  updateFullscreenLayout();
}

// приводит входные параметры (строку или объект) к нормализованной конфигурации уведомления
function normalizeOptions(input) {
  if (typeof input === "string") {
    const text = input.trim();
    if (!text) return null;
    return {
      id: null,
      message: text,
      title: "",
      description: "",
      image: "",
      imageAlt: "",
      actions: [],
      urgency: "trivial",
      isCompact: true,
      variant: "",
      className: "",
      vars: null,
    };
  }

  if (!input || typeof input !== "object") return null;

  const message = typeof input.message === "string" ? input.message.trim() : "";
  const title = typeof input.title === "string" ? input.title.trim() : "";
  const description =
    typeof input.description === "string" ? input.description.trim() : "";
  const image = typeof input.image === "string" ? input.image.trim() : "";
  const imageAlt =
    typeof input.imageAlt === "string" ? input.imageAlt.trim() : "";
  const actions = Array.isArray(input.actions)
    ? input.actions.filter(
        (a) => a && typeof a.label === "string" && a.label.trim(),
      )
    : [];

  if (!message && !title && !description && !image && actions.length === 0) {
    return null;
  }

  // безымянный компактный режим включается, когда передан только короткий message
  const isCompact =
    Boolean(message) &&
    !title &&
    !description &&
    !image &&
    actions.length === 0;

  let urgency =
    typeof input.urgency === "string" && input.urgency in URGENCY_CONFIG
      ? input.urgency
      : isCompact
        ? "trivial"
        : actions.length > 0
          ? "important"
          : "normal";

  // для карточек с кнопками поднимаем минимальный пресет до important, чтобы кнопки не убегали
  if (actions.length > 0 && (urgency === "trivial" || urgency === "normal")) {
    urgency = "important";
  }

  return {
    id:
      typeof input.id === "string" && input.id.trim() ? input.id.trim() : null,
    message,
    title,
    description,
    image,
    imageAlt,
    actions,
    urgency,
    isCompact,
    variant: typeof input.variant === "string" ? input.variant.trim() : "",
    className:
      typeof input.className === "string" ? input.className.trim() : "",
    vars: input.vars && typeof input.vars === "object" ? input.vars : null,
  };
}

// собирает публичный хендл для программного управления конкретным уведомлением
function createHandle(id) {
  return {
    id,
    dismiss() {
      dismissNotification(id);
    },
    update(patch) {
      return updateNotification(id, patch);
    },
    setAction(index, patch) {
      const entry = activeEntries.get(id);
      if (!entry || entry.closing) return false;
      const btn = entry.actionButtons[index];
      if (!btn || !patch || typeof patch !== "object") return false;
      if (typeof patch.label === "string") btn.textContent = patch.label;
      if (typeof patch.disabled === "boolean") btn.disabled = patch.disabled;
      if (typeof patch.primary === "boolean") {
        btn.classList.toggle("bp-btn--primary", patch.primary);
      }
      return true;
    },
  };
}

// выполняет действие кнопки (JS-коллбек или декларативное действие из Rust)
async function executeAction(action, handle, event) {
  try {
    if (typeof action.onClick === "function") {
      await action.onClick(handle, event);
    } else if (action.type === "route" && typeof action.hash === "string") {
      const target = action.hash.startsWith("#")
        ? action.hash
        : `#${action.hash}`;
      window.location.hash = target;
    } else if (
      action.type === "command" &&
      typeof action.command === "string"
    ) {
      await invoke(action.command, action.args ?? {});
    } else if (action.type === "action" && typeof action.name === "string") {
      const fn = actionRegistry.get(action.name);
      if (typeof fn === "function") {
        await fn(action.payload, handle, event);
      }
    }
  } catch (err) {
    console.error("[notifications] action handler failed:", err);
  }

  // по умолчанию клик по кнопке не закрывает уведомление, если явно не указан dismiss: true
  if (action.dismiss === true) {
    handle.dismiss();
  }
}

// создает родную кнопку закрытия bp-btn bp-btn--sm как в модальных окнах,
// оборачивая ее контейнером для наложения SVG-рамки обратного отсчета
function buildCloseButton(id, timed) {
  const wrap = document.createElement("span");
  wrap.className = "notif-card__close-wrap";
  wrap.dataset.slot = "close";

  const btn = document.createElement("button");
  btn.type = "button";
  btn.className = "bp-btn bp-btn--sm";
  const closeLabel = t("component.notifications.close_aria");
  btn.setAttribute("aria-label", closeLabel);
  btn.title = closeLabel;
  btn.textContent = "✕";

  btn.addEventListener("click", (e) => {
    e.stopPropagation();
    dismissNotification(id);
  });

  wrap.appendChild(btn);

  let timerSvgEl = null;
  let timerPathEl = null;
  if (timed) {
    const svgNs = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(svgNs, "svg");
    svg.setAttribute("class", "notif-card__timer");
    svg.setAttribute("aria-hidden", "true");

    const path = document.createElementNS(svgNs, "path");
    path.setAttribute("class", "notif-card__timer-path");
    svg.appendChild(path);
    wrap.appendChild(svg);
    timerSvgEl = svg;
    timerPathEl = path;
  }

  return { closeWrap: wrap, closeBtn: btn, timerSvgEl, timerPathEl };
}

// применяет пользовательские CSS-переменные и вариант оформления к корневому элементу карточки
function applyCustomStyling(el, opts, prevVarKeys) {
  for (const key of prevVarKeys) {
    el.style.removeProperty(key);
  }
  prevVarKeys.length = 0;

  if (opts.variant) {
    el.dataset.variant = opts.variant;
  } else {
    delete el.dataset.variant;
  }

  if (opts.vars) {
    for (const [k, v] of Object.entries(opts.vars)) {
      if (k.startsWith("--") && v != null) {
        el.style.setProperty(k, String(v));
        prevVarKeys.push(k);
      }
    }
  }
}

// заполняет DOM-содержимое карточки на базе bp-panel (как в модальном окне title.html)
function renderEntryContent(entry, opts) {
  const el = entry.el;
  el.innerHTML = "";
  entry.closeBtnEl = null;
  entry.timerSvgEl = null;
  entry.timerPathEl = null;
  entry.timerPathLength = 0;
  entry.actionButtons = [];

  el.className = "notif-card bp-panel";
  if (opts.isCompact) el.classList.add("notif-card--compact");
  if (opts.className) {
    for (const cls of opts.className.split(/\s+/)) {
      if (cls) el.classList.add(cls);
    }
  }

  el.dataset.slot = "root";
  el.dataset.mode = opts.isCompact ? "compact" : "full";
  el.dataset.urgency = opts.urgency;
  el.setAttribute("role", opts.urgency === "critical" ? "alert" : "status");
  applyCustomStyling(el, opts, entry.appliedVarKeys);

  // компактная безымянная плашка: только текст, закрывается кликом по самой плашке
  if (opts.isCompact) {
    const body = document.createElement("div");
    body.className = "bp-panel-body notif-card__compact-body";
    const msg = document.createElement("span");
    msg.className = "notif-card__message";
    msg.dataset.slot = "message";
    msg.textContent = opts.message;
    body.appendChild(msg);
    el.appendChild(body);
    return;
  }

  const timed = URGENCY_CONFIG[opts.urgency] !== null;
  const { closeWrap, closeBtn, timerSvgEl, timerPathEl } = buildCloseButton(
    entry.id,
    timed,
  );
  entry.closeBtnEl = closeBtn;
  entry.timerSvgEl = timerSvgEl;
  entry.timerPathEl = timerPathEl;

  // если есть заголовок, выводим шапку bp-panel-head с заголовком и кнопкой закрытия
  if (opts.title) {
    const head = document.createElement("div");
    head.className = "bp-panel-head notif-card__head";

    const titleEl = document.createElement("span");
    titleEl.className = "bp-panel-title notif-card__title";
    titleEl.dataset.slot = "title";
    titleEl.textContent = opts.title;

    head.appendChild(titleEl);
    head.appendChild(closeWrap);
    el.appendChild(head);
  }

  const hasBodyContent = Boolean(
    opts.image || opts.description || opts.message,
  );
  if (hasBodyContent || !opts.title) {
    const body = document.createElement("div");
    body.className = "bp-panel-body notif-card__body";
    body.dataset.slot = "body";

    if (opts.image) {
      const media = document.createElement("div");
      media.className = "notif-card__media";
      media.dataset.slot = "image";

      const img = document.createElement("img");
      img.className = "notif-card__img bp-img--cover";
      img.src = opts.image;
      img.alt = opts.imageAlt || opts.title || "";
      img.loading = "eager";
      img.decoding = "async";
      img.addEventListener("error", () => {
        media.hidden = true;
      });

      media.appendChild(img);
      body.appendChild(media);
    }

    if (opts.description || opts.message) {
      const textWrap = document.createElement("div");
      textWrap.className = "notif-card__text";

      if (opts.description) {
        const descEl = document.createElement("div");
        descEl.className = "notif-card__desc";
        descEl.dataset.slot = "description";
        descEl.textContent = opts.description;
        textWrap.appendChild(descEl);
      } else if (opts.message) {
        const msgEl = document.createElement("div");
        msgEl.className = "notif-card__message";
        msgEl.dataset.slot = "message";
        msgEl.textContent = opts.message;
        textWrap.appendChild(msgEl);
      }

      body.appendChild(textWrap);
    }

    // если заголовка нет, крестик размещается в правом верхнем углу тела карточки
    if (!opts.title) {
      body.appendChild(closeWrap);
    }

    el.appendChild(body);
  }

  // нижняя панель действий bp-panel-foot рендерится только при наличии кнопок
  if (opts.actions.length > 0) {
    const foot = document.createElement("div");
    foot.className = "bp-panel-foot notif-card__foot";
    foot.dataset.slot = "actions";

    const cluster = document.createElement("div");
    cluster.className = "bp-cluster bp-gap-2";

    const handle = createHandle(entry.id);
    for (const action of opts.actions) {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "bp-btn bp-btn--sm notif-card__action";
      if (action.primary) btn.classList.add("bp-btn--primary");
      btn.textContent = action.label;
      btn.addEventListener("click", (e) => {
        e.stopPropagation();
        executeAction(action, handle, e);
      });
      cluster.appendChild(btn);
      entry.actionButtons.push(btn);
    }

    foot.appendChild(cluster);
    el.appendChild(foot);
  }
}

// мгновенно удаляет запись из DOM и памяти без анимации
function removeEntryImmediately(entry) {
  entry.closing = true;
  snapshotTimer(entry);
  activeEntries.delete(entry.id);
  entry.el.remove();
}

// перезапускает легкий визуальный импульс при обновлении существующего уведомления по id
function triggerUpdatePulse(el) {
  el.classList.remove("notif-card--pulse");
  // принудительный reflow нужен, чтобы повторный клик снова проиграл CSS-анимацию
  void el.offsetWidth;
  el.classList.add("notif-card--pulse");
}

// показывает новое уведомление или обновляет существующее при совпадении id
export function notify(optionsOrMessage) {
  ensureHosts();

  const opts = normalizeOptions(optionsOrMessage);
  if (!opts) return null;

  const id = opts.id || nextId();
  const targetMode = isFullscreen ? "fullscreen" : "normal";
  const targetHost = targetMode === "fullscreen" ? fullscreenHost : normalHost;

  if (targetMode === "normal") {
    syncNormalHostParent();
  }

  const existing = activeEntries.get(id);
  if (existing && !existing.closing) {
    snapshotTimer(existing);
    const timing = resolveTiming(opts);
    existing.opts = opts;
    existing.urgency = opts.urgency;
    existing.delayMs = timing.delayMs;
    existing.durationMs = timing.durationMs;
    existing.totalMs = timing.totalMs;
    existing.remainingMs = timing.totalMs;

    if (existing.hostMode !== targetMode) {
      existing.hostMode = targetMode;
      existing.hovered = false;
      targetHost.appendChild(existing.el);
      enforceStackLimit(targetMode, 0);
    }

    renderEntryContent(existing, opts);
    triggerUpdatePulse(existing.el);
    startTimerFromRemaining(existing);
    return createHandle(id);
  }

  enforceStackLimit(targetMode, 1);

  const timing = resolveTiming(opts);
  const el = document.createElement("article");
  const entry = {
    id,
    el,
    opts,
    urgency: opts.urgency,
    hostMode: targetMode,
    delayMs: timing.delayMs,
    durationMs: timing.durationMs,
    totalMs: timing.totalMs,
    remainingMs: timing.totalMs,
    running: false,
    startedAt: null,
    hovered: false,
    closing: false,
    timerGen: 0,
    timeoutId: null,
    borderAnim: null,
    closeBtnEl: null,
    timerSvgEl: null,
    timerPathEl: null,
    timerPathLength: 0,
    actionButtons: [],
    appliedVarKeys: [],
  };

  el.addEventListener("mouseenter", () => pauseEntry(entry));
  el.addEventListener("mouseleave", () => resumeEntry(entry));
  el.addEventListener("click", (e) => {
    // закрытие по клику на саму карточку работает только для компактных безымянных плашек
    if (!entry.opts.isCompact) return;
    e.stopPropagation();
    dismissNotification(entry.id);
  });

  renderEntryContent(entry, opts);
  el.classList.add("notif-card--enter");
  el.addEventListener(
    "animationend",
    (e) => {
      if (
        e.animationName === "notif-enter-up" ||
        e.animationName === "notif-enter-down"
      ) {
        el.classList.remove("notif-card--enter");
      }
    },
    { passive: true },
  );

  activeEntries.set(id, entry);
  targetHost.appendChild(el);
  startTimerFromRemaining(entry);

  return createHandle(id);
}

// обновляет существующее активное уведомление, объединяя переданные поля с текущими
export function updateNotification(id, patch) {
  const existing = activeEntries.get(id);
  if (!existing || existing.closing || !patch || typeof patch !== "object") {
    return null;
  }

  const merged = {
    id,
    message:
      patch.message !== undefined ? patch.message : existing.opts.message,
    title: patch.title !== undefined ? patch.title : existing.opts.title,
    description:
      patch.description !== undefined
        ? patch.description
        : existing.opts.description,
    image: patch.image !== undefined ? patch.image : existing.opts.image,
    imageAlt:
      patch.imageAlt !== undefined ? patch.imageAlt : existing.opts.imageAlt,
    actions:
      patch.actions !== undefined ? patch.actions : existing.opts.actions,
    urgency:
      patch.urgency !== undefined ? patch.urgency : existing.opts.urgency,
    variant:
      patch.variant !== undefined ? patch.variant : existing.opts.variant,
    className:
      patch.className !== undefined ? patch.className : existing.opts.className,
    vars: patch.vars !== undefined ? patch.vars : existing.opts.vars,
  };

  return notify(merged);
}

// плавно закрывает уведомление по id и удаляет его из DOM и памяти
export function dismissNotification(id) {
  const entry = activeEntries.get(id);
  if (!entry || entry.closing) return;

  entry.closing = true;
  snapshotTimer(entry);
  activeEntries.delete(id);

  entry.el.classList.remove("notif-card--enter", "notif-card--pulse");
  entry.el.classList.add("notif-card--exit");

  setTimeout(() => {
    entry.el.remove();
  }, EXIT_ANIM_MS);
}

// мгновенно очищает все активные уведомления в обоих стеках
export function clearNotifications() {
  for (const entry of Array.from(activeEntries.values())) {
    removeEntryImmediately(entry);
  }
}

// регистрирует именованный фронтовый обработчик для декларативных кнопок из Rust
export function registerNotificationAction(name, handler) {
  if (typeof name !== "string" || !name || typeof handler !== "function") {
    return () => {};
  }
  actionRegistry.set(name, handler);
  return () => {
    if (actionRegistry.get(name) === handler) {
      actionRegistry.delete(name);
    }
  };
}

// вызывается из player.js для синхронизации полноэкранного режима ArtPlayer и окна Tauri
export function setNotificationFullscreen(active, targetEl = null) {
  explicitFullscreen = Boolean(active);
  explicitFsTarget = explicitFullscreen ? targetEl || null : null;
  updateFullscreenLayout();
}

// принимает события app-notify, проброшенные через store.js из src-tauri/src/notify.rs
function handleBackendPayload(payload) {
  if (!payload || typeof payload !== "object") return;
  if (payload.dismiss === true && typeof payload.id === "string") {
    dismissNotification(payload.id);
    return;
  }
  notify(payload);
}

// инициализирует контейнеры уведомлений, слушатели fullscreen, observer модальных dialog и подписку на store
export function initNotifications() {
  ensureHosts();
  refreshHostAria();
  if (initialized) return;
  initialized = true;

  document.addEventListener("fullscreenchange", handleNativeFullscreenChange);
  document.addEventListener(
    "webkitfullscreenchange",
    handleNativeFullscreenChange,
  );

  // отслеживаем открытие/закрытие модальных dialog (например player-modal),
  // чтобы переносить обычный стек поверх backdrop и возвращать его в body
  dialogObserver = new MutationObserver(() => {
    syncNormalHostParent();
  });
  dialogObserver.observe(document.body, {
    subtree: true,
    childList: true,
    attributes: true,
    attributeFilter: ["open"],
  });

  subscribe("notify", handleBackendPayload);
  updateFullscreenLayout();
}
