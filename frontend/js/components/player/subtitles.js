// контроллер субтитров плеера: внешние WebVTT через fetch_subtitle_vtt, дорожки HLS/DASH,
// выбор активного трека в панели ArtPlayer и собственный слой отрисовки реплик
import { invoke } from "../../store.js";
import { t } from "../../i18n.js";

const SUB_CONTROL_NAME = "pluck-subtitles";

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

// создает контроллер субтитров с привязкой к ArtPlayer и ленивыми геттерами HLS/DASH из engines.js
export function createSubtitlesController({
  art,
  isValidSeq,
  getHls,
  getDash,
}) {
  const videoEl = art.video;
  const hostEl = art.template?.$player || art.template?.$root;
  const overlayEl = document.createElement("div");
  overlayEl.className = "pluck-subtitles";
  overlayEl.hidden = true;
  hostEl?.appendChild(overlayEl);

  const boundTracks = new WeakSet();
  let activeSubBlobUrls = [];
  let loadedExternalTracks = [];
  let currentKey = "off";

  // сбрасывает слой реплик перед обновлением или отключением субтитров
  function clearOverlay() {
    overlayEl.hidden = true;
    overlayEl.replaceChildren();
  }

  // собирает активные реплики выбранной дорожки (внешней, HLS или DASH) и рисует их в слое
  function syncActiveCues() {
    if (currentKey === "off") {
      clearOverlay();
      return;
    }

    const activeTracks = [];
    if (currentKey.startsWith("ext:")) {
      const idx = Number(currentKey.slice(4));
      const item = loadedExternalTracks[idx];
      if (item?.track) activeTracks.push(item.track);
    } else if (videoEl.textTracks) {
      const externalSet = new Set(loadedExternalTracks.map((i) => i.track));
      for (const track of videoEl.textTracks) {
        if (externalSet.has(track)) continue;
        if (track.mode === "showing") activeTracks.push(track);
      }
    }

    const nodes = [];
    for (const track of activeTracks) {
      const cues = track.activeCues;
      if (!cues || cues.length === 0) continue;
      for (const cue of cues) {
        const rawText = (cue.text || "").trim();
        if (!rawText) continue;

        const line = document.createElement("span");
        line.className = "pluck-subtitles__line";
        if (typeof cue.getCueAsHTML === "function") {
          line.appendChild(cue.getCueAsHTML());
        } else {
          line.textContent = rawText;
        }
        nodes.push(line);
      }
    }

    if (nodes.length === 0) {
      clearOverlay();
      return;
    }

    overlayEl.replaceChildren(...nodes);
    overlayEl.hidden = false;
  }

  // подписывает дорожку video на cuechange, чтобы слой реплик обновлялся сразу
  function bindTrack(track) {
    if (!track || boundTracks.has(track)) return;
    boundTracks.add(track);
    track.addEventListener("cuechange", syncActiveCues);
  }

  function bindAllVideoTracks() {
    if (!videoEl.textTracks) return;
    for (const track of videoEl.textTracks) {
      bindTrack(track);
    }
  }

  const onTrackAdded = (ev) => {
    bindTrack(ev?.track);
    syncActiveCues();
  };

  bindAllVideoTracks();
  videoEl.textTracks?.addEventListener?.("addtrack", onTrackAdded);
  videoEl.textTracks?.addEventListener?.("change", syncActiveCues);
  videoEl.addEventListener("seeked", syncActiveCues);

  // собирает доступные варианты: выкл, внешние WebVTT, HLS и DASH дорожки
  function collectOptions() {
    const options = [
      { key: "off", label: t("component.player.subtitles.off") },
    ];

    loadedExternalTracks.forEach((item, i) => {
      options.push({ key: `ext:${i}`, label: item.label });
    });

    const hls = getHls();
    if (hls && hls.subtitleTracks?.length) {
      hls.subtitleTracks.forEach((track, i) => {
        options.push({
          key: `hls:${i}`,
          label:
            track.name ||
            track.lang ||
            t("component.player.subtitles.hls_track", { index: i + 1 }),
        });
      });
    }

    const dash = getDash();
    if (dash && typeof dash.getTracksFor === "function") {
      const dashTracks = dash.getTracksFor("text") || [];
      dashTracks.forEach((track, i) => {
        const label =
          track.labels?.[0]?.text ||
          track.lang ||
          track.id ||
          t("component.player.subtitles.dash_track", { index: i + 1 });
        options.push({ key: `dash:${i}`, label });
      });
    }

    return options;
  }

  // отключает прежнюю дорожку и включает выбранную, не пересобирая меню в панели ArtPlayer
  function applySelection(key) {
    currentKey = key;

    for (const item of loadedExternalTracks) {
      item.track.mode = "disabled";
    }

    const hls = getHls();
    if (hls) hls.subtitleTrack = -1;

    const dash = getDash();
    if (dash && typeof dash.setTextTrack === "function") {
      dash.setTextTrack(-1);
    }

    if (key.startsWith("ext:")) {
      const idx = Number(key.slice(4));
      const item = loadedExternalTracks[idx];
      if (item) {
        // режим hidden загружает реплики и отправляет cuechange без нативной отрисовки браузера
        item.track.mode = "hidden";
      }
    } else if (key.startsWith("hls:") && hls) {
      hls.subtitleTrack = Number(key.slice(4));
    } else if (
      key.startsWith("dash:") &&
      dash &&
      typeof dash.setTextTrack === "function"
    ) {
      dash.setTextTrack(Number(key.slice(5)));
    }

    bindAllVideoTracks();
    syncActiveCues();
  }

  // удаляет добавленные track-элементы, освобождает blob-URL и убирает контрол из панели ArtPlayer
  function clear() {
    currentKey = "off";
    clearOverlay();
    for (const item of loadedExternalTracks) {
      item.track.mode = "disabled";
      item.trackEl.remove();
    }
    for (const u of activeSubBlobUrls) {
      URL.revokeObjectURL(u);
    }
    activeSubBlobUrls = [];
    loadedExternalTracks = [];
    removeControl(art, SUB_CONTROL_NAME);
  }

  // обновляет список субтитров в панели ArtPlayer или убирает контрол, если вариантов нет
  function render(activeKey = null) {
    const options = collectOptions();
    if (options.length <= 1) {
      removeControl(art, SUB_CONTROL_NAME);
      return;
    }

    const desiredKey = activeKey ?? currentKey;
    const validKey = options.some((o) => o.key === desiredKey)
      ? desiredKey
      : "off";
    currentKey = validKey;

    setControl(art, {
      name: SUB_CONTROL_NAME,
      position: "right",
      index: 12,
      html:
        validKey === "off"
          ? t("component.player.subtitles.label_sub")
          : t("component.player.subtitles.label_sub_on"),
      selector: options.map((opt) => ({
        default: opt.key === validKey,
        html: opt.label,
        key: opt.key,
      })),
      onSelect(item) {
        applySelection(item.key);
        return item.key === "off"
          ? t("component.player.subtitles.label_sub")
          : t("component.player.subtitles.label_sub_on");
      },
    });
  }

  // программно выбирает дорожку и синхронизирует состояние кнопки в панели плеера
  function select(key) {
    applySelection(key);
    render(key);
  }

  // скачивает внешние субтитры через Rust (fetch_subtitle_vtt), создает track с blob-URL
  // и при autoEnable включает русскую дорожку или первую доступную
  async function loadExternal(subtitles, autoEnable, seq) {
    if (!subtitles || subtitles.length === 0) return;

    const results = await Promise.all(
      subtitles.map(async (sub) => {
        try {
          const vtt = await invoke("fetch_subtitle_vtt", { url: sub.url });
          return { label: sub.label, vtt };
        } catch (_) {
          return null;
        }
      }),
    );

    // отбрасываем результат, если плеер уже переключил источник или закрылся
    if (!isValidSeq(seq)) return;

    let firstKey = null;
    let ruKey = null;

    for (const res of results) {
      if (!res) continue;
      const blob = new Blob([res.vtt], { type: "text/vtt;charset=utf-8" });
      const blobUrl = URL.createObjectURL(blob);
      activeSubBlobUrls.push(blobUrl);

      const trackEl = document.createElement("track");
      trackEl.kind = "subtitles";
      trackEl.label = res.label;
      trackEl.src = blobUrl;
      trackEl.addEventListener("load", syncActiveCues);
      videoEl.appendChild(trackEl);

      const idx = loadedExternalTracks.length;
      loadedExternalTracks.push({
        label: res.label,
        trackEl,
        track: trackEl.track,
      });
      trackEl.track.mode = "disabled";
      bindTrack(trackEl.track);

      const key = `ext:${idx}`;
      if (!firstKey) firstKey = key;
      // предпочитаем русскую дорожку по метке, иначе включим первую
      if (!ruKey && /рус|rus|ru/i.test(res.label)) ruKey = key;
    }

    if (autoEnable && (ruKey || firstKey)) {
      select(ruKey || firstKey);
    } else {
      render();
    }
  }

  // снимает обработчики дорожек и удаляет DOM-слой субтитров при уничтожении плеера
  function destroy() {
    clear();
    videoEl.textTracks?.removeEventListener?.("addtrack", onTrackAdded);
    videoEl.textTracks?.removeEventListener?.("change", syncActiveCues);
    videoEl.removeEventListener("seeked", syncActiveCues);
    overlayEl.remove();
  }

  return { clear, render, select, loadExternal, destroy };
}
