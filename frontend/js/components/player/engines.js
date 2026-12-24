// адаптер потокового движка плеера: выбирает MPEG-DASH, HLS или нативный <video> внутри ArtPlayer,
// управляет меню качеств в панели плеера и вычисляет цель для передачи потока в VLC
import { t } from "../../i18n.js";

const QUALITY_CONTROL_NAME = "pluck-quality";

// обновляет или добавляет контрол в панели ArtPlayer
function setControl(art, option) {
  if (!art?.controls) return;
  if (art.controls[option.name]) {
    art.controls.update(option);
  } else {
    art.controls.add(option);
  }
}

// удаляет контрол из панели ArtPlayer, если он смонтирован
function removeControl(art, name) {
  if (art?.controls?.[name]) {
    art.controls.remove(name);
  }
}

// проверяет поддержку кодека через MediaSource; без API считает поток совместимым
function isCodecSupported(videoCodec, mimeType = "video/mp4") {
  if (!videoCodec) return true;
  if (typeof MediaSource === "undefined" || !MediaSource.isTypeSupported) {
    return true;
  }
  const baseMime = mimeType || "video/mp4";
  return MediaSource.isTypeSupported(`${baseMime}; codecs="${videoCodec}"`);
}

// выбирает лучший уровень с приоритетом поддерживаемого кодека, затем по высоте и битрейту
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

// создает потоковый движок для ArtPlayer: attach/stop, меню качеств и безопасный seek;
// isValidSeq отсекает устаревшие колбэки движков после смены источника или закрытия плеера
export function createStreamEngine({
  art,
  isValidSeq,
  onFootMeta,
  onSubtitlesUpdated,
  onFatalError,
  onClearSubtitles,
}) {
  const videoEl = art.video;
  let hlsInstance = null;
  let hlsSelectedLevel = -1;
  let dashInstance = null;
  let dashSelectedKey = "auto";
  let hasExplicitQualities = false;
  let pendingResumeSeek = false;
  let initializing = false;
  let wantPlay = false;
  let cleanupInitListener = null;

  // монтирует выпадающее меню качеств в нижней панели ArtPlayer
  function mountQualityControl(items, activeId, onPick) {
    if (!items || items.length <= 1) {
      removeControl(art, QUALITY_CONTROL_NAME);
      return;
    }

    const active = items.find((item) => item.id === activeId) || items[0];

    setControl(art, {
      name: QUALITY_CONTROL_NAME,
      position: "right",
      index: 11,
      html: active.label,
      selector: items.map((item) => ({
        default: item.id === active.id,
        html: item.label,
        payload: item,
      })),
      onSelect(selected) {
        onPick(selected.payload);
        return selected.html;
      },
    });
  }

  // ограничивает целевую позицию, чтобы не упираться в конец ролика (оставляет 15с запаса)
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
    initializing = false;
    wantPlay = false;
    cleanupInitListener?.();
    cleanupInitListener = null;
    art.loading.show = false;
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

    if (!hasExplicitQualities) {
      removeControl(art, QUALITY_CONTROL_NAME);
    }

    onClearSubtitles?.();

    if (videoEl.hasAttribute("src") || videoEl.currentSrc) {
      videoEl.removeAttribute("src");
      videoEl.load();
    }
  }

  // строит меню уровней HLS в панели ArtPlayer и запоминает выбор в сессии через onRememberQuality
  function renderHlsLevels(hls, onRememberQuality) {
    if (hasExplicitQualities || !hls || !hls.levels || hls.levels.length <= 1) {
      return;
    }

    const items = [
      {
        id: "idx:-1",
        label: t("component.player.engines.label_auto"),
        idx: -1,
        height: 0,
      },
    ];

    const sorted = hls.levels
      .map((lvl, idx) => ({
        id: `idx:${idx}`,
        idx,
        height: lvl.height || 0,
        bitrate: lvl.bitrate || 0,
        label: lvl.height
          ? `${lvl.height}p`
          : `${Math.round((lvl.bitrate || 0) / 1000)}k`,
      }))
      .sort((a, b) => b.height - a.height || b.bitrate - a.bitrate);

    for (const s of sorted) {
      items.push(s);
    }

    mountQualityControl(items, `idx:${hlsSelectedLevel}`, (item) => {
      hlsSelectedLevel = item.idx;
      hls.currentLevel = item.idx;
      onRememberQuality?.(
        item.idx === -1
          ? { mode: "auto" }
          : { mode: "fixed", idx: item.idx, height: item.height || 0 },
      );
      onFootMeta(
        item.idx === -1
          ? t("component.player.engines.label_auto")
          : item.label,
      );
    });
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
      onFootMeta(t("component.player.engines.label_auto"));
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

  // группирует DASH-представления по высоте, выбирает совместимый кодек и строит меню в панели ArtPlayer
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

    const items = [
      {
        id: "auto",
        label: t("component.player.engines.label_auto"),
        key: "auto",
        rep: null,
      },
    ];
    for (const rep of byHeight.values()) {
      items.push({
        id: rep.key,
        label: rep.height
          ? `${rep.height}p`
          : `${Math.round((rep.bitrate || 0) / 1000)}k`,
        key: rep.key,
        rep,
      });
    }

    mountQualityControl(items, dashSelectedKey, (item) => {
      applyDashRepresentation(dash, item.rep, onRememberQuality);
    });
  }

  // строит меню явных качеств из ответа балансера и скрывает контрол, если вариант один
  function renderExplicitQualities(qualities, activeUrl, onPick) {
    const unique = [];
    const seenUrls = new Set();
    for (const item of qualities || []) {
      if (!item?.url || seenUrls.has(item.url)) continue;
      seenUrls.add(item.url);
      unique.push({
        id: item.url,
        label: item.label,
        url: item.url,
        raw: item,
      });
    }

    if (unique.length <= 1) {
      hasExplicitQualities = false;
      removeControl(art, QUALITY_CONTROL_NAME);
      return;
    }

    hasExplicitQualities = true;
    const active = unique.find((item) => item.url === activeUrl) || unique[0];
    onFootMeta(active.label);

    mountQualityControl(unique, active.id, (picked) => {
      onPick(picked.raw);
    });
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
      art.loading.show = false;
      onFatalError(
        t("component.player.engines.err_http_status", { status }),
        {
          suggestVlc: false,
        },
      );
      return;
    }
    if (contentType && contentType.toLowerCase().includes("text/html")) {
      art.loading.show = false;
      onFatalError(
        t("component.player.engines.err_html_response", {
          content_type: contentType,
        }),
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
      art.loading.show = false;
      onFatalError(
        t("component.player.engines.err_dash_missing"),
        { suggestVlc: false },
      );
      return;
    }

    if (useHls && !HlsLib) {
      art.loading.show = false;
      onFatalError(
        t("component.player.engines.err_hls_missing"),
        { suggestVlc: false },
      );
      return;
    }

    // seek откладывается до loadedmetadata, чтобы браузер уже знал длительность потока
    if (resumeTime > 0) {
      pendingResumeSeek = true;
    }

    // держим флаг initializing до loadedmetadata, чтобы ранний клик по play не вызывал AbortError
    initializing = true;
    wantPlay = Boolean(autoPlay);
    art.loading.show = true;

    const finishInit = () => {
      cleanupInitListener?.();
      cleanupInitListener = null;
      initializing = false;
      if (!isValidSeq(seq)) return;
      art.loading.show = false;
      if (resumeTime > 0) applySafeSeek(resumeTime);
      if (wantPlay) {
        videoEl.play().catch(() => {});
      }
    };

    const waitLoadedMetadata = () => {
      const onMeta = () => finishInit();
      videoEl.addEventListener("loadedmetadata", onMeta, { once: true });
      cleanupInitListener = () => {
        videoEl.removeEventListener("loadedmetadata", onMeta);
      };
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
        onSubtitlesUpdated?.();
      });

      dash.on(DashEvents.TEXT_TRACKS_ADDED || "allTextTracksAdded", () => {
        if (!isValidSeq(seq) || dashInstance !== dash) return;
        onSubtitlesUpdated?.();
      });

      dash.on(DashEvents.ERROR || "error", (ev) => {
        if (!isValidSeq(seq) || dashInstance !== dash) return;
        const rawErr = ev?.error;
        const errMsg =
          (typeof rawErr === "string" ? rawErr : rawErr?.message) ||
          ev?.event?.message ||
          t("component.player.engines.err_stream_fallback");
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
        initializing = false;
        cleanupInitListener?.();
        cleanupInitListener = null;
        art.loading.show = false;
        onFatalError(
          t("component.player.engines.err_dash", { err: errMsg }),
          {
            suggestVlc: false,
          },
        );
      });

      waitLoadedMetadata();
      dash.initialize(videoEl, streamUrl, false);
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
              onFootMeta(
                lvl.height
                  ? `${lvl.height}p`
                  : t("component.player.engines.label_max"),
              );
            } else {
              onFootMeta(t("component.player.engines.label_auto"));
            }
          }
          renderHlsLevels(hls, onRememberQuality);
        }

        onSubtitlesUpdated?.();

        if (videoEl.readyState >= 1) {
          finishInit();
        } else {
          waitLoadedMetadata();
        }
      });

      hls.on(HlsLib.Events.SUBTITLE_TRACKS_UPDATED, () => {
        if (!isValidSeq(seq) || hlsInstance !== hls) return;
        onSubtitlesUpdated?.(
          hls.subtitleTrack >= 0 ? `hls:${hls.subtitleTrack}` : null,
        );
      });

      hls.on(HlsLib.Events.ERROR, (_ev, data) => {
        if (!data.fatal || !isValidSeq(seq) || hlsInstance !== hls) return;
        pendingResumeSeek = false;
        initializing = false;
        cleanupInitListener?.();
        cleanupInitListener = null;
        art.loading.show = false;
        const httpStatus = data.response?.code;
        const errText = httpStatus
          ? t("component.player.engines.err_hls_http", {
              status: httpStatus,
              type: data.type,
              details: data.details,
            })
          : t("component.player.engines.err_hls", {
              type: data.type,
              details: data.details,
            });
        onFatalError(errText, {
          suggestVlc: true,
        });
      });
    } else {
      waitLoadedMetadata();
      videoEl.src = streamUrl;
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
    // сбрасывает признак явных качеств и убирает контрол перед открытием нового источника
    resetExplicitQualities: () => {
      hasExplicitQualities = false;
      removeControl(art, QUALITY_CONTROL_NAME);
    },
    // флаг отложенного seek нужен обработчикам прогресса, чтобы не сохранять позицию до восстановления
    isPendingResumeSeek: () => pendingResumeSeek,
    clearPendingResumeSeek: () => {
      pendingResumeSeek = false;
    },
    // геттеры движка для subtitles.js (дорожки) и player.js (проверка DASH для кнопки VLC)
    isDashActive: () => Boolean(dashInstance),
    getHls: () => hlsInstance,
    getDash: () => dashInstance,
    // управление состоянием инициализации потока для безопасного перехвата video.play
    isInitializing: () => initializing,
    requestPlay: () => {
      wantPlay = true;
      art.loading.show = true;
    },
    clearInitializing: () => {
      initializing = false;
      cleanupInitListener?.();
      cleanupInitListener = null;
    },
  };
}
