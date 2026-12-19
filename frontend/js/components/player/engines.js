// адаптер потокового движка плеера: выбирает MPEG-DASH, HLS или нативный <video>,
// строит кнопки качеств и вычисляет цель для передачи потока в VLC
// проверяет поддержку кодека через MediaSource; без API считает поток совместимым
function isCodecSupported(videoCodec, mimeType = "video/mp4") {
  if (!videoCodec) return true;
  if (typeof MediaSource === "undefined" || !MediaSource.isTypeSupported) {
    return true;
  }
  const baseMime = mimeType || "video/mp4";
  return MediaSource.isTypeSupported(`${baseMime}; codecs="${videoCodec}"`);
}

// выбирает лучший уровень с приоритетом поддерживаемого кодека, затем высоты и битрейта
function pickBestCompatibleLevel(levels) {
  let bestIdx = -1;
  let bestScore = -1;

  levels.forEach((lvl, idx) => {
    const ok = isCodecSupported(lvl.videoCodec, lvl.mimeType);
    const score =
      (ok ? 1_000_000 : 0) +
      (lvl.height || 0) * 100 +
      Math.floor((lvl.bitrate || 0) / 10000);
    if (score > bestScore) {
      bestScore = score;
      bestIdx = idx;
    }
  });

  return bestIdx;
}

// нормализует список видео-представлений dash.js с учетом разных версий API
function getDashRepresentations(dash) {
  if (!dash) return [];
  const raw =
    typeof dash.getRepresentationsByType === "function"
      ? dash.getRepresentationsByType("video")
      : typeof dash.getBitrateInfoListFor === "function"
        ? dash.getBitrateInfoListFor("video")
        : [];

  return (raw || []).map((r, i) => ({
    idx: Number.isFinite(r.index)
      ? r.index
      : Number.isFinite(r.qualityIndex)
        ? r.qualityIndex
        : i,
    id: r.id != null ? String(r.id) : null,
    key: r.id != null ? `id:${r.id}` : `idx:${i}`,
    height: r.height || 0,
    bitrate: r.bandwidth || r.bitrate || 0,
    videoCodec: r.codecs || r.codec || "",
    mimeType: r.mimeType || "video/mp4",
  }));
}

// создает контроллер воспроизведения: attach/stop, панель качеств и безопасный seek;
// isValidSeq отсекает устаревшие колбэки движков после смены источника или закрытия плеера
export function createStreamEngine({
  videoEl,
  qualitiesEl,
  isValidSeq,
  onFootMeta,
  onSubtitlesUpdated,
  onFatalError,
  onClearSubtitles,
}) {
  let hlsInstance = null;
  let hlsSelectedLevel = -1;
  let dashInstance = null;
  let dashSelectedKey = "auto";
  let hasExplicitQualities = false;
  let pendingResumeSeek = false;

  // откатывает позицию так, чтобы не упираться в конец ролика (оставляет 15с запаса)
  function applySafeSeek(targetTime) {
    pendingResumeSeek = false;
    if (!targetTime || targetTime <= 0) return;
    const clamped =
      Number.isFinite(videoEl.duration) && videoEl.duration > 30
        ? Math.min(targetTime, videoEl.duration - 15)
        : targetTime;
    if (clamped > 0) {
      videoEl.currentTime = clamped;
    }
  }

  // останавливает активный движок, освобождает ресурсы и очищает видео и субтитры
  function stop() {
    pendingResumeSeek = false;
    videoEl.pause();

    if (hlsInstance) {
      hlsInstance.destroy();
      hlsInstance = null;
    }
    hlsSelectedLevel = -1;

    if (dashInstance) {
      try {
        dashInstance.reset();
      } catch (_) {}
      dashInstance = null;
    }
    dashSelectedKey = "auto";

    onClearSubtitles?.();

    const hadMedia =
      videoEl.hasAttribute("src") || videoEl.childElementCount > 0;
    if (hadMedia) {
      videoEl.removeAttribute("src");
      videoEl.replaceChildren();
      videoEl.load();
    }
  }

  // строит кнопки уровней HLS и запоминает выбор в сессии через onRememberQuality
  function renderHlsLevels(hls, onRememberQuality) {
    if (hasExplicitQualities || !hls || !hls.levels || hls.levels.length <= 1) {
      return;
    }

    const activeIdx = hlsSelectedLevel;
    const items = [{ label: "AUTO", idx: -1, height: 0 }];

    const sorted = hls.levels
      .map((lvl, idx) => ({
        idx,
        height: lvl.height || 0,
        bitrate: lvl.bitrate || 0,
        label: lvl.height
          ? `${lvl.height}p`
          : `${Math.round((lvl.bitrate || 0) / 1000)}k`,
      }))
      .sort((a, b) => b.height - a.height || b.bitrate - a.bitrate);

    for (const s of sorted) {
      items.push({ label: s.label, idx: s.idx, height: s.height });
    }

    const buttons = items.map((item) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "bp-btn bp-btn--sm";
      btn.textContent = item.label;
      btn.dataset.active = String(item.idx === activeIdx);
      btn.addEventListener("click", () => {
        hlsSelectedLevel = item.idx;
        hls.currentLevel = item.idx;
        onRememberQuality?.(
          item.idx === -1
            ? { mode: "auto" }
            : { mode: "fixed", idx: item.idx, height: item.height || 0 },
        );
        onFootMeta(item.idx === -1 ? "AUTO" : item.label);
        renderHlsLevels(hls, onRememberQuality);
      });
      return btn;
    });

    qualitiesEl.replaceChildren(...buttons);
    qualitiesEl.hidden = false;
  }

  // переключает DASH на AUTO или фиксированное представление и запоминает выбор качества
  function applyDashRepresentation(dash, rep, onRememberQuality) {
    if (!dash) return;
    if (!rep) {
      dashSelectedKey = "auto";
      onRememberQuality?.({ mode: "auto" });
      dash.updateSettings({
        streaming: { abr: { autoSwitchBitrate: { video: true } } },
      });
      onFootMeta("AUTO");
      return;
    }

    dashSelectedKey = rep.key;
    onRememberQuality?.({
      mode: "fixed",
      key: rep.key,
      height: rep.height || 0,
    });
    dash.updateSettings({
      streaming: { abr: { autoSwitchBitrate: { video: false } } },
    });

    if (
      rep.id != null &&
      typeof dash.setRepresentationForTypeById === "function"
    ) {
      dash.setRepresentationForTypeById("video", rep.id, true);
    } else if (typeof dash.setRepresentationForTypeByIndex === "function") {
      dash.setRepresentationForTypeByIndex("video", rep.idx, true);
    } else if (typeof dash.setQualityFor === "function") {
      dash.setQualityFor("video", rep.idx, true);
    }

    const label = rep.height
      ? `${rep.height}p`
      : `${Math.round((rep.bitrate || 0) / 1000)}k`;
    onFootMeta(label);
  }

  // группирует DASH-представления по высоте и выбирает в группе совместимый кодек
  function renderDashLevels(dash, onRememberQuality) {
    if (hasExplicitQualities || !dash) return;
    const reps = getDashRepresentations(dash);
    if (reps.length <= 1) return;

    const sorted = reps
      .slice()
      .sort((a, b) => b.height - a.height || b.bitrate - a.bitrate);

    const byHeight = new Map();
    for (const rep of sorted) {
      const groupKey = rep.height
        ? `h:${rep.height}`
        : `b:${Math.round(rep.bitrate / 1000)}`;
      const prev = byHeight.get(groupKey);
      if (!prev) {
        byHeight.set(groupKey, rep);
      } else {
        const prevOk = isCodecSupported(prev.videoCodec, prev.mimeType);
        const curOk = isCodecSupported(rep.videoCodec, rep.mimeType);
        if (curOk && !prevOk) {
          byHeight.set(groupKey, rep);
        }
      }
    }

    const items = [{ label: "AUTO", key: "auto", rep: null }];
    for (const rep of byHeight.values()) {
      items.push({
        label: rep.height
          ? `${rep.height}p`
          : `${Math.round((rep.bitrate || 0) / 1000)}k`,
        key: rep.key,
        rep,
      });
    }

    const buttons = items.map((item) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "bp-btn bp-btn--sm";
      btn.textContent = item.label;
      btn.dataset.active = String(item.key === dashSelectedKey);
      btn.addEventListener("click", () => {
        applyDashRepresentation(dash, item.rep, onRememberQuality);
        renderDashLevels(dash, onRememberQuality);
      });
      return btn;
    });

    qualitiesEl.replaceChildren(...buttons);
    qualitiesEl.hidden = false;
  }

  // рисует явные качества из ответа балансера и скрывает панель, если вариант один
  function renderExplicitQualities(qualities, activeUrl, onPick) {
    const unique = [];
    const seenUrls = new Set();
    for (const item of qualities || []) {
      if (!item?.url || seenUrls.has(item.url)) continue;
      seenUrls.add(item.url);
      unique.push(item);
    }

    if (unique.length <= 1) {
      hasExplicitQualities = false;
      qualitiesEl.hidden = true;
      qualitiesEl.replaceChildren();
      return;
    }

    hasExplicitQualities = true;
    const activeIdx = unique.findIndex((item) => item.url === activeUrl);
    if (activeIdx >= 0) {
      onFootMeta(unique[activeIdx].label);
    }

    const buttons = unique.map((item, idx) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "bp-btn bp-btn--sm";
      btn.textContent = item.label;
      btn.dataset.active = String(idx === activeIdx);
      btn.addEventListener("click", () => onPick(item));
      return btn;
    });

    qualitiesEl.replaceChildren(...buttons);
    qualitiesEl.hidden = false;
  }

  // подключает поток: отсеивает ошибки HTTP/HTML, выбирает DASH, HLS или нативный video,
  // восстанавливает сохраненную позицию и применяет предпочтительное качество
  function attach(
    streamInfo,
    {
      resumeTime = 0,
      seq,
      autoPlay = true,
      preferredQuality = null,
      onRememberQuality,
    } = {},
  ) {
    stop();

    videoEl.autoplay = false;
    videoEl.removeAttribute("autoplay");
    if (!autoPlay) {
      videoEl.pause();
    }

    const {
      url: streamUrl,
      is_hls: isHls,
      status,
      content_type: contentType,
    } = streamInfo;

    if (status && status >= 400) {
      onFatalError(
        `Источник вернул HTTP ${status}. Попробуй другой источник.`,
        {
          suggestVlc: false,
        },
      );
      return;
    }
    if (contentType && contentType.toLowerCase().includes("text/html")) {
      onFatalError(
        `Источник вернул HTML вместо видео (${contentType}). Попробуй другой источник.`,
        { suggestVlc: false },
      );
      return;
    }

    // тип потока определяем по content-type и расширению URL, DASH имеет приоритет над HLS
    const ctLow = (contentType || "").toLowerCase();
    const useDash =
      ctLow.includes("dash+xml") ||
      /\.mpd(\?|$)/i.test(streamUrl) ||
      streamUrl.toLowerCase().includes("manifest.mpd");

    const useHls =
      !useDash &&
      (Boolean(isHls) ||
        /\.m3u8(\?|$)/i.test(streamUrl) ||
        streamUrl.includes("m3u8"));

    const HlsLib = window.Hls;
    const DashLib = window.dashjs;

    if (useDash && !DashLib) {
      onFatalError(
        "Не загружен frontend/js/vendor/dash.all.min.js — MPEG-DASH поток не может воспроизвестись.",
        { suggestVlc: false },
      );
      return;
    }

    if (useHls && !HlsLib) {
      onFatalError(
        "Не загружен frontend/js/vendor/hls.min.js — HLS-поток не может воспроизвестись.",
        { suggestVlc: false },
      );
      return;
    }

    // seek откладывается до loadedmetadata, чтобы браузер уже знал длительность потока
    if (resumeTime > 0) {
      pendingResumeSeek = true;
    }

    const syncInitialState = () => {
      if (!isValidSeq(seq)) return;
      if (resumeTime > 0) applySafeSeek(resumeTime);
      if (autoPlay) videoEl.play().catch(() => {});
      else videoEl.pause();
    };

    if (useDash && DashLib) {
      const dash = DashLib.MediaPlayer().create();
      const DashEvents = DashLib.MediaPlayer.events || {};
      dashInstance = dash;

      dash.updateSettings({
        debug: { logLevel: 0 },
        streaming: {
          text: { defaultEnabled: false },
          abr: { autoSwitchBitrate: { video: true } },
        },
      });

      // после инициализации DASH применяем сохраненное качество или выбираем совместимый уровень
      dash.on(DashEvents.STREAM_INITIALIZED || "streamInitialized", () => {
        if (!isValidSeq(seq) || dashInstance !== dash) return;
        const reps = getDashRepresentations(dash);
        if (reps.length > 0) {
          if (preferredQuality?.mode === "auto") {
            applyDashRepresentation(dash, null);
          } else if (preferredQuality?.mode === "fixed") {
            const matched =
              reps.find((r) => r.key === preferredQuality.key) ||
              reps.find(
                (r) =>
                  preferredQuality.height > 0 &&
                  r.height === preferredQuality.height,
              );
            if (matched) {
              applyDashRepresentation(dash, matched);
            } else {
              const bestIdx = pickBestCompatibleLevel(reps);
              if (bestIdx >= 0) applyDashRepresentation(dash, reps[bestIdx]);
            }
          } else {
            const bestIdx = pickBestCompatibleLevel(reps);
            if (bestIdx >= 0) applyDashRepresentation(dash, reps[bestIdx]);
          }
          renderDashLevels(dash, onRememberQuality);
        }
        onSubtitlesUpdated?.("off");
      });

      dash.on(DashEvents.TEXT_TRACKS_ADDED || "allTextTracksAdded", () => {
        if (!isValidSeq(seq) || dashInstance !== dash) return;
        onSubtitlesUpdated?.("off");
      });

      dash.on(DashEvents.ERROR || "error", (ev) => {
        if (!isValidSeq(seq) || dashInstance !== dash) return;
        const rawErr = ev?.error;
        const errMsg =
          (typeof rawErr === "string" ? rawErr : rawErr?.message) ||
          ev?.event?.message ||
          "ошибка потока";
        const isFatal =
          rawErr === "download" ||
          rawErr === "manifestError" ||
          rawErr === "mediasource" ||
          rawErr === "capability" ||
          rawErr?.code === 25 ||
          rawErr?.code === 27 ||
          videoEl.readyState === 0;
        if (!isFatal) return;

        pendingResumeSeek = false;
        onFatalError(`Ошибка DASH (${errMsg}). Попробуй другой источник.`, {
          suggestVlc: false,
        });
      });

      if (resumeTime > 0 || !autoPlay) {
        videoEl.addEventListener("loadedmetadata", syncInitialState, {
          once: true,
        });
        dash.initialize(videoEl, streamUrl, false);
      } else {
        dash.initialize(videoEl, streamUrl, true);
      }
    } else if (useHls && HlsLib && HlsLib.isSupported()) {
      const hls = new HlsLib({
        enableWorker: false,
        startLevel: -1,
        capLevelToPlayerSize: false,
      });
      hlsInstance = hls;

      hls.loadSource(streamUrl);
      hls.attachMedia(videoEl);

      // после разбора плейлиста HLS восстанавливаем качество или берем максимальный совместимый уровень
      hls.on(HlsLib.Events.MANIFEST_PARSED, (_ev, data) => {
        if (!isValidSeq(seq) || hlsInstance !== hls) return;
        if (data.levels && data.levels.length > 0) {
          let chosenIdx = -1;
          if (preferredQuality?.mode === "auto") {
            chosenIdx = -1;
          } else if (preferredQuality?.mode === "fixed") {
            const byIdx = data.levels[preferredQuality.idx];
            if (
              byIdx &&
              (byIdx.height || 0) === (preferredQuality.height || 0)
            ) {
              chosenIdx = preferredQuality.idx;
            } else if (preferredQuality.height > 0) {
              chosenIdx = data.levels.findIndex(
                (l) => (l.height || 0) === preferredQuality.height,
              );
            }
            if (chosenIdx < 0) {
              chosenIdx = pickBestCompatibleLevel(data.levels);
            }
          } else {
            chosenIdx = pickBestCompatibleLevel(data.levels);
          }

          hlsSelectedLevel = chosenIdx;
          hls.currentLevel = chosenIdx;

          if (!hasExplicitQualities) {
            if (chosenIdx >= 0) {
              const lvl = data.levels[chosenIdx];
              onFootMeta(lvl.height ? `${lvl.height}p` : "MAX");
            } else {
              onFootMeta("AUTO");
            }
          }
          renderHlsLevels(hls, onRememberQuality);
        }

        onSubtitlesUpdated?.("off");

        if (videoEl.readyState >= 1) {
          syncInitialState();
        } else {
          videoEl.addEventListener("loadedmetadata", syncInitialState, {
            once: true,
          });
        }
      });

      hls.on(HlsLib.Events.SUBTITLE_TRACKS_UPDATED, () => {
        if (!isValidSeq(seq) || hlsInstance !== hls) return;
        onSubtitlesUpdated?.(
          hls.subtitleTrack >= 0 ? `hls:${hls.subtitleTrack}` : "off",
        );
      });

      hls.on(HlsLib.Events.ERROR, (_ev, data) => {
        if (!data.fatal || !isValidSeq(seq) || hlsInstance !== hls) return;
        pendingResumeSeek = false;
        const code = data.response?.code ? ` HTTP ${data.response.code}` : "";
        onFatalError(`Ошибка HLS${code} (${data.type}: ${data.details})`, {
          suggestVlc: true,
        });
      });
    } else {
      videoEl.src = streamUrl;
      videoEl.addEventListener("loadedmetadata", syncInitialState, {
        once: true,
      });
    }
  }

  // вычисляет URL и ограничение высоты для VLC: при фиксированном уровне HLS
  // отдает прямой URL уровня, если у него нет отдельных аудио- и субтитровых дорожек
  function getVlcTarget(currentStream) {
    const target = {
      url: currentStream?.url || "",
      maxHeight: null,
    };

    if (dashInstance || hasExplicitQualities) {
      return target;
    }

    if (!hlsInstance || !hlsInstance.levels?.length) {
      if (
        currentStream?.preferredQuality?.mode === "fixed" &&
        currentStream.preferredQuality.height > 0
      ) {
        target.maxHeight = currentStream.preferredQuality.height;
      }
      return target;
    }

    if (hlsSelectedLevel === -1) {
      return target;
    }

    const level = hlsInstance.levels[hlsSelectedLevel];
    if (!level) return target;

    const hasSeparateMedia =
      (hlsInstance.audioTracks?.length || 0) > 0 ||
      (hlsInstance.subtitleTracks?.length || 0) > 0 ||
      Boolean(level.audioGroupId) ||
      Boolean(level.attrs?.AUDIO);

    const levelUrl = Array.isArray(level.url) ? level.url[0] : level.url;

    if (
      !hasSeparateMedia &&
      typeof levelUrl === "string" &&
      /^https?:\/\//i.test(levelUrl)
    ) {
      target.url = levelUrl;
      return target;
    }

    const maxAvailHeight = Math.max(
      0,
      ...hlsInstance.levels.map((l) => l.height || 0),
    );
    if (level.height > 0 && level.height < maxAvailHeight) {
      target.maxHeight = level.height;
    }

    return target;
  }

  return {
    attach,
    stop,
    applySafeSeek,
    renderExplicitQualities,
    getVlcTarget,
    // сбрасывает признак явных качеств перед открытием нового источника
    resetExplicitQualities: () => {
      hasExplicitQualities = false;
      qualitiesEl.hidden = true;
      qualitiesEl.replaceChildren();
    },
    // флаг отложенного seek нужен обработчикам прогресса, чтобы не сохранять позицию до восстановления
    isPendingResumeSeek: () => pendingResumeSeek,
    clearPendingResumeSeek: () => {
      pendingResumeSeek = false;
    },
    // геттеры для subtitles.js и player.js (выбор библиотеки и бейдж VLC)
    isDashActive: () => Boolean(dashInstance),
    getHls: () => hlsInstance,
    getDash: () => dashInstance,
  };
}
