import { t } from "./i18n.js";

// глобальное хранилище приложения: кеширует статус, логи, прогресс обновлений, ленту и списки просмотра
// и предоставляет обертку над Tauri IPC (invoke) и подписки на события Rust
const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

// ограничение буфера логов, чтобы память не росла при долгой работе
const MAX_LOG_LINES = 500;
// реестр подписчиков внутренних событий store
const listeners = new Map();

export const store = {
  logs: [],
  progress: null,
  status: null,
  lastCheck: null,
  homeFeed: null,
  watchingList: null,
  viewedList: null,
  laterList: null,
  rootTab: "feed",
};

// синхронно уведомляет подписчиков внутреннего события
function emit(event, payload) {
  const set = listeners.get(event);
  if (!set) return;
  for (const fn of set) fn(payload);
}

// подписка на внутреннее событие store; возвращает функцию отписки
export function subscribe(event, fn) {
  if (!listeners.has(event)) listeners.set(event, new Set());
  listeners.get(event).add(fn);
  return () => listeners.get(event)?.delete(fn);
}

// добавляет строку с временной меткой в буфер и уведомляет страницу обновлений
export function appendLog(line) {
  const ts = new Date().toTimeString().slice(0, 8);
  const entry = `[${ts}] ${line}`;
  store.logs.push(entry);
  if (store.logs.length > MAX_LOG_LINES) {
    store.logs.shift();
  }
  emit("log", entry);
}

// очищает буфер логов и просит страницу обновлений перерисовать консоль
export function clearLogs() {
  store.logs = [];
  emit("logs-cleared");
}

// сбрасывает индикатор прогресса загрузки/распаковки
export function clearProgress() {
  store.progress = null;
  emit("progress", null);
}

// запрашивает get_runtime_status у Rust и рассылает событие status подписчикам
export async function refreshStatus() {
  try {
    store.status = await invoke("get_runtime_status");
    emit("status", store.status);
  } catch (err) {
    appendLog(t("store.log.status_error", { err }));
  }
  return store.status;
}

// запускает check_updates в Rust и сохраняет отчет для страницы обновлений
export async function runCheckUpdates() {
  emit("checking");
  appendLog(t("store.log.check_start"));
  try {
    const report = await invoke("check_updates");
    store.lastCheck = report;
    emit("check", report);
    appendLog(
      t("store.log.check_result", {
        dotnet: report.dotnet.latest ?? t("store.log.check_err_short"),
        lampac: report.lampac.latest ?? t("store.log.check_err_short"),
      }),
    );
  } catch (err) {
    appendLog(t("store.log.check_error", { err }));
  }
  await refreshStatus();
}

// возвращает кеш ленты TMDB или запрашивает get_home_feed при force или отсутствии кеша
export async function loadHomeFeed(force = false) {
  if (store.homeFeed && !force) {
    return store.homeFeed;
  }
  const feed = await invoke("get_home_feed", { forceRefresh: force });
  store.homeFeed = feed;
  emit("home-feed", feed);
  return feed;
}

// таблица кешируемых списков библиотеки: поле store, Tauri-команда и событие подписчиков
const CACHED_LISTS = {
  watchingList: { command: "get_watching_list", event: "watching-list" },
  viewedList: { command: "get_viewed_list", event: "viewed-list" },
  laterList: { command: "get_later_list", event: "later-list" },
};

// возвращает кеш списка или запрашивает команду при force или отсутствии кеша
async function loadCachedList(key, force = false) {
  const config = CACHED_LISTS[key];
  if (store[key] && !force) {
    return store[key];
  }
  const list = await invoke(config.command);
  store[key] = list;
  emit(config.event, list);
  return list;
}

// помечает кеш списка устаревшим после изменения состояния тайтла
function invalidateCachedList(key) {
  store[key] = null;
}

// возвращает кеш списка "Смотрю" или запрашивает get_watching_list
export async function loadWatchingList(force = false) {
  return loadCachedList("watchingList", force);
}

// помечает кеш списка "Смотрю" устаревшим после коммита прогресса или действий на главной
export function invalidateWatchingList() {
  invalidateCachedList("watchingList");
}

// возвращает кеш списка "Просмотрено" или запрашивает get_viewed_list
export async function loadViewedList(force = false) {
  return loadCachedList("viewedList", force);
}

// помечает кеш списка "Просмотрено" устаревшим после изменений статуса тайтла
export function invalidateViewedList() {
  invalidateCachedList("viewedList");
}

// возвращает кеш списка "Потом" или запрашивает get_later_list
export async function loadLaterList(force = false) {
  return loadCachedList("laterList", force);
}

// помечает кеш списка "Потом" устаревшим после изменений статуса тайтла
export function invalidateLaterList() {
  invalidateCachedList("laterList");
}

// уведомляет подписчиков (поповер истории в шапке и config.js) об изменении shazam.db
export function notifyShazamHistoryChanged(track = null) {
  emit("shazam-history-changed", track);
}

let initialized = false;

// поднимает буфер get_server_logs и подписывается на события Rust (lampac-log, runtime-progress, server-status, app-notify, deep-link)
export async function initStore() {
  if (initialized) return;
  initialized = true;

  try {
    const buffered = await invoke("get_server_logs");
    for (const line of buffered) {
      appendLog(line);
    }
  } catch (_) {}

  await listen("lampac-log", (e) => appendLog(e.payload));
  await listen("runtime-progress", (e) => {
    store.progress = e.payload.stage === "done" ? null : e.payload;
    emit("progress", store.progress);
  });
  await listen("server-status", () => refreshStatus());
  await listen("app-notify", (e) => emit("notify", e.payload));
  await listen("deep-link", (e) => emit("deep-link", e.payload));
  await listen("shazam:stage", (e) => emit("shazam-stage", e.payload));

  await refreshStatus();
}

// повторный экспорт invoke для страниц и компонентов
export { invoke };
