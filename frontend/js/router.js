// hash-роутер SPA: загружает html-шаблоны и модули страниц, вызывает mount/unmount,
// восстанавливает позицию скролла и обрабатывает deep-link переходы; подписан на статус Lampac из store.js
import { initStore, subscribe, store, invoke } from "./store.js";
import { initI18n, applyI18n, t } from "./i18n.js";
import { initNotifications, notify } from "./components/notifications.js";
import { initShazamHistory } from "./components/shazam-history.js";

const viewEl = document.getElementById("view");
const serverBadgeEl = document.getElementById("global-server-state");
const searchFormEl = document.querySelector("#global-search-form");
const searchInputEl = document.querySelector("#global-search-input");
const scrollTopBtnEl = document.querySelector("#btn-scroll-top");

const templateCache = new Map();
const scrollPositions = new Map();

let currentUnmount = null;
let navSeq = 0;
let currentHash = null;
let navStack = [];
let navIdx = -1;
let backRequested = false;
let cancelScrollRestore = null;

// приводит пустой хеш "#" к корневому маршруту "#/"
function normalizedHash() {
  const raw = window.location.hash || "#/";
  return raw === "#" ? "#/" : raw;
}

// возврат назад с фолбэком на главную, если в истории браузера нет предыдущей записи
export function goBack() {
  backRequested = true;
  if (window.history.length > 1) {
    window.history.back();
  } else {
    window.location.hash = "#/";
  }
}

// открывает ссылку с атрибутом data-external во внешнем приложении ОС через Rust (external.rs)
function handleExternalLink(e) {
  const link = e.target?.closest?.("a[data-external]");
  if (!link) return false;

  e.preventDefault();
  const rawHref = (link.getAttribute("href") || "").trim();
  if (!rawHref || rawHref === "#") return true;

  invoke("open_external_url", { url: rawHref }).catch((err) => {
    notify(String(err));
  });
  return true;
}

// единый обработчик кнопок с data-nav="back", data-nav="root" и внешних ссылок data-external
document.addEventListener("click", (e) => {
  if (handleExternalLink(e)) return;

  const backBtn = e.target?.closest?.('[data-nav="back"]');
  if (backBtn) {
    e.preventDefault();
    goBack();
  }

  const rootBtn = e.target?.closest?.('[data-nav="root"]');
  if (rootBtn) {
    e.preventDefault();
    store.rootTab = "feed";
    if (normalizedHash() === "#/") {
      navigate();
    } else {
      window.location.hash = "#/";
    }
  }
});

// перехватываем среднюю кнопку мыши на data-external, чтобы WebView не открывал новое окно
document.addEventListener("auxclick", (e) => {
  if (e.button !== 1) return;
  handleExternalLink(e);
});

// моментальный скролл наверх по кнопке в шапке с отменой отложенного восстановления
if (scrollTopBtnEl) {
  scrollTopBtnEl.addEventListener("click", () => {
    if (cancelScrollRestore) cancelScrollRestore();
    window.scrollTo(0, 0);
  });
}

// запоминаем позицию скролла для текущего адреса
window.addEventListener(
  "scroll",
  () => {
    if (currentHash && !cancelScrollRestore) {
      scrollPositions.set(currentHash, window.scrollY);
    }
  },
  { passive: true },
);

// удерживает скролл у сохраненной позиции, пока контент дорисовывается,
// и прекращает попытки при любом пользовательском вводе или через 1.5с
function restoreScrollPosition(targetY) {
  if (cancelScrollRestore) cancelScrollRestore();
  if (!targetY || targetY <= 0) {
    window.scrollTo(0, 0);
    return;
  }

  let finished = false;
  let observer = null;
  let timer = null;

  const stop = () => {
    if (finished) return;
    finished = true;
    cancelScrollRestore = null;
    if (observer) observer.disconnect();
    if (timer) clearTimeout(timer);
    window.removeEventListener("wheel", stop);
    window.removeEventListener("touchstart", stop);
    window.removeEventListener("pointerdown", stop);
  };

  const tryScroll = () => {
    if (finished) return;
    window.scrollTo(0, targetY);
    const maxScroll = document.documentElement.scrollHeight - window.innerHeight;
    if (maxScroll >= targetY - 4 || Math.abs(window.scrollY - targetY) <= 4) {
      stop();
    }
  };

  cancelScrollRestore = stop;
  window.addEventListener("wheel", stop, { passive: true, once: true });
  window.addEventListener("touchstart", stop, { passive: true, once: true });
  window.addEventListener("pointerdown", stop, { passive: true, once: true });

  observer = new MutationObserver(() => requestAnimationFrame(tryScroll));
  observer.observe(viewEl, { childList: true, subtree: true });

  requestAnimationFrame(tryScroll);
  timer = setTimeout(() => {
    tryScroll();
    stop();
  }, 1500);
}

// разбирает hash в имя страницы и параметры маршрута (q, mediaType, id)
function resolveRoute() {
  const raw = window.location.hash.replace(/^#/, "") || "/";
  const qIdx = raw.indexOf("?");
  const path = qIdx === -1 ? raw : raw.slice(0, qIdx);
  const query = new URLSearchParams(qIdx === -1 ? "" : raw.slice(qIdx + 1));

  if (path === "" || path === "/") {
    return { name: "root", params: {} };
  }
  if (path === "/update") {
    return { name: "update", params: {} };
  }
  if (path === "/search") {
    return { name: "search", params: { q: query.get("q") || "" } };
  }

  if (path === "/config") {
    return { name: "config", params: {} };
  }

  const titleMatch = path.match(/^\/title\/(movie|tv)\/(\d+)$/);
  if (titleMatch) {
    return {
      name: "title",
      params: {
        mediaType: titleMatch[1],
        id: Number(titleMatch[2]),
      },
    };
  }

  const personMatch = path.match(/^\/person\/(\d+)$/);
  if (personMatch) {
    return {
      name: "person",
      params: { id: Number(personMatch[1]) },
    };
  }

  return { name: "root", params: {} };
}

// валидирует пейлоад deep-link из Rust и переводит его в hash-маршрут SPA
function deepLinkToHash(target) {
  if (!target || typeof target !== "object") return null;
  const id = Number(target.id);
  if (!Number.isSafeInteger(id) || id <= 0 || id > 9_999_999_999) return null;

  if (target.kind === "movie" || target.kind === "tv") {
    return `#/title/${target.kind}/${id}`;
  }
  if (target.kind === "person") {
    return `#/person/${id}`;
  }
  return null;
}

// переходит по deep-link, не перезагружая уже открытую страницу
function openDeepLink(target) {
  const targetHash = deepLinkToHash(target);
  if (!targetHash) return;
  if (normalizedHash() === targetHash) return;
  window.location.hash = targetHash;
}

// подсвечивает активный пункт навигации атрибутом aria-current
function updateActiveNav(routeName) {
  for (const link of document.querySelectorAll("nav a[data-route]")) {
    if (link.dataset.route === routeName) {
      link.setAttribute("aria-current", "page");
    } else {
      link.removeAttribute("aria-current");
    }
  }
}

// повторный поиск по тому же запросу запускает navigate напрямую, так как hashchange не сработает
if (searchFormEl && searchInputEl) {
  searchFormEl.addEventListener("submit", (e) => {
    e.preventDefault();
    const q = searchInputEl.value.trim();
    if (!q) return;
    const targetHash = `#/search?q=${encodeURIComponent(q)}`;
    if (window.location.hash === targetHash) {
      navigate();
    } else {
      window.location.hash = targetHash;
    }
  });
}

// обновляет индикатор фазы Lampac в шапке по статусу, полученному из store.js
function updateGlobalServerBadge(status) {
  if (!status || !serverBadgeEl) return;
  const phase = status.server_phase;

  serverBadgeEl.classList.remove("bp-status--ok", "bp-status--warn", "bp-status--err");

  if (phase === "running") {
    serverBadgeEl.dataset.status = "running";
    serverBadgeEl.classList.add("bp-status--ok");
    serverBadgeEl.textContent = t("topbar.server.running");
  } else if (phase === "starting") {
    serverBadgeEl.dataset.status = "busy";
    serverBadgeEl.classList.add("bp-status--warn");
    serverBadgeEl.textContent = t("topbar.server.starting");
  } else {
    serverBadgeEl.dataset.status = "stopped";
    serverBadgeEl.classList.add("bp-status--err");
    serverBadgeEl.textContent = t("topbar.server.stopped");
  }
}

// кеширует html-шаблоны страниц в памяти, чтобы не запрашивать их при каждой навигации
async function loadTemplate(name) {
  if (!templateCache.has(name)) {
    const resp = await fetch(`./pages/${name}.html`);
    if (!resp.ok) throw new Error(`Template not found: pages/${name}.html`);
    templateCache.set(name, await resp.text());
  }
  return templateCache.get(name);
}

// загружает шаблон и модуль маршрута, вызывает mount; seq отсекает устаревшие ответы
// при быстрых переходах, а navStack определяет направление перехода для скролла
async function navigate() {
  const seq = ++navSeq;
  const nextHash = normalizedHash();

  if (currentHash && !cancelScrollRestore) {
    scrollPositions.set(currentHash, window.scrollY);
  }
  if (cancelScrollRestore) cancelScrollRestore();

  let isBack = backRequested;
  backRequested = false;

  if (navIdx > 0 && navStack[navIdx - 1] === nextHash) {
    navIdx -= 1;
    isBack = true;
  } else if (navStack[navIdx] !== nextHash) {
    navStack = navStack.slice(0, navIdx + 1);
    navStack.push(nextHash);
    navIdx = navStack.length - 1;
  }

  currentHash = nextHash;
  const route = resolveRoute();
  if (searchInputEl && route.name === "search") {
    searchInputEl.value = route.params.q || "";
  }
  updateActiveNav(route.name);

  if (currentUnmount) {
    currentUnmount();
    currentUnmount = null;
  }

  try {
    const [html, mod] = await Promise.all([loadTemplate(route.name), import(`./pages/${route.name}.js`)]);

    if (seq !== navSeq) return;

    viewEl.innerHTML = html;
    applyI18n(viewEl);
    if (typeof mod.mount === "function") {
      currentUnmount = mod.mount(viewEl, route.params) ?? null;
    }

    const savedY = isBack ? (scrollPositions.get(nextHash) ?? 0) : 0;
    if (isBack && savedY > 0) {
      restoreScrollPosition(savedY);
    } else {
      window.scrollTo(0, 0);
    }
  } catch (err) {
    if (seq !== navSeq) return;
    viewEl.innerHTML = `<section><h1>${t("router.route_error_title")}</h1><pre class="error-pre">${err}</pre></section>`;
  }
}

subscribe("status", updateGlobalServerBadge);
subscribe("deep-link", openDeepLink);

window.addEventListener("hashchange", navigate);

initI18n()
  .then(() => {
    applyI18n(document);
    initNotifications();
    initShazamHistory();
    return initStore();
  })
  .then(async () => {
    updateGlobalServerBadge(store.status);

    let initialDeepLinkHash = null;
    try {
      // забираем cold-start deep-link и сообщаем Rust, что UI готов к warm-start событиям
      const pending = await invoke("take_pending_deep_link");
      initialDeepLinkHash = deepLinkToHash(pending);
    } catch (_) {}

    if (initialDeepLinkHash) {
      if (normalizedHash() === initialDeepLinkHash) {
        navigate();
      } else {
        window.location.hash = initialDeepLinkHash;
      }
    } else if (!window.location.hash) {
      window.location.hash = "#/";
    } else {
      navigate();
    }
  });
