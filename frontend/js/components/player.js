// модальный видеоплеер тайтла: разрешение потока через resolve_video_stream, качества и субтитры,
// синхронизация прогресса с Lampac, переход к следующей серии и передача воспроизведения в VLC
import { invoke } from "../store.js";
import { fmtClock, setStatus, buildVideoQuery } from "../utils/media.js";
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
import {
  getVlcInfo,
  openVlcSession,
  closeVlcSession,
} from "./player/vlc-bridge.js";

// подсказка горячих клавиш, выводимая рядом с качеством в подвале плеера
const PLAYER_HINTS = "F экран · ←/→ перемотка · ↑/↓ звук · ESC выход";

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
  let playSession = null;
  let currentStream = null;
  let vlcAvailable = false;
  let activeModalVlcSessionId = null;
  let playerNavSeq = 0;
  let nextEpisodeTarget = null;
  let switchingEpisode = false;

  const isValidSeq = (seq) =>
    !isDestroyed() && el.modal.open && seq === playerNavSeq;

  // обновляет строку с текущим качеством и подсказкой горячих клавиш
  function setPlayerFootMeta(quality) {
    el.playerFootMeta.textContent = `КАЧЕСТВО: ${quality} · ${PLAYER_HINTS}`;
  }

  // показывает кнопку VLC только когда VLC доступен и у потока есть ссылка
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

  // движок отвечает за подключение потока и панель качеств; ошибки показываем в статусе плеера
  const engine = createStreamEngine({
    videoEl: el.playerVideo,
    qualitiesEl: el.playerQualities,
    isValidSeq,
    onFootMeta: setPlayerFootMeta,
    onSubtitlesUpdated: (activeKey) => subtitlesCtrl?.render(activeKey),
    onClearSubtitles: () => subtitlesCtrl?.clear(),
    onFatalError: (msg, { suggestVlc = false } = {}) => {
      if (currentStream) currentStream.hadError = true;
      if (suggestVlc && vlcAvailable) {
        el.btnOpenVlc?.classList.add("bp-btn--primary");
      }
      setStatus(el.playerStatus, "error", msg);
    },
  });

  // контроллер субтитров получает ленивые геттеры HLS/DASH, чтобы видеть текущие дорожки движка
  subtitlesCtrl = createSubtitlesController({
    videoEl: el.playerVideo,
    containerEl: el.playerSubtitles,
    isValidSeq,
    getHls: engine.getHls,
    getDash: engine.getDash,
  });

  // коммитит текущую позицию <video> в Rust, если сессия не передана в VLC
  function flushSessionProgress(forceCompleted = false) {
    const s = playSession;
    const details = getDetails();
    if (!s || !details || s.vlcHandedOff) return Promise.resolve();

    const v = el.playerVideo;
    const payloadBase = buildWatchPayloadBase(details, getVideoFeed(), s);

    return commitWatchProgress(s, payloadBase, {
      cur: Number.isFinite(v.currentTime) ? v.currentTime : s.lastKnownTime,
      dur: Number.isFinite(v.duration) ? v.duration : s.lastKnownDuration,
      forceCompleted,
      onSync: (updated) => {
        if (!isDestroyed()) onSyncUpdated(updated);
      },
    });
  }

  // подключает текущий поток с восстановлением позиции и подгружает внешние субтитры
  function attachCurrentStream(resumeTime, seq, autoPlay = true) {
    if (!currentStream?.info) return;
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

    subtitlesCtrl.loadExternal(
      currentStream.subtitles,
      currentStream.autoEnableSub,
      seq,
    );
  }

  // обработчик явного выбора качества: при необходимости закрывает VLC,
  // проверяет новый URL через probe_stream и переоткрывает поток с той же позиции
  function renderExplicitQualitiesFor(
    qualities,
    activeUrl,
    subtitles,
    autoEnableSub,
  ) {
    engine.renderExplicitQualities(qualities, activeUrl, async (item) => {
      const seq = playerNavSeq;
      const wasInVlc = activeModalVlcSessionId !== null;
      const t = wasInVlc
        ? playSession?.lastKnownTime || 0
        : el.playerVideo.currentTime || 0;

      if (wasInVlc) {
        const oldId = activeModalVlcSessionId;
        activeModalVlcSessionId = null;
        await closeVlcSession(oldId);
      }

      setPlayerFootMeta(item.label);
      setStatus(el.playerStatus, "busy", `Переключаю на ${item.label}...`);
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
        if (playSession) playSession.lastKnownTime = t;
        await openCurrentInVlc();
      } else {
        setStatus(el.playerStatus, "ok", "");
        attachCurrentStream(t, seq, true);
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
    const v = el.playerVideo;
    if (!v.paused) v.pause();

    if (activeModalVlcSessionId !== null) {
      const oldId = activeModalVlcSessionId;
      activeModalVlcSessionId = null;
      await closeVlcSession(oldId);
      if (!isValidSeq(seq)) return;
    }

    const videoCur = Number.isFinite(v.currentTime) ? v.currentTime : 0;
    const startTime =
      videoCur >= 5
        ? videoCur
        : s.lastKnownTime >= 5
          ? s.lastKnownTime
          : s.savedTime || 0;

    const epTag =
      s.season != null && s.episode != null
        ? ` S${String(s.season).padStart(2, "0")}E${String(s.episode).padStart(2, "0")}`
        : "";
    const metaTitle = `${details.title}${epTag} — ${s.src.voice} (${s.src.balancer})`;
    const subtitleUrls = (currentStream.subtitles || [])
      .map((sub) => sub?.url)
      .filter(Boolean);

    const vlcTarget = engine.getVlcTarget(currentStream);

    if (el.btnOpenVlc) el.btnOpenVlc.disabled = true;
    setStatus(el.playerStatus, "busy", "Запускаю VLC...");

    try {
      await new Promise((r) => requestAnimationFrame(r));
      if (!isValidSeq(seq)) return;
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
          if (
            isDestroyed() ||
            !el.modal.open ||
            activeModalVlcSessionId !== res.session_id
          ) {
            return;
          }
          if (playSession === s) {
            s.lastKnownTime = time;
            if (duration > 0) s.lastKnownDuration = duration;
          }
          if (completed && !el.btnNextEp.hidden) {
            el.btnNextEp.classList.add("bp-btn--primary");
          }
          const clock =
            duration > 0
              ? `${fmtClock(time)} / ${fmtClock(duration)}`
              : fmtClock(time);
          const stateLabel = state === "paused" ? "пауза" : "идет";
          setStatus(el.playerStatus, "ok", `VLC (${stateLabel}): ${clock}`);
        },
        onUiExit: ({ time, duration, progress }) => {
          if (
            isDestroyed() ||
            !el.modal.open ||
            activeModalVlcSessionId !== res.session_id
          ) {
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
          const suffix = time > 0 ? ` (${fmtClock(time)})` : "";
          setStatus(el.playerStatus, "ok", `VLC закрыт${suffix}`);

          if (currentStream && !currentStream.hadError) {
            attachCurrentStream(time, playerNavSeq, false);
          }
        },
      });

      s.vlcHandedOff = true;
      activeModalVlcSessionId = res.session_id;

      if (!isValidSeq(seq)) return;
      el.btnOpenVlc?.classList.remove("bp-btn--primary");
      setStatus(
        el.playerStatus,
        "ok",
        "VLC запущен — прогресс синхронизируется автоматически.",
      );
    } catch (err) {
      if (!isValidSeq(seq)) return;
      setStatus(el.playerStatus, "error", `Не удалось запустить VLC: ${err}`);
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
    if (
      getDetails()?.media_type !== "tv" ||
      season == null ||
      episode == null
    ) {
      return null;
    }

    const episodes = (getVideoFeed()?.episodes || [])
      .slice()
      .sort((a, b) => a - b);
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
    const candidates = sources.filter(
      (s) => s.episode === targetEpisode || s.episode === null,
    );
    if (candidates.length === 0) return null;
    if (!currentSrc) return candidates[0];

    const balLow = (currentSrc.balancer || "").toLowerCase();
    const voiceLow = (currentSrc.voice || "").toLowerCase();
    const rawLow = (currentSrc.raw_voice || "").toLowerCase();

    const sameBal = (s) => (s.balancer || "").toLowerCase() === balLow;
    const sameVoice = (s) => (s.voice || "").toLowerCase() === voiceLow;
    const sameRaw = (s) =>
      Boolean(rawLow) && (s.raw_voice || "").toLowerCase() === rawLow;

    let found = candidates.find(
      (s) => sameBal(s) && sameVoice(s) && sameRaw(s),
    );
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
        candidates.find((s) => sameBal(s) && s.voice.toLowerCase() === pLow) ||
        candidates.find((s) => s.voice.toLowerCase() === pLow);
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
    el.btnNextEp.textContent = nextEpisodeTarget.isNextSeason
      ? `${sTag}${eTag} ⏭`
      : `След. ${eTag} ⏭`;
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

    switchingEpisode = true;
    activeModalVlcSessionId = null;
    el.btnNextEp.disabled = true;

    try {
      if (wasInVlc) {
        setStatus(el.playerStatus, "busy", "Переключаю серию в VLC...");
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
        const sTag = `S${String(target.season).padStart(2, "0")}`;
        el.playerTitle.textContent = `Загрузка ${sTag}...`;
        setStatus(
          el.playerStatus,
          "busy",
          `Ищу источники для сезона ${sTag}...`,
        );

        const newFeed = await invoke("get_video_sources", {
          query: buildVideoQuery(details, target.season),
        });
        if (!isValidSeq(seq)) return;

        if (!newFeed.sources || newFeed.sources.length === 0) {
          setStatus(
            el.playerStatus,
            "error",
            `Источники для сезона ${sTag} не найдены.`,
          );
          return;
        }

        targetFeed = newFeed;
        if (newFeed.episodes.length > 0) {
          targetEpisode = newFeed.episodes.includes(1)
            ? 1
            : newFeed.episodes[0];
        }
      }

      const nextSrc = pickBestNextSource(
        targetFeed?.sources || [],
        currentSrc,
        targetEpisode,
      );
      if (!nextSrc) {
        const tag = `S${String(target.season).padStart(2, "0")}E${String(targetEpisode).padStart(2, "0")}`;
        setStatus(
          el.playerStatus,
          "error",
          `Не найден источник для ${tag}. Выбери вручную на вкладке VIDEO.`,
        );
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
      setStatus(
        el.playerStatus,
        "error",
        `Не удалось переключиться на следующую серию: ${err}`,
      );
    } finally {
      switchingEpisode = false;
      if (!isDestroyed() && el.modal.open && nextEpisodeTarget) {
        el.btnNextEp.disabled = false;
      }
    }
  }

  // события <video>, клавиатура и жизненный цикл модального окна

  // на каждом тике считаем реально просмотренное время и сохраняем прогресс по порогу или при завершении
  el.playerVideo.addEventListener("timeupdate", () => {
    const s = playSession;
    const v = el.playerVideo;
    if (!s || s.vlcHandedOff || engine.isPendingResumeSeek()) return;

    const cur = v.currentTime || 0;
    const dur = v.duration || 0;
    if (!Number.isFinite(dur) || dur <= 0) return;

    recordProgressTick(s, cur, dur, {
      isPlaying: !v.paused && !v.ended && v.readyState >= 3,
      maxDt: 2.5,
    });

    const completed = checkCompleted(cur, dur);
    if (completed && !el.btnNextEp.hidden) {
      el.btnNextEp.classList.add("bp-btn--primary");
    }

    const shouldSaveNow =
      (completed && !s.completedSent && s.playedSeconds >= COMMIT_SEC_SAME) ||
      (s.playedSeconds >= s.commitThreshold &&
        Date.now() - s.lastSaveAt >= SAVE_INTERVAL_MS);

    if (shouldSaveNow) {
      flushSessionProgress(completed);
    }
  });

  // фиксируем прогресс на паузе, только если слот уже был сохранен хотя бы раз
  el.playerVideo.addEventListener("pause", () => {
    if (playSession?.committed && !engine.isPendingResumeSeek()) {
      flushSessionProgress(false);
    }
  });

  // сбрасываем prevTickTime после перемотки, чтобы не начислить лишние просмотренные секунды
  el.playerVideo.addEventListener("seeked", () => {
    if (playSession && !engine.isPendingResumeSeek()) {
      playSession.prevTickTime = el.playerVideo.currentTime || 0;
      if (playSession.committed) flushSessionProgress(false);
    }
  });

  // на завершении подсвечиваем следующую серию и отправляем completed=true
  el.playerVideo.addEventListener("ended", () => {
    if (!el.btnNextEp.hidden) {
      el.btnNextEp.classList.add("bp-btn--primary");
    }
    if (playSession && playSession.playedSeconds >= COMMIT_SEC_SAME) {
      flushSessionProgress(true);
    }
  });

  // нулевой videoWidth при готовом потоке обычно означает неподдерживаемый кодек или DMA-BUF в WebKitGTK
  el.playerVideo.addEventListener("loadeddata", () => {
    if (el.playerVideo.videoWidth === 0 && el.playerVideo.readyState >= 2) {
      if (currentStream) currentStream.hadError = true;
      if (vlcAvailable && !engine.isDashActive()) {
        el.btnOpenVlc?.classList.add("bp-btn--primary");
      }
      setStatus(
        el.playerStatus,
        "error",
        "Нет картинки (кодек HEVC/H.265 или DMA-BUF в WebKitGTK). Попробуй VLC, другое качество или источник.",
      );
    }
  });

  // фатальная ошибка MediaError: помечаем поток сломанным и предлагаем VLC как запасной вариант
  el.playerVideo.addEventListener("error", () => {
    engine.clearPendingResumeSeek();
    if (currentStream) currentStream.hadError = true;
    const code = el.playerVideo.error?.code;
    if (vlcAvailable && !engine.isDashActive()) {
      el.btnOpenVlc?.classList.add("bp-btn--primary");
    }
    setStatus(
      el.playerStatus,
      "error",
      `Плеер не смог воспроизвести поток (MediaError ${code ?? "?"}). Попробуй открыть в VLC или выбрать другой источник.`,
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

  // горячие клавиши плеера: пробел/K пауза, стрелки перемотка и громкость,
  // Shift+N следующая серия, M звук, F полноэкранный режим, цифры переход по 10% длительности
  function handlePlayerKeydown(e) {
    if (!el.modal.open) return;
    const tag = e.target?.tagName;
    if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return;

    const v = el.playerVideo;
    const step = e.shiftKey ? 30 : 10;

    switch (e.code) {
      case "Space":
      case "KeyK":
        e.preventDefault();
        if (v.paused) v.play().catch(() => {});
        else v.pause();
        break;
      case "KeyN":
        if (e.shiftKey && nextEpisodeTarget) {
          e.preventDefault();
          goToNextEpisode();
        }
        break;
      case "ArrowLeft":
        e.preventDefault();
        v.currentTime = Math.max(0, (v.currentTime || 0) - step);
        break;
      case "ArrowRight":
        e.preventDefault();
        if (Number.isFinite(v.duration)) {
          v.currentTime = Math.min(v.duration, (v.currentTime || 0) + step);
        } else {
          v.currentTime = (v.currentTime || 0) + step;
        }
        break;
      case "ArrowUp":
        e.preventDefault();
        v.muted = false;
        v.volume = Math.min(1, Number((v.volume + 0.05).toFixed(2)));
        break;
      case "ArrowDown":
        e.preventDefault();
        v.volume = Math.max(0, Number((v.volume - 0.05).toFixed(2)));
        break;
      case "KeyM":
        e.preventDefault();
        v.muted = !v.muted;
        break;
      case "KeyF":
        e.preventDefault();
        if (document.fullscreenElement) {
          document.exitFullscreen().catch(() => {});
        } else {
          (v.requestFullscreen ? v : el.modal)
            .requestFullscreen()
            .catch(() => {});
        }
        break;
      default:
        if (e.code.startsWith("Digit") && Number.isFinite(v.duration)) {
          const digit = Number(e.code.slice(5));
          if (!Number.isNaN(digit)) {
            e.preventDefault();
            v.currentTime = (v.duration * digit) / 10;
          }
        }
        break;
    }
  }

  window.addEventListener("keydown", handlePlayerKeydown);

  for (const closeBtn of el.modal.querySelectorAll("[data-close]")) {
    closeBtn.addEventListener("click", () => {
      if (el.modal.open) el.modal.close();
    });
  }

  // при закрытии окна фиксируем прогресс, останавливаем движок и выходим из fullscreen
  el.modal.addEventListener("close", () => {
    playerNavSeq += 1;
    activeModalVlcSessionId = null;
    if (playSession?.committed) {
      flushSessionProgress(false);
    }
    playSession = null;
    currentStream = null;
    updateVlcButton();
    if (document.fullscreenElement) {
      document.exitFullscreen().catch(() => {});
    }
    engine.stop();
  });

  // публичный API плеера: open и destroy

  // открывает плеер для выбранного источника: находит сохраненную позицию и активный слот,
  // разрешает поток через resolve_video_stream и запускает его в браузере или сразу в VLC
  async function open(src, { openInVlc = false } = {}) {
    const seq = ++playerNavSeq;
    const { season: selSeason, episode: selEpisode } = getSelection();
    const season = mediaType === "tv" ? selSeason : null;
    const episode = mediaType === "tv" ? selEpisode : null;
    const titleSync = getTitleSync();
    const savedTime = getSavedTimecodeFor(
      titleSync,
      mediaType,
      season,
      episode,
    );
    const sameAsActive = isSameAsActiveSlot(
      titleSync,
      mediaType,
      src,
      season,
      episode,
    );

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

    const epTag =
      season != null && episode != null
        ? ` · S${String(season).padStart(2, "0")}E${String(episode).padStart(2, "0")}`
        : "";
    el.playerTitle.textContent = `${src.balancer} // ${src.voice}${epTag}`;
    setPlayerFootMeta(src.quality);
    engine.resetExplicitQualities();
    engine.stop();

    if (!el.modal.open) {
      el.modal.showModal();
    }
    el.playerVideo.focus();

    setStatus(el.playerStatus, "busy", "Получаю ссылку на поток...");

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

      renderExplicitQualitiesFor(
        resolved.qualities,
        resolved.url,
        resolved.subtitles,
        autoEnableSub,
      );

      const isBadResponse =
        (resolved.status && resolved.status >= 400) ||
        (resolved.content_type &&
          resolved.content_type.toLowerCase().includes("text/html"));

      // при переходе серии из VLC открываем новый поток сразу в VLC, если ответ валиден
      if (openInVlc && vlcAvailable && currentStream?.url && !isBadResponse) {
        el.playerVideo.autoplay = false;
        el.playerVideo.removeAttribute("autoplay");
        el.playerVideo.pause();
        await openCurrentInVlc();
        return;
      }

      setStatus(el.playerStatus, "ok", "");
      attachCurrentStream(savedTime, seq, true);
    } catch (err) {
      if (!isValidSeq(seq)) return;
      setStatus(el.playerStatus, "error", `Не удалось запустить поток: ${err}`);
    }
  }

  // снимает обработчики и останавливает движок при уходе со страницы тайтла
  function destroy() {
    playerNavSeq += 1;
    activeModalVlcSessionId = null;
    window.removeEventListener("keydown", handlePlayerKeydown);
    if (playSession?.committed) {
      flushSessionProgress(false);
    }
    playSession = null;
    currentStream = null;
    engine.stop();
    if (el.modal.open) el.modal.close();
  }

  return { open, destroy };
}
