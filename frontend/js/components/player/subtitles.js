// контроллер субтитров плеера: внешние WebVTT через fetch_subtitle_vtt, дорожки HLS/DASH
// и переключение активного трека на элементе <video>
import { invoke } from "../../store.js";

// создает контроллер с ленивыми геттерами движков HLS и DASH из engines.js
export function createSubtitlesController({
  videoEl,
  containerEl,
  isValidSeq,
  getHls,
  getDash,
}) {
  let activeSubBlobUrls = [];
  let loadedExternalTracks = [];

  // освобождает blob-URL внешних субтитров и очищает контейнер кнопок
  function clear() {
    for (const u of activeSubBlobUrls) {
      URL.revokeObjectURL(u);
    }
    activeSubBlobUrls = [];
    loadedExternalTracks = [];
    containerEl.hidden = true;
    containerEl.replaceChildren();
  }

  // собирает кнопки SUB: OFF, внешних, HLS и DASH дорожек, скрывая панель без вариантов
  function render(activeKey = "off") {
    const options = [{ key: "off", label: "SUB: OFF" }];

    loadedExternalTracks.forEach((item, i) => {
      options.push({ key: `ext:${i}`, label: item.label });
    });

    const hls = getHls();
    if (hls && hls.subtitleTracks?.length) {
      hls.subtitleTracks.forEach((t, i) => {
        options.push({
          key: `hls:${i}`,
          label: t.name || t.lang || `HLS #${i + 1}`,
        });
      });
    }

    const dash = getDash();
    if (dash && typeof dash.getTracksFor === "function") {
      const dashTracks = dash.getTracksFor("text") || [];
      dashTracks.forEach((t, i) => {
        const label = t.labels?.[0]?.text || t.lang || t.id || `DASH #${i + 1}`;
        options.push({ key: `dash:${i}`, label });
      });
    }

    if (options.length <= 1) {
      containerEl.hidden = true;
      containerEl.replaceChildren();
      return;
    }

    const buttons = options.map((opt) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "bp-btn bp-btn--sm";
      btn.textContent = opt.label;
      btn.dataset.active = String(opt.key === activeKey);
      btn.addEventListener("click", () => select(opt.key));
      return btn;
    });

    containerEl.replaceChildren(...buttons);
    containerEl.hidden = false;
  }

  // выключает все дорожки и включает выбранную (внешнюю, HLS или DASH)
  function select(key) {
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
      if (item) item.track.mode = "showing";
    } else if (key.startsWith("hls:") && hls) {
      hls.subtitleTrack = Number(key.slice(4));
    } else if (
      key.startsWith("dash:") &&
      dash &&
      typeof dash.setTextTrack === "function"
    ) {
      dash.setTextTrack(Number(key.slice(5)));
    }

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
      videoEl.appendChild(trackEl);

      const idx = loadedExternalTracks.length;
      loadedExternalTracks.push({ label: res.label, track: trackEl.track });
      trackEl.track.mode = "disabled";

      const key = `ext:${idx}`;
      if (!firstKey) firstKey = key;
      // предпочитаем русскую дорожку по метке, иначе включим первую
      if (!ruKey && /рус|rus|ru/i.test(res.label)) ruKey = key;
    }

    if (autoEnable && (ruKey || firstKey)) {
      select(ruKey || firstKey);
    } else {
      render("off");
    }
  }

  return { clear, render, select, loadExternal };
}
