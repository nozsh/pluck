// мост к внешнему VLC: кеширует vlc_info, открывает сессии через open_in_vlc,
// слушает события vlc:progress и vlc:exit из Rust и сохраняет прогресс через commitWatchProgress
import { invoke } from "../../store.js";
import {
  COMMIT_SEC_SAME,
  SAVE_INTERVAL_MS,
  checkCompleted,
  recordProgressTick,
  commitWatchProgress,
} from "./progress.js";

// кеш результата vlc_info, чтобы не проверять наличие VLC перед каждым открытием
let vlcInfoPromise = null;
let vlcListenersReady = null;
// активные VLC-сессии по session_id, который выдает Rust в open_in_vlc
const activeVlcSessions = new Map();

// однократно запрашивает доступность VLC через команду vlc_info
export function getVlcInfo() {
  if (!vlcInfoPromise) {
    vlcInfoPromise = invoke("vlc_info", { customPath: null }).catch(() => ({
      available: false,
      path: null,
      source: null,
    }));
  }
  return vlcInfoPromise;
}

// лениво подписывается на события vlc:* из Rust; при ошибке сбрасывает кеш для повторной попытки
function ensureVlcListeners() {
  if (vlcListenersReady) return vlcListenersReady;
  const listen = window.__TAURI__?.event?.listen;
  if (!listen) {
    vlcListenersReady = Promise.resolve();
    return vlcListenersReady;
  }

  vlcListenersReady = Promise.all([
    listen("vlc:progress", ({ payload }) => {
      const vs = activeVlcSessions.get(payload.session_id);
      if (!vs) return;

      // время и длительность берем из события VLC, откат на последние известные значения при отсутствии
      const cur = Number.isFinite(payload.time)
        ? payload.time
        : vs.progress.lastKnownTime;
      const dur =
        Number.isFinite(payload.duration) && payload.duration > 0
          ? payload.duration
          : vs.progress.lastKnownDuration;

      recordProgressTick(vs.progress, cur, dur, {
        isPlaying: payload.state === "playing",
        maxDt: 6,
      });

      const completed =
        vs.progress.lastKnownDuration >= 60 &&
        (Boolean(payload.finished) ||
          checkCompleted(
            vs.progress.lastKnownTime,
            vs.progress.lastKnownDuration,
          ));

      vs.onUiProgress?.({
        time: vs.progress.lastKnownTime,
        duration: vs.progress.lastKnownDuration,
        state: payload.state,
        completed,
      });

      // сохраняем при завершении, по интервалу после порога или на паузе после первого коммита
      const now = Date.now();
      const shouldSaveNow =
        (completed &&
          !vs.progress.completedSent &&
          vs.progress.playedSeconds >= COMMIT_SEC_SAME) ||
        (vs.progress.playedSeconds >= vs.progress.commitThreshold &&
          now - vs.progress.lastSaveAt >= SAVE_INTERVAL_MS) ||
        (payload.state === "paused" &&
          vs.progress.committed &&
          now - vs.progress.lastSaveAt >= 3000);

      if (shouldSaveNow) {
        commitWatchProgress(vs.progress, vs.payloadBase, {
          forceCompleted: completed,
          onSync: vs.onSync,
        });
      }
    }),

    // при закрытии VLC сохраняем финальную позицию и сообщаем плееру, чтобы вернуться к <video>
    listen("vlc:exit", ({ payload }) => {
      const vs = activeVlcSessions.get(payload.session_id);
      if (!vs) return;
      activeVlcSessions.delete(payload.session_id);

      if (Number.isFinite(payload.duration) && payload.duration > 0) {
        vs.progress.lastKnownDuration = payload.duration;
      }
      if (Number.isFinite(payload.time) && payload.time > 0) {
        vs.progress.lastKnownTime = payload.time;
      }

      const dur = vs.progress.lastKnownDuration;
      const completed =
        dur >= 60 &&
        (Boolean(payload.finished) ||
          checkCompleted(vs.progress.lastKnownTime, dur));

      commitWatchProgress(vs.progress, vs.payloadBase, {
        forceCompleted: completed,
        onSync: vs.onSync,
      });

      vs.onUiExit?.({
        time: vs.progress.lastKnownTime,
        duration: dur,
        completed,
        progress: vs.progress,
      });
    }),
  ]).catch(() => {
    vlcListenersReady = null;
  });

  return vlcListenersReady;
}

// открывает окно VLC в Rust через open_in_vlc и регистрирует локальную сессию для событий
export async function openVlcSession({
  req,
  session,
  payloadBase,
  onSync,
  onUiProgress,
  onUiExit,
}) {
  await ensureVlcListeners();
  const res = await invoke("open_in_vlc", { req });

  activeVlcSessions.set(res.session_id, {
    payloadBase,
    progress: {
      commitThreshold: session.commitThreshold,
      playedSeconds: session.playedSeconds,
      prevTickTime: null,
      lastKnownTime: req.start_time || 0,
      lastKnownDuration: session.lastKnownDuration,
      lastSaveAt: session.lastSaveAt,
      committed: session.committed,
      completedSent: session.completedSent,
    },
    onSync,
    onUiProgress,
    onUiExit,
  });

  return res;
}

// фиксирует прогресс и просит Rust закрыть VLC через close_vlc_session
export async function closeVlcSession(sessionId) {
  if (sessionId == null) return;

  const vs = activeVlcSessions.get(sessionId);
  activeVlcSessions.delete(sessionId);

  if (vs) {
    const dur = vs.progress.lastKnownDuration;
    const completed =
      dur >= 60 && checkCompleted(vs.progress.lastKnownTime, dur);
    await commitWatchProgress(vs.progress, vs.payloadBase, {
      forceCompleted: completed,
      onSync: vs.onSync,
    });
  }

  try {
    await invoke("close_vlc_session", { sessionId });
  } catch (_) {}
}
