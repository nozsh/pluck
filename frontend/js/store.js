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
    appendLog(`[status] ERROR: ${err}`);
  }
  return store.status;
}

// запускает check_updates в Rust и сохраняет отчет для страницы обновлений
export async function runCheckUpdates() {
  emit("checking");
  appendLog("[check] querying remote releases...");
  try {
    const report = await invoke("check_updates");
    store.lastCheck = report;
    emit("check", report);
    appendLog(
      `[check] dotnet=${report.dotnet.latest ?? "err"} lampac=${report.lampac.latest ?? "err"}`,
    );
  } catch (err) {
    appendLog(`[check] ERROR: ${err}`);
  }
  await refreshStatus();
}

// возвращает кеш ленты TMDB или запрашивает get_home_feed при force или отсутствии кеша
export async function loadHomeFeed(force = false) {
  if (store.homeFeed && !force) {
    return store.homeFeed;
  }
  const feed = await invoke("get_home_feed");
  store.homeFeed = feed;
  emit("home-feed", feed);
  return feed;
}

// возвращает кеш списка "Смотрю" или запрашивает get_watching_list
export async function loadWatchingList(force = false) {
  if (store.watchingList && !force) {
    return store.watchingList;
  }
  const list = await invoke("get_watching_list");
  store.watchingList = list;
  emit("watching-list", list);
  return list;
}

// помечает кеш списка "Смотрю" устаревшим после коммита прогресса или действий на главной
export function invalidateWatchingList() {
  store.watchingList = null;
}

// возвращает кеш списка "Просмотрено" или запрашивает get_viewed_list
export async function loadViewedList(force = false) {
  if (store.viewedList && !force) {
    return store.viewedList;
  }
  const list = await invoke("get_viewed_list");
  store.viewedList = list;
  emit("viewed-list", list);
  return list;
}

// помечает кеш списка "Просмотрено" устаревшим после изменений статуса тайтла
export function invalidateViewedList() {
  store.viewedList = null;
}

let initialized = false;

// поднимает буфер get_server_logs и подписывается на события Rust (lampac-log, runtime-progress, server-status)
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

  await refreshStatus();
}

// повторный экспорт invoke для страниц и компонентов
export { invoke };
