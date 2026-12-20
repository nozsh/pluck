// модель сеанса просмотра и правила сохранения прогресса: пороги коммита, определение завершения
// и вызов команды Tauri commit_watch_progress
import {
  invoke,
  invalidateWatchingList,
  invalidateViewedList,
  invalidateLaterList,
} from "../../store.js";
import { episodeKey } from "../../utils/media.js";

// пороги накопленного времени для первого коммита: 45с для нового слота и 10с при возврате к активному
export const COMMIT_SEC_NEW = 45;
export const COMMIT_SEC_SAME = 10;
// минимальный интервал между периодическими сохранениями прогресса
export const SAVE_INTERVAL_MS = 15_000;

// считает ролик завершенным при 90% или за 3 минуты до конца для длинных видео
export function checkCompleted(cur, dur) {
  if (!Number.isFinite(dur) || dur < 60) return false;
  const ratio = cur / dur;
  if (ratio >= 0.9) return true;
  if (dur >= 600 && dur - cur <= 180) return true;
  return false;
}

// ищет сохраненную позицию: сначала таймкод эпизода, затем активный слот watching;
// значения до 30с и после 90% считаются невалидными для продолжения
export function getSavedTimecodeFor(titleSync, mediaType, season, episode) {
  const key = episodeKey(mediaType, season, episode);
  const tc = titleSync?.timecodes?.[key];
  if (tc && tc.time >= 30 && tc.percent < 90) {
    return tc.time;
  }
  const act = titleSync?.watching?.active;
  if (
    act &&
    act.time >= 30 &&
    act.percent < 90 &&
    (mediaType === "movie" ||
      (act.season === season && act.episode === episode))
  ) {
    return act.time;
  }
  return 0;
}

// сравнивает выбранный источник с активным слотом синхронизации по балансеру, озвучке и raw_voice
export function isSameAsActiveSlot(titleSync, mediaType, src, season, episode) {
  const act = titleSync?.watching?.active;
  if (!act) return false;
  const sameRaw =
    !act.raw_voice ||
    !src.raw_voice ||
    act.raw_voice.toLowerCase() === src.raw_voice.toLowerCase();
  const sameSrc =
    act.balancer.toLowerCase() === src.balancer.toLowerCase() &&
    act.voice.toLowerCase() === src.voice.toLowerCase() &&
    sameRaw;
  if (!sameSrc) return false;
  if (mediaType === "tv") {
    return act.season === season && act.episode === episode;
  }
  return true;
}

// создает состояние сеанса с индивидуальным порогом коммита и флагами отправки
export function createPlaySession({
  src,
  season,
  episode,
  savedTime,
  sameAsActive,
}) {
  return {
    src,
    season,
    episode,
    savedTime,
    commitThreshold: sameAsActive ? COMMIT_SEC_SAME : COMMIT_SEC_NEW,
    playedSeconds: 0,
    prevTickTime: null,
    lastKnownTime: 0,
    lastKnownDuration: 0,
    lastSaveAt: 0,
    committed: false,
    completedSent: false,
    vlcHandedOff: false,
  };
}

// формирует payload для commit_watch_progress, включая последний эпизод сезона для логики завершения
export function buildWatchPayloadBase(details, videoFeed, session) {
  const maxEp =
    details.media_type === "tv" && videoFeed?.episodes?.length
      ? videoFeed.episodes[videoFeed.episodes.length - 1]
      : null;

  return {
    id: details.id,
    media_type: details.media_type,
    title: details.title,
    original_title: details.original_title,
    year: details.year,
    poster_url: details.poster_url,
    total_seasons: details.seasons,
    status: details.status,
    season: session.season,
    episode: session.episode,
    max_episode_in_season: maxEp,
    voice: session.src.voice,
    raw_voice: session.src.raw_voice || null,
    balancer: session.src.balancer,
  };
}

// накапливает реально просмотренные секунды по timeupdate, отбрасывая скачки при перемотке (dt > maxDt)
export function recordProgressTick(
  state,
  cur,
  dur,
  { isPlaying = false, maxDt = 2.5 } = {},
) {
  if (Number.isFinite(cur) && cur >= 0) {
    if (isPlaying && state.prevTickTime != null) {
      const dt = cur - state.prevTickTime;
      if (dt > 0 && dt <= maxDt) {
        state.playedSeconds += dt;
      }
    }
    state.prevTickTime = cur;
    state.lastKnownTime = cur;
  }
  if (Number.isFinite(dur) && dur > 0) {
    state.lastKnownDuration = dur;
  }
}

// отправляет прогресс в Rust через commit_watch_progress после достижения порога,
// сбрасывает кеш списков и передает обновленный sync в колбэк onSync
export async function commitWatchProgress(
  state,
  payloadBase,
  { cur, dur, forceCompleted = false, onSync } = {},
) {
  if (!state || !payloadBase) return;

  const useCur = Number.isFinite(cur) ? cur : state.lastKnownTime;
  const useDur =
    Number.isFinite(dur) && dur > 0 ? dur : state.lastKnownDuration;
  if (!Number.isFinite(useDur) || useDur <= 0) return;

  const completed = forceCompleted || checkCompleted(useCur, useDur);
  const canCommit =
    state.committed ||
    state.playedSeconds >= state.commitThreshold ||
    (completed && state.playedSeconds >= COMMIT_SEC_SAME);

  if (!canCommit) return;
  if (completed && state.completedSent) return;

  state.committed = true;
  state.lastSaveAt = Date.now();
  if (completed) state.completedSent = true;

  try {
    const updated = await invoke("commit_watch_progress", {
      payload: {
        ...payloadBase,
        time: useCur,
        duration: useDur,
        completed,
      },
    });
    invalidateWatchingList();
    invalidateViewedList();
    invalidateLaterList();
    onSync?.(updated);
  } catch (_) {}
}
