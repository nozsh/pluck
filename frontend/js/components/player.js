// модальный видеоплеер тайтла на базе ArtPlayer: запрос ссылки на поток через resolve_video_stream,
// качества и субтитры в панели плеера, синхронизация прогресса с Lampac,
// переход к следующей серии и передача воспроизведения в VLC
import { invoke } from "../store.js";
import { t } from "../i18n.js";
import { fmtClock, setStatus, buildVideoQuery, formatTitleMeta } from "../utils/media.js";
import { setNotificationFullscreen } from "./notifications.js";
import {
  COMMIT_SEC_SAME,
  SAVE_INTERVAL_MS,
  checkCompleted,
  getSavedTimecodeFor,
  isSameAsActiveSlot,
  createPlaySession,
  buildWatchPayloadBase,
  recordProgressTick,
  commitWatchProgress,
} from "./player/progress.js";
import { createSubtitlesController } from "./player/subtitles.js";
import { createStreamEngine } from "./player/engines.js";
import { createStillsController } from "./player/stills.js";
import { createShazamController } from "./player/shazam.js";
import { getVlcInfo, openVlcSession, closeVlcSession } from "./player/vlc-bridge.js";

// синхронизирует полноэкранный режим ArtPlayer с окном Tauri в обход проблем WebView2 на Windows
async function syncTauriFullscreen(isFullscreen) {
  try {
    const win = window.__TAURI__?.window?.getCurrentWindow?.();
    if (win) await win.setFullscreen(Boolean(isFullscreen));
  } catch (_) {}
}

// создает плеер и привязывает DOM-элементы модального окна; playerNavSeq отсекает устаревшие ответы IPC
export function createPlayer({
  el,
  mediaType,
  getDetails,
  getTitleSync,
  getVideoFeed,
  getSelection,
  isDestroyed,
  onSyncUpdated,
  onEpisodeSwitched,
}) {
  if (!window.Artplayer) {
    throw new Error(t("component.player.err_artplayer_missing"));
  }

  // отключаем встроенные хоткеи ArtPlayer, чтобы они не конфликтовали с handlePlayerKeydown и dialog
  const art = new window.Artplayer({
    container: el.playerMount,
    url: "",
    volume: 1,
    autoplay: false,
    pip: false,
    setting: true,
    playbackRate: true,
    aspectRatio: true,
    subtitleOffset: false,
    fullscreen: true,
    fullscreenWeb: false,
    playsInline: true,
    hotkey: false,
    theme: "#3fe0c6",
    lang: "ru",
  });

  const videoEl = art.video;
  let lastFullscreenExitAt = 0;

  art.on("fullscreen", (state) => {
    if (!state) lastFullscreenExitAt = Date.now();
    syncTauriFullscreen(state);
    setNotificationFullscreen(Boolean(state), art.template?.$player);
  });

  // заменяем встроенную обработку клика по видео, чтобы двойной клик не ставил паузу
  const playerEl = art.template?.$player;
  const DBLCLICK_DELAY_MS = 150;
  let clickToggleTimer = null;

  function clearClickToggleTimer() {
    if (clickToggleTimer !== null) {
      clearTimeout(clickToggleTimer);
      clickToggleTimer = null;
    }
  }

  function isVideoSurfaceTarget(target) {
    if (target === videoEl) return true;
    const maskEl = art.template?.$mask;
    return Boolean(maskEl && maskEl.contains(target));
  }

  function handleVideoSurfaceClick(e) {
    if (e.button !== 0 || !isVideoSurfaceTarget(e.target)) return;

    // перехватываем клик до встроенных обработчиков ArtPlayer
    e.stopImmediatePropagation();
    e.stopPropagation();

    if (art.setting.show || art.contextmenu.show) {
      art.setting.show = false;
      art.contextmenu.show = false;
      clearClickToggleTimer();
      return;
    }

    // пока видео отдано в VLC, клики по области видео игнорируем
    if (playSession?.vlcHandedOff || activeModalVlcSessionId !== null) {
      clearClickToggleTimer();
      return;
    }

    // быстрый двойной клик: отменяем отложенную паузу и переключаем fullscreen
    if (clickToggleTimer !== null) {
      clearClickToggleTimer();
      art.fullscreen = !art.fullscreen;
      return;
    }

    // медленный двойной клик: откатываем уже сработавшую паузу и переключаем fullscreen
    if (e.detail === 2) {
      art.toggle();
      art.fullscreen = !art.fullscreen;
      return;
    }

    clickToggleTimer = setTimeout(() => {
      clickToggleTimer = null;
      art.toggle();
    }, DBLCLICK_DELAY_MS);
  }

  function handleVideoSurfaceDblClick(e) {
    if (!isVideoSurfaceTarget(e.target)) return;
    // блокируем встроенный dblclick ArtPlayer, чтобы fullscreen не переключился дважды
    e.stopImmediatePropagation();
    e.stopPropagation();
  }

  playerEl?.addEventListener("click", handleVideoSurfaceClick, true);
  playerEl?.addEventListener("dblclick", handleVideoSurfaceDblClick, true);

  let playSession = null;
  let currentStream = null;
  let vlcAvailable = false;
  let activeModalVlcSessionId = null;
  let playerNavSeq = 0;
  let nextEpisodeTarget = null;
  let switchingEpisode = false;

  const isValidSeq = (seq) => !isDestroyed() && el.modal.open && seq === playerNavSeq;

  // все сообщения над плеером выводим в pre тем же стилем, что и ошибки
  function setPlayerStatus(state, text) {
    setStatus(el.playerStatus, state, text, { pre: true });
  }

  // обновляет строку с текущим качеством и подсказкой горячих клавиш
  function setPlayerFootMeta(quality) {
    el.playerFootMeta.textContent = t("component.player.foot_meta", {
      quality,
      hints: t("component.player.hints"),
    });
  }

  // выводит название, год и рейтинг тайтла под плеером из уже загруженных get_media_details
  function renderPlayerMeta() {
    if (!el.playerMeta) return;
    const { title, suffix } = formatTitleMeta(getDetails());
    if (el.playerMetaTitle) el.playerMetaTitle.textContent = title;
    if (el.playerMetaSub) el.playerMetaSub.textContent = suffix;
    el.playerMeta.title = `${title} ${suffix}`.trim();
    el.playerMeta.hidden = !title && !suffix;
  }

  // показывает кнопку VLC, только если VLC доступен и у потока есть ссылка
  function updateVlcButton() {
    if (!el.btnOpenVlc) return;
    el.btnOpenVlc.hidden = !(vlcAvailable && currentStream?.url);
  }

  // доступность VLC проверяется один раз при создании плеера через vlc_info
  getVlcInfo().then((info) => {
    if (isDestroyed()) return;
    vlcAvailable = Boolean(info?.available);
    updateVlcButton();
  });

  let subtitlesCtrl = null;

  // движок отвечает за подключение потока и меню качеств; ошибки показываем в статусе плеера
  const engine = createStreamEngine({
    art,
    isValidSeq,
    onFootMeta: setPlayerFootMeta,
    onSubtitlesUpdated: (activeKey) => subtitlesCtrl?.render(activeKey),
    onClearSubtitles: () => subtitlesCtrl?.clear(),
    onFatalError: (msg, { suggestVlc = false } = {}) => {
      if (currentStream) currentStream.hadError = true;
      if (suggestVlc && vlcAvailable) {
        el.btnOpenVlc?.classList.add("bp-btn--primary");
      }
      setPlayerStatus("error", msg);
    },
  });

  // перехватываем video.play: во время привязки потока ставим запуск в очередь,
  // а AbortError подавляем, чтобы ArtPlayer не ронял unhandled rejection
  const nativeVideoPlay = videoEl.play.bind(videoEl);
  videoEl.play = function safeVideoPlay() {
    if (engine.isInitializing()) {
      engine.requestPlay();
      return Promise.resolve();
    }
    // при запущенном VLC видео остановлено, поэтому блокируем play до возврата из VLC
    if (!currentStream?.url || playSession?.vlcHandedOff || activeModalVlcSessionId !== null) {
      return Promise.resolve();
    }
    const res = nativeVideoPlay();
    if (res && typeof res.catch === "function") {
      return res.catch((err) => {
        if (err?.name === "AbortError") return;
        throw err;
      });
    }
    return res;
  };

  // контроллер субтитров получает ленивые геттеры HLS/DASH, чтобы видеть текущие дорожки движка
  subtitlesCtrl = createSubtitlesController({
    art,
    isValidSeq,
    getHls: engine.getHls,
    getDash: engine.getDash,
  });

  // контроллер сохранения кадров монтирует кнопку в панель ArtPlayer и вызывает stills.rs
  const stillsCtrl = createStillsController({
    art,
    getDetails,
    getPlaySession: () => playSession,
    hasActiveStream: () => Boolean(currentStream?.url),
    isVlcActive: () => Boolean(playSession?.vlcHandedOff) || activeModalVlcSessionId !== null,
    isDestroyed,
    exitFullscreen: async () => {
      if (!isDestroyed() && art.fullscreen) {
        art.fullscreen = false;
      }
      await syncTauriFullscreen(false);
    },
  });
  stillsCtrl.mount();

  // контроллер распознавания музыки (Shazam): кнопка слева от кадра, волна/сияние и интеграция с VLC
  const shazamCtrl = createShazamController({
    art,
    stageWrapEl: el.playerMount?.closest("#player-stage-wrap") || el.playerMount?.parentElement,
    getCurrentStreamUrl: () => currentStream?.url || "",
    hasActiveStream: () => Boolean(currentStream?.url),
    isVlcActive: () => Boolean(playSession?.vlcHandedOff) || activeModalVlcSessionId !== null,
    getActiveVlcSessionId: () => activeModalVlcSessionId,
    isDestroyed,
    exitFullscreen: async () => {
      if (!isDestroyed() && art.fullscreen) {
        art.fullscreen = false;
      }
      await syncTauriFullscreen(false);
    },
  });
  shazamCtrl.mount();

  // коммитит текущую позицию <video> в Rust, если сессия не передана в VLC
  function flushSessionProgress(forceCompleted = false) {
    const s = playSession;
    const details = getDetails();
    if (!s || !details || s.vlcHandedOff) return Promise.resolve();

    const payloadBase = buildWatchPayloadBase(details, getVideoFeed(), s);

    return commitWatchProgress(s, payloadBase, {
      cur: Number.isFinite(videoEl.currentTime) ? videoEl.currentTime : s.lastKnownTime,
      dur: Number.isFinite(videoEl.duration) ? videoEl.duration : s.lastKnownDuration,
      forceCompleted,
      onSync: (updated) => {
        if (!isDestroyed()) onSyncUpdated(updated);
      },
    });
  }

  // подключает текущий поток с восстановлением позиции и подгружает внешние субтитры
  function attachCurrentStream(resumeTime, seq, autoPlay = true) {
    if (!currentStream?.info) {
      art.loading.show = false;
      return;
    }
    currentStream.hadError = false;
    el.btnOpenVlc?.classList.remove("bp-btn--primary");
    updateVlcButton();

    engine.attach(currentStream.info, {
      resumeTime,
      seq,
      autoPlay,
      preferredQuality: currentStream.preferredQuality ?? null,
      onRememberQuality: (pref) => {
        if (currentStream) currentStream.preferredQuality = pref;
      },
    });

    subtitlesCtrl.loadExternal(currentStream.subtitles, currentStream.autoEnableSub, seq);
  }

  // обработчик явного выбора качества: при необходимости закрывает VLC,
  // проверяет новый URL через probe_stream и переоткрывает поток с той же позиции
  function renderExplicitQualitiesFor(qualities, activeUrl, subtitles, autoEnableSub) {
    engine.renderExplicitQualities(qualities, activeUrl, async (item) => {
      // переключаем качество с новым seq, чтобы отсечь устаревший ответ probe_stream
      const seq = ++playerNavSeq;
      shazamCtrl.reset();
      const wasInVlc = activeModalVlcSessionId !== null;
      const resumeAt = wasInVlc ? playSession?.lastKnownTime || 0 : videoEl.currentTime || 0;

      if (wasInVlc) {
        const oldId = activeModalVlcSessionId;
        activeModalVlcSessionId = null;
        await closeVlcSession(oldId);
      }

      setPlayerFootMeta(item.label);
      art.loading.show = true;
      setPlayerStatus("busy", t("component.player.switching_quality", { label: item.label }));

      try {
        const probed = await invoke("probe_stream", { url: item.url });
        if (!isValidSeq(seq)) return;

        currentStream = probed.url
          ? {
              url: probed.url,
              info: probed,
              subtitles,
              autoEnableSub,
              hadError: false,
              preferredQuality: null,
            }
          : null;
        renderExplicitQualitiesFor(qualities, item.url, subtitles, autoEnableSub);

        if (wasInVlc && vlcAvailable && currentStream?.url) {
          art.loading.show = false;
          if (playSession) playSession.lastKnownTime = resumeAt;
          await openCurrentInVlc();
        } else {
          setPlayerStatus("ok", "");
          attachCurrentStream(resumeAt, seq, true);
        }
      } catch (err) {
        if (!isValidSeq(seq)) return;
        art.loading.show = false;
        setPlayerStatus("error", t("component.player.err_switch_quality", { err }));
      }
    });
  }

  // передает текущий поток в VLC через openVlcSession, закрывая предыдущую сессию
  // и сохраняя позицию для старта и последующего возврата к <video>
  async function openCurrentInVlc() {
    const s = playSession;
    const details = getDetails();
    if (!currentStream?.url || !s || !details) return;

    const seq = playerNavSeq;
    if (!videoEl.paused) videoEl.pause();
    art.loading.show = false;

    if (activeModalVlcSessionId !== null) {
      const oldId = activeModalVlcSessionId;
      activeModalVlcSessionId = null;
      await closeVlcSession(oldId);
      if (!isValidSeq(seq)) return;
    }

    const videoCur = Number.isFinite(videoEl.currentTime) ? videoEl.currentTime : 0;
    const startTime = videoCur >= 5 ? videoCur : s.lastKnownTime >= 5 ? s.lastKnownTime : s.savedTime || 0;

    const epTag =
      s.season != null && s.episode != null ? ` S${String(s.season).padStart(2, "0")}E${String(s.episode).padStart(2, "0")}` : "";
    const metaTitle = `${details.title}${epTag} — ${s.src.voice} (${s.src.balancer})`;
    const subtitleUrls = (currentStream.subtitles || []).map((sub) => sub?.url).filter(Boolean);

    const vlcTarget = engine.getVlcTarget(currentStream);

    if (el.btnOpenVlc) el.btnOpenVlc.disabled = true;
    setPlayerStatus("busy", t("component.player.vlc.starting"));

    try {
      await new Promise((r) => requestAnimationFrame(r));
      if (!isValidSeq(seq)) return;
      shazamCtrl.reset();
      engine.stop();

      const payloadBase = buildWatchPayloadBase(details, getVideoFeed(), s);

      const res = await openVlcSession({
        req: {
          url: vlcTarget.url,
          title: metaTitle,
          start_time: startTime,
          subtitles: subtitleUrls,
          referer: null,
          user_agent: null,
          custom_path: null,
          max_height: vlcTarget.maxHeight,
        },
        session: s,
        payloadBase,
        onSync: (updated) => {
          if (!isDestroyed()) onSyncUpdated(updated);
        },
        onUiProgress: ({ time, duration, state, completed }) => {
          if (isDestroyed() || !el.modal.open || activeModalVlcSessionId !== res.session_id) {
            return;
          }
          if (playSession === s) {
            s.lastKnownTime = time;
            if (duration > 0) s.lastKnownDuration = duration;
          }
          if (completed && !el.btnNextEp.hidden) {
            el.btnNextEp.classList.add("bp-btn--primary");
          }
          const clock = duration > 0 ? `${fmtClock(time)} / ${fmtClock(duration)}` : fmtClock(time);
          const stateLabel = state === "paused" ? t("component.player.vlc.state_paused") : t("component.player.vlc.state_playing");
          setPlayerStatus(
            "ok",
            t("component.player.vlc.status_progress", {
              state: stateLabel,
              clock,
            }),
          );
        },
        onUiExit: ({ time, duration, progress }) => {
          if (isDestroyed() || !el.modal.open || activeModalVlcSessionId !== res.session_id) {
            return;
          }
          activeModalVlcSessionId = null;
          if (playSession === s) {
            s.vlcHandedOff = false;
            s.prevTickTime = null;
            s.lastKnownTime = time;
            if (duration > 0) s.lastKnownDuration = duration;
            s.playedSeconds = progress.playedSeconds;
            s.committed = progress.committed;
            s.completedSent = progress.completedSent;
            s.lastSaveAt = progress.lastSaveAt;
            if (time >= 30) {
              s.savedTime = time;
              el.btnJumpSaved.textContent = `↩ ${fmtClock(time)}`;
              el.btnJumpSaved.hidden = false;
            }
          }
          setPlayerStatus(
            "ok",
            time > 0
              ? t("component.player.vlc.status_closed_at", {
                  clock: fmtClock(time),
                })
              : t("component.player.vlc.status_closed"),
          );

          if (currentStream && !currentStream.hadError) {
            attachCurrentStream(time, playerNavSeq, false);
          }
        },
      });

      s.vlcHandedOff = true;
      activeModalVlcSessionId = res.session_id;

      if (!isValidSeq(seq)) return;
      el.btnOpenVlc?.classList.remove("bp-btn--primary");
      setPlayerStatus("ok", t("component.player.vlc.started"));
    } catch (err) {
      if (!isValidSeq(seq)) return;
      setPlayerStatus("error", t("component.player.vlc.err_start", { err }));
    } finally {
      if (!isDestroyed() && el.btnOpenVlc) {
        el.btnOpenVlc.disabled = false;
      }
    }
  }

  // переход на следующую серию или сезон

  // объединяет сезоны из ответа балансеров и списка сезонов из get_media_details
  function getAvailableSeasons() {
    const set = new Set();
    for (const s of getVideoFeed()?.seasons || []) {
      if (s > 0) set.add(s);
    }
    for (const s of getDetails()?.season_list || []) {
      if (s.season_number > 0) set.add(s.season_number);
    }
    return Array.from(set).sort((a, b) => a - b);
  }

  // вычисляет следующую серию в сезоне или первый эпизод следующего доступного сезона
  function getNextEpisodeTarget(season, episode) {
    if (getDetails()?.media_type !== "tv" || season == null || episode == null) {
      return null;
    }

    const episodes = (getVideoFeed()?.episodes || []).slice().sort((a, b) => a - b);
    const nextInSeason = episodes.find((e) => e > episode);
    if (nextInSeason != null) {
      return { season, episode: nextInSeason, isNextSeason: false };
    }

    const seasons = getAvailableSeasons();
    const nextSeason = seasons.find((s) => s > season);
    if (nextSeason != null) {
      return { season: nextSeason, episode: 1, isNextSeason: true };
    }

    return null;
  }

  // выбирает источник для следующей серии, максимально сохраняя балансер, озвучку и raw_voice,
  // а затем перебирает preferred_voices из синхронизации
  function pickBestNextSource(sources, currentSrc, targetEpisode) {
    const candidates = sources.filter((s) => s.episode === targetEpisode || s.episode === null);
    if (candidates.length === 0) return null;
    if (!currentSrc) return candidates[0];

    const balLow = (currentSrc.balancer || "").toLowerCase();
    const voiceLow = (currentSrc.voice || "").toLowerCase();
    const rawLow = (currentSrc.raw_voice || "").toLowerCase();

    const sameBal = (s) => (s.balancer || "").toLowerCase() === balLow;
    const sameVoice = (s) => (s.voice || "").toLowerCase() === voiceLow;
    const sameRaw = (s) => Boolean(rawLow) && (s.raw_voice || "").toLowerCase() === rawLow;

    let found = candidates.find((s) => sameBal(s) && sameVoice(s) && sameRaw(s));
    if (found) return found;

    found = candidates.find((s) => sameBal(s) && sameVoice(s));
    if (found) return found;

    found = candidates.find((s) => sameVoice(s) && sameRaw(s));
    if (found) return found;

    found = candidates.find((s) => sameVoice(s));
    if (found) return found;

    const prefVoices = getTitleSync()?.watching?.preferred_voices || [];
    for (const pref of prefVoices) {
      const pLow = pref.toLowerCase();
      found =
        candidates.find((s) => sameBal(s) && s.voice.toLowerCase() === pLow) || candidates.find((s) => s.voice.toLowerCase() === pLow);
      if (found) return found;
    }

    return candidates.find((s) => sameBal(s)) || candidates[0];
  }

  // обновляет подпись, доступность и видимость кнопки следующей серии
  function updateNextEpisodeButton(season, episode) {
    nextEpisodeTarget = getNextEpisodeTarget(season, episode);
    el.btnNextEp.classList.remove("bp-btn--primary");

    if (!nextEpisodeTarget) {
      el.btnNextEp.hidden = true;
      el.btnNextEp.disabled = false;
      return;
    }

    const sTag = `S${String(nextEpisodeTarget.season).padStart(2, "0")}`;
    const eTag = `E${String(nextEpisodeTarget.episode).padStart(2, "0")}`;
    el.btnNextEp.textContent = nextEpisodeTarget.isNextSeason ? `${sTag}${eTag} ⏭` : t("component.player.next_episode", { episode: eTag });
    el.btnNextEp.disabled = false;
    el.btnNextEp.hidden = false;
  }

  // переключает серию или сезон: закрывает VLC, коммитит прогресс,
  // при смене сезона запрашивает get_video_sources и открывает новый источник
  async function goToNextEpisode() {
    const details = getDetails();
    if (switchingEpisode || !nextEpisodeTarget || !el.modal.open || !details) {
      return;
    }

    const target = nextEpisodeTarget;
    const currentSrc = playSession?.src ?? null;
    const wasInVlc = activeModalVlcSessionId !== null;
    const prevVlcId = activeModalVlcSessionId;
    const seq = ++playerNavSeq;
    shazamCtrl.reset();

    switchingEpisode = true;
    activeModalVlcSessionId = null;
    el.btnNextEp.disabled = true;

    try {
      if (wasInVlc) {
        setPlayerStatus("busy", t("component.player.vlc.switching_episode"));
        await closeVlcSession(prevVlcId);
      } else if (playSession?.committed) {
        await flushSessionProgress(false);
      }
      if (!isValidSeq(seq)) return;

      playSession = null;

      let targetFeed = getVideoFeed();
      let targetEpisode = target.episode;

      if (target.isNextSeason) {
        engine.stop();
        art.loading.show = true;
        const sTag = `S${String(target.season).padStart(2, "0")}`;
        el.playerTitle.textContent = t("component.player.loading_season", {
          season: sTag,
        });
        setPlayerStatus("busy", t("component.player.searching_season_sources", { season: sTag }));

        const newFeed = await invoke("get_video_sources", {
          query: buildVideoQuery(details, target.season),
        });
        if (!isValidSeq(seq)) return;

        if (!newFeed.sources || newFeed.sources.length === 0) {
          art.loading.show = false;
          setPlayerStatus("error", t("component.player.err_no_season_sources", { season: sTag }));
          return;
        }

        targetFeed = newFeed;
        if (newFeed.episodes.length > 0) {
          targetEpisode = newFeed.episodes.includes(1) ? 1 : newFeed.episodes[0];
        }
      }

      const nextSrc = pickBestNextSource(targetFeed?.sources || [], currentSrc, targetEpisode);
      if (!nextSrc) {
        art.loading.show = false;
        const tag = `S${String(target.season).padStart(2, "0")}E${String(targetEpisode).padStart(2, "0")}`;
        setPlayerStatus("error", t("component.player.err_no_source_next", { tag }));
        return;
      }

      onEpisodeSwitched({
        feed: targetFeed,
        season: target.season,
        episode: targetEpisode,
        voice: nextSrc.voice,
      });

      await open(nextSrc, { openInVlc: wasInVlc });
    } catch (err) {
      if (!isValidSeq(seq)) return;
      art.loading.show = false;
      setPlayerStatus("error", t("component.player.err_next_episode", { err }));
    } finally {
      switchingEpisode = false;
      if (!isDestroyed() && el.modal.open && nextEpisodeTarget) {
        el.btnNextEp.disabled = false;
      }
    }
  }

  // события <video>, клавиатура и жизненный цикл модального окна

  // на каждом тике считаем реально просмотренное время и сохраняем прогресс по порогу или при завершении
  videoEl.addEventListener("timeupdate", () => {
    const s = playSession;
    if (!s || s.vlcHandedOff || engine.isPendingResumeSeek()) return;

    const cur = videoEl.currentTime || 0;
    const dur = videoEl.duration || 0;
    if (!Number.isFinite(dur) || dur <= 0) return;

    recordProgressTick(s, cur, dur, {
      isPlaying: !videoEl.paused && !videoEl.ended && videoEl.readyState >= 3,
      maxDt: 2.5,
    });

    const completed = checkCompleted(cur, dur);
    if (completed && !el.btnNextEp.hidden) {
      el.btnNextEp.classList.add("bp-btn--primary");
    }

    const shouldSaveNow =
      (completed && !s.completedSent && s.playedSeconds >= COMMIT_SEC_SAME) ||
      (s.playedSeconds >= s.commitThreshold && Date.now() - s.lastSaveAt >= SAVE_INTERVAL_MS);

    if (shouldSaveNow) {
      flushSessionProgress(completed);
    }
  });

  // фиксируем прогресс на паузе, только если слот уже был сохранен хотя бы раз
  videoEl.addEventListener("pause", () => {
    if (playSession?.committed && !engine.isPendingResumeSeek()) {
      flushSessionProgress(false);
    }
  });

  // сбрасываем prevTickTime после перемотки, чтобы не начислить лишние просмотренные секунды
  videoEl.addEventListener("seeked", () => {
    // пересчитываем полосу буфера ArtPlayer под новый диапазон после перемотки (фикс для WebKitGTK)
    videoEl.dispatchEvent(new Event("progress"));
    if (playSession && !engine.isPendingResumeSeek()) {
      playSession.prevTickTime = videoEl.currentTime || 0;
      if (playSession.committed) flushSessionProgress(false);
    }
  });

  // на завершении подсвечиваем следующую серию и отправляем completed=true
  videoEl.addEventListener("ended", () => {
    if (!el.btnNextEp.hidden) {
      el.btnNextEp.classList.add("bp-btn--primary");
    }
    if (playSession && playSession.playedSeconds >= COMMIT_SEC_SAME) {
      flushSessionProgress(true);
    }
  });

  // нулевой videoWidth при готовом потоке обычно означает неподдерживаемый кодек или DMA-BUF в WebKitGTK
  videoEl.addEventListener("loadeddata", () => {
    if (!currentStream || playSession?.vlcHandedOff) return;
    // пересчитываем полосу буфера после загрузки первого кадра (фикс для WebKitGTK)
    videoEl.dispatchEvent(new Event("progress"));
    if (videoEl.videoWidth === 0 && videoEl.readyState >= 2) {
      currentStream.hadError = true;
      if (vlcAvailable && !engine.isDashActive()) {
        el.btnOpenVlc?.classList.add("bp-btn--primary");
      }
      setPlayerStatus("error", t("component.player.err_no_video_frame"));
    }
  });

  // фатальная ошибка MediaError: помечаем поток сломанным и предлагаем VLC как запасной вариант
  videoEl.addEventListener("error", () => {
    if (!currentStream || playSession?.vlcHandedOff) return;
    engine.clearPendingResumeSeek();
    engine.clearInitializing();
    art.loading.show = false;
    currentStream.hadError = true;
    const code = videoEl.error?.code;
    if (vlcAvailable && !engine.isDashActive()) {
      el.btnOpenVlc?.classList.add("bp-btn--primary");
    }
    setPlayerStatus(
      "error",
      t("component.player.err_media_playback", {
        code: code ?? t("common.unknown"),
      }),
    );
  });

  // возврат к сохраненной позиции из titleSync через безопасный seek движка
  el.btnJumpSaved.addEventListener("click", () => {
    if (playSession?.savedTime > 0) {
      engine.applySafeSeek(playSession.savedTime);
    }
  });

  el.btnOpenVlc?.addEventListener("click", openCurrentInVlc);
  el.btnNextEp.addEventListener("click", goToNextEpisode);

  // горячие клавиши плеера обрабатываются через API ArtPlayer, чтобы показывать встроенные уведомления
  function handlePlayerKeydown(e) {
    if (!el.modal.open) return;
    const tag = e.target?.tagName;
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return;

    // пока видео отдано в VLC, оставляем только переход на следующую серию
    const vlcActive = Boolean(playSession?.vlcHandedOff) || activeModalVlcSessionId !== null;
    if (vlcActive && !(e.code === "KeyN" && e.shiftKey)) return;

    const step = e.shiftKey ? 30 : 10;

    switch (e.code) {
      case "Space":
      case "KeyK":
        e.preventDefault();
        art.toggle();
        break;
      case "KeyN":
        if (e.shiftKey && nextEpisodeTarget) {
          e.preventDefault();
          goToNextEpisode();
        }
        break;
      case "ArrowLeft":
        e.preventDefault();
        art.backward = step;
        break;
      case "ArrowRight":
        e.preventDefault();
        art.forward = step;
        break;
      case "ArrowUp":
        e.preventDefault();
        art.muted = false;
        art.volume = Math.min(1, Number((art.volume + 0.05).toFixed(2)));
        break;
      case "ArrowDown":
        e.preventDefault();
        art.volume = Math.max(0, Number((art.volume - 0.05).toFixed(2)));
        break;
      case "KeyM":
        e.preventDefault();
        art.muted = !art.muted;
        break;
      case "KeyF":
        e.preventDefault();
        art.fullscreen = !art.fullscreen;
        break;
      default:
        if (e.code.startsWith("Digit") && Number.isFinite(videoEl.duration)) {
          const digit = Number(e.code.slice(5));
          if (!Number.isNaN(digit)) {
            e.preventDefault();
            art.seek = (videoEl.duration * digit) / 10;
          }
        }
        break;
    }
  }

  window.addEventListener("keydown", handlePlayerKeydown);

  // игнорируем cancel сразу после выхода из fullscreen, чтобы ESC не закрыл диалог
  el.modal.addEventListener("cancel", (e) => {
    if (art.fullscreen) {
      e.preventDefault();
      art.fullscreen = false;
    } else if (Date.now() - lastFullscreenExitAt < 250) {
      e.preventDefault();
    }
  });

  for (const closeBtn of el.modal.querySelectorAll("[data-close]")) {
    closeBtn.addEventListener("click", () => {
      if (el.modal.open) el.modal.close();
    });
  }

  // при закрытии окна фиксируем прогресс, останавливаем движок и выходим из fullscreen
  el.modal.addEventListener("close", () => {
    shazamCtrl.reset();
    clearClickToggleTimer();
    playerNavSeq += 1;
    activeModalVlcSessionId = null;
    if (playSession?.committed) {
      flushSessionProgress(false);
    }
    playSession = null;
    currentStream = null;
    updateVlcButton();
    if (el.playerMeta) el.playerMeta.hidden = true;
    art.loading.show = false;
    if (art.fullscreen) {
      art.fullscreen = false;
    } else {
      syncTauriFullscreen(false);
      setNotificationFullscreen(false);
    }
    engine.stop();
  });

  // публичный API плеера: open и destroy

  // открывает плеер для выбранного источника: находит сохраненную позицию и активный слот,
  // разрешает поток через resolve_video_stream и запускает его в браузере или сразу в VLC
  async function open(src, { openInVlc = false } = {}) {
    const seq = ++playerNavSeq;
    shazamCtrl.reset();
    const { season: selSeason, episode: selEpisode } = getSelection();
    const season = mediaType === "tv" ? selSeason : null;
    const episode = mediaType === "tv" ? selEpisode : null;
    const titleSync = getTitleSync();
    const savedTime = getSavedTimecodeFor(titleSync, mediaType, season, episode);
    const sameAsActive = isSameAsActiveSlot(titleSync, mediaType, src, season, episode);

    activeModalVlcSessionId = null;
    currentStream = null;
    el.btnOpenVlc?.classList.remove("bp-btn--primary");
    updateVlcButton();

    playSession = createPlaySession({
      src,
      season,
      episode,
      savedTime,
      sameAsActive,
    });

    if (savedTime >= 30) {
      el.btnJumpSaved.textContent = `↩ ${fmtClock(savedTime)}`;
      el.btnJumpSaved.hidden = false;
    } else {
      el.btnJumpSaved.hidden = true;
    }

    updateNextEpisodeButton(season, episode);

    const epTag = season != null && episode != null ? ` · S${String(season).padStart(2, "0")}E${String(episode).padStart(2, "0")}` : "";
    el.playerTitle.textContent = `${src.balancer} // ${src.voice}${epTag}`;
    setPlayerFootMeta(src.quality);
    engine.resetExplicitQualities();
    engine.stop();

    if (!el.modal.open) {
      renderPlayerMeta();
      el.modal.showModal();
    }
    // уведомляем ArtPlayer о пересчете размеров после показа dialog
    requestAnimationFrame(() => art.emit("resize"));
    art.loading.show = true;
    videoEl.focus({ preventScroll: true });

    setPlayerStatus("busy", t("component.player.status_resolving"));

    try {
      const resolved = await invoke("resolve_video_stream", {
        method: src.method,
        url: src.url,
        episode: selEpisode,
        qualities: src.qualities,
        subtitles: src.subtitles,
        subtitlesCall: src.subtitles_call ?? null,
      });

      if (!isValidSeq(seq)) return;

      // для озвучек "Субтитры" и "Оригинал" сразу включаем дорожку субтитров
      const autoEnableSub = /субтитр|оригинал/i.test(src.voice);
      currentStream = resolved.url
        ? {
            url: resolved.url,
            info: resolved,
            subtitles: resolved.subtitles,
            autoEnableSub,
            hadError: false,
            preferredQuality: null,
          }
        : null;
      updateVlcButton();

      renderExplicitQualitiesFor(resolved.qualities, resolved.url, resolved.subtitles, autoEnableSub);

      const isBadResponse =
        (resolved.status && resolved.status >= 400) || (resolved.content_type && resolved.content_type.toLowerCase().includes("text/html"));

      // при переходе серии из VLC открываем новый поток сразу в VLC, если ответ валиден
      if (openInVlc && vlcAvailable && currentStream?.url && !isBadResponse) {
        art.loading.show = false;
        videoEl.autoplay = false;
        videoEl.removeAttribute("autoplay");
        videoEl.pause();
        await openCurrentInVlc();
        return;
      }

      setPlayerStatus("ok", "");
      attachCurrentStream(savedTime, seq, true);
    } catch (err) {
      if (!isValidSeq(seq)) return;
      art.loading.show = false;
      setPlayerStatus("error", t("component.player.err_start_stream", { err }));
    }
  }

  // снимает обработчики, останавливает движок и уничтожает инстанс ArtPlayer при уходе со страницы
  function destroy() {
    clearClickToggleTimer();
    playerEl?.removeEventListener("click", handleVideoSurfaceClick, true);
    playerEl?.removeEventListener("dblclick", handleVideoSurfaceDblClick, true);
    playerNavSeq += 1;
    activeModalVlcSessionId = null;
    window.removeEventListener("keydown", handlePlayerKeydown);
    if (playSession?.committed) {
      flushSessionProgress(false);
    }
    playSession = null;
    currentStream = null;
    engine.stop();
    subtitlesCtrl.destroy();
    stillsCtrl.destroy();
    shazamCtrl.destroy();
    syncTauriFullscreen(false);
    setNotificationFullscreen(false);
    if (el.modal.open) el.modal.close();
    art.destroy(false);
  }

  return { open, destroy };
}
