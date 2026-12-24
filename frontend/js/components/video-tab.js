// вкладка VIDEO страницы тайтла: запрашивает источники через get_video_sources, фильтрует их
// по сезону, серии и озвучке и подсвечивает активный и предыдущий слоты из get_title_sync
import { store, invoke } from "../store.js";
import { t } from "../i18n.js";
import {
  episodeKey,
  formatSlotSummary,
  setStatus,
  buildVideoQuery,
} from "../utils/media.js";

// ищет источник слота синхронизации по балансеру, озвучке и raw_voice, исключая уже занятый элемент
function findSlotMatch(list, slot, exclude = null) {
  if (!slot) return null;
  const balLow = slot.balancer.toLowerCase();
  const voiceLow = slot.voice.toLowerCase();
  const rawLow = slot.raw_voice ? slot.raw_voice.toLowerCase() : null;

  if (rawLow) {
    const exact = list.find(
      (src) =>
        src !== exclude &&
        src.balancer.toLowerCase() === balLow &&
        src.voice.toLowerCase() === voiceLow &&
        (src.raw_voice || "").toLowerCase() === rawLow,
    );
    if (exact) return exact;
  }

  return (
    list.find(
      (src) =>
        src !== exclude &&
        src.balancer.toLowerCase() === balLow &&
        src.voice.toLowerCase() === voiceLow,
    ) ?? null
  );
}

// создает контроллер вкладки и связывает его с getTitleSync и колбэком onPlay из player.js
export function createVideoTab({
  el,
  mediaType,
  getDetails,
  getTitleSync,
  isDestroyed,
  onPlay,
}) {
  let videoLoading = false;
  let videoFeed = null;
  let selectedSeason = null;
  let selectedEpisode = null;
  let selectedVoice = null;
  let syncWarnings = [];

  // оставляет источники выбранной серии и общие для всего сезона (episode === null)
  function getFilteredByEpisode() {
    if (!videoFeed) return [];
    if (selectedEpisode == null) return videoFeed.sources;
    return videoFeed.sources.filter(
      (s) => s.episode === selectedEpisode || s.episode === null,
    );
  }

  // показывает активный и предыдущий слоты, а также предупреждения о недоступных озвучках и сериях
  function renderSyncBar() {
    const watching = getTitleSync()?.watching;
    const hasWarn = syncWarnings.length > 0;

    if (!watching && !hasWarn) {
      el.syncBar.hidden = true;
      return;
    }

    if (watching?.active) {
      el.syncActive.textContent = formatSlotSummary(mediaType, watching.active);
      el.syncActive.hidden = false;
    } else {
      el.syncActive.hidden = true;
    }

    if (watching?.previous) {
      el.syncPrev.textContent = formatSlotSummary(mediaType, watching.previous);
      el.syncPrev.hidden = false;
    } else {
      el.syncPrev.hidden = true;
    }

    if (hasWarn) {
      el.syncWarn.textContent = syncWarnings.join(" · ");
      el.syncWarn.hidden = false;
    } else {
      el.syncWarn.hidden = true;
    }

    el.syncBar.hidden = false;
  }

  // выбирает озвучку по активному слоту и preferred_voices, записывая предупреждение при подмене
  function pickPreferredVoice(availableVoices) {
    const watching = getTitleSync()?.watching;
    if (!watching) return availableVoices[0] ?? null;

    const candidates = [
      watching.active?.voice,
      ...(watching.preferred_voices || []),
    ].filter(Boolean);

    for (const pref of candidates) {
      const match = availableVoices.find(
        (v) => v.toLowerCase() === pref.toLowerCase(),
      );
      if (match) {
        if (
          watching.active?.voice &&
          match.toLowerCase() !== watching.active.voice.toLowerCase()
        ) {
          syncWarnings.push(
            t("component.video_tab.voice_unavailable_switched", {
              saved: watching.active.voice,
              selected: match,
            }),
          );
        }
        return match;
      }
    }

    if (watching.active?.voice) {
      syncWarnings.push(
        t("component.video_tab.voice_unavailable_saved", {
          saved: watching.active.voice,
        }),
      );
    }
    return availableVoices[0] ?? null;
  }

  // рисует сезоны и серии, помечает просмотренные и начатые по timecodes
  // и при restoreFromSync восстанавливает серию из активного слота
  function renderSeasonAndEpisodeFilters(restoreFromSync = false) {
    const details = getDetails();
    if (!videoFeed || details?.media_type !== "tv") {
      el.seasonsWrap.hidden = true;
      el.episodesWrap.hidden = true;
      return;
    }

    const titleSync = getTitleSync();
    const savedSlot = titleSync?.watching?.active;

    if (videoFeed.seasons.length > 0) {
      const buttons = videoFeed.seasons.map((sNum) => {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "bp-btn bp-btn--sm video-pill";
        btn.textContent = `S${String(sNum).padStart(2, "0")}`;
        btn.dataset.active = String(sNum === selectedSeason);
        btn.setAttribute("aria-pressed", String(sNum === selectedSeason));
        btn.addEventListener("click", () => {
          if (sNum === selectedSeason || videoLoading) return;
          selectedSeason = sNum;
          selectedEpisode = null;
          selectedVoice = null;
          fetchSources(sNum, false);
        });
        return btn;
      });
      el.seasons.replaceChildren(...buttons);
      el.seasonsWrap.hidden = false;
    } else {
      el.seasonsWrap.hidden = true;
    }

    if (videoFeed.episodes.length > 0) {
      if (
        restoreFromSync &&
        savedSlot &&
        savedSlot.season === selectedSeason &&
        savedSlot.episode != null
      ) {
        if (videoFeed.episodes.includes(savedSlot.episode)) {
          selectedEpisode = savedSlot.episode;
        } else {
          const maxEp = videoFeed.episodes[videoFeed.episodes.length - 1];
          const savedSeason = String(savedSlot.season).padStart(2, "0");
          const savedEpisode = String(savedSlot.episode).padStart(2, "0");
          const maxEpisode = String(maxEp).padStart(2, "0");
          syncWarnings.push(
            t("component.video_tab.stopped_at_but_available", {
              season: savedSeason,
              episode: savedEpisode,
              max_episode: maxEpisode,
            }),
          );
          selectedEpisode = maxEp;
        }
      }

      if (
        selectedEpisode == null ||
        !videoFeed.episodes.includes(selectedEpisode)
      ) {
        selectedEpisode = videoFeed.episodes[0];
      }

      const timecodes = titleSync?.timecodes || {};
      const buttons = videoFeed.episodes.map((eNum) => {
        const btn = document.createElement("button");
        btn.type = "button";
        btn.className = "bp-btn bp-btn--sm video-pill";
        const tc = timecodes[episodeKey("tv", selectedSeason, eNum)];
        let suffix = "";
        if (tc) {
          if (tc.percent >= 90) {
            suffix = " ✓";
            btn.dataset.watched = "true";
          } else if (tc.percent >= 3) {
            suffix = ` ${Math.round(tc.percent)}%`;
            btn.dataset.inProgress = "true";
          }
        }
        btn.textContent = `E${String(eNum).padStart(2, "0")}${suffix}`;
        btn.dataset.active = String(eNum === selectedEpisode);
        btn.setAttribute("aria-pressed", String(eNum === selectedEpisode));
        btn.addEventListener("click", () => {
          selectedEpisode = eNum;
          syncWarnings = [];
          renderSeasonAndEpisodeFilters(false);
          renderVoiceFilter(false);
          renderSourcesList();
          renderSyncBar();
        });
        return btn;
      });
      el.episodes.replaceChildren(...buttons);
      el.episodesWrap.hidden = false;
    } else {
      el.episodesWrap.hidden = true;
    }
  }

  // группирует доступные озвучки по эпизоду и при необходимости восстанавливает предпочитаемую
  function renderVoiceFilter(restoreFromSync = false) {
    const epSources = getFilteredByEpisode();
    const voiceMap = new Map();
    for (const s of epSources) {
      voiceMap.set(s.voice, (voiceMap.get(s.voice) ?? 0) + 1);
    }

    const voices = Array.from(voiceMap.keys());
    if (voices.length === 0) {
      el.voicesWrap.hidden = true;
      return;
    }

    if (restoreFromSync || !selectedVoice || !voiceMap.has(selectedVoice)) {
      selectedVoice = pickPreferredVoice(voices);
    }

    const buttons = voices.map((voice) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "bp-btn bp-btn--sm voice-filter__btn";
      btn.textContent = voice;
      const isActive = voice === selectedVoice;
      btn.dataset.active = String(isActive);
      btn.setAttribute("aria-pressed", String(isActive));
      btn.addEventListener("click", () => {
        selectedVoice = voice;
        renderVoiceFilter(false);
        renderSourcesList();
      });
      return btn;
    });

    el.voices.replaceChildren(...buttons);
    el.voicesWrap.hidden = false;
  }

  // поднимает активный и предыдущий слоты в начало списка и рисует строки источников,
  // клик по которым передает источник в onPlay (player.open)
  function renderSourcesList() {
    const epSources = getFilteredByEpisode();
    const filtered = (
      selectedVoice
        ? epSources.filter((s) => s.voice === selectedVoice)
        : epSources
    ).slice();

    if (filtered.length === 0) {
      el.sourcesWrap.hidden = true;
      return;
    }

    const titleSync = getTitleSync();
    const activeSlot = titleSync?.watching?.active;
    const prevSlot = titleSync?.watching?.previous;

    const activeMatch = findSlotMatch(filtered, activeSlot);
    const prevMatch = findSlotMatch(filtered, prevSlot, activeMatch);

    filtered.sort((a, b) => {
      const score = (s) => (s === activeMatch ? 2 : s === prevMatch ? 1 : 0);
      return score(b) - score(a);
    });

    const rows = filtered.map((src) => {
      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "video-source-row";

      const isActiveSrc = src === activeMatch;
      const isPrevSrc = !isActiveSrc && src === prevMatch;
      if (isActiveSrc) btn.dataset.syncSlot = "active";
      else if (isPrevSrc) btn.dataset.syncSlot = "previous";

      const infoWrap = document.createElement("span");
      infoWrap.className = "video-source-row__info bp-flex bp-center bp-gap-2";

      const nameEl = document.createElement("span");
      nameEl.className = "video-source-row__name";
      const note =
        src.raw_voice && src.raw_voice.toLowerCase() !== src.voice.toLowerCase()
          ? ` (${src.raw_voice})`
          : "";
      nameEl.textContent = `${src.balancer}${note}`;
      infoWrap.appendChild(nameEl);

      if (isActiveSrc || isPrevSrc) {
        const badge = document.createElement("span");
        badge.className = `video-source-row__badge bp-status ${isActiveSrc ? "bp-status--ok" : "bp-status--warn"}`;
        badge.dataset.slot = isActiveSrc ? "active" : "previous";
        infoWrap.prepend(badge);
      }

      const qualityEl = document.createElement("span");
      qualityEl.className = "video-source-row__quality bp-muted";
      qualityEl.textContent = src.quality;

      btn.append(infoWrap, qualityEl);
      btn.addEventListener("click", () => onPlay(src));
      return btn;
    });

    el.sources.replaceChildren(...rows);
    el.sourcesWrap.hidden = false;
  }

  // обновляет счетчики проверенных балансеров, озвучек и источников
  function updateMeta(feed) {
    el.videoMeta.textContent = t("component.video_tab.meta", {
      balancers: feed.balancers_checked,
      voices: feed.voices.length,
      sources: feed.sources.length,
    });
  }

  // запрашивает get_video_sources с учетом сезона и перерисовывает фильтры;
  // без запущенного Lampac показываем остановленный статус
  async function fetchSources(season = null, restoreFromSync = false) {
    const details = getDetails();
    if (!details || videoLoading) return;
    if (store.status?.server_phase !== "running") {
      setStatus(
        el.videoStatus,
        "stopped",
        t("component.video_tab.server_not_running"),
      );
      return;
    }

    videoLoading = true;
    syncWarnings = [];
    el.btnVideoRefresh.disabled = true;
    el.voicesWrap.hidden = true;
    el.sourcesWrap.hidden = true;
    setStatus(el.videoStatus, "busy", t("component.video_tab.polling_sources"));

    try {
      const feed = await invoke("get_video_sources", {
        query: buildVideoQuery(details, season),
      });
      if (isDestroyed()) return;

      videoFeed = feed;
      selectedSeason = feed.active_season ?? selectedSeason;
      updateMeta(feed);

      if (feed.sources.length === 0) {
        setStatus(
          el.videoStatus,
          "error",
          t("component.video_tab.no_sources_found", {
            count: feed.balancers_checked,
          }),
        );
        renderSyncBar();
        return;
      }

      setStatus(el.videoStatus, "ok", "");
      renderSeasonAndEpisodeFilters(restoreFromSync);
      renderVoiceFilter(restoreFromSync);
      renderSourcesList();
      renderSyncBar();
    } catch (err) {
      if (isDestroyed()) return;
      setStatus(
        el.videoStatus,
        "error",
        t("component.video_tab.err_load_video", { err }),
      );
    } finally {
      videoLoading = false;
      if (!isDestroyed()) el.btnVideoRefresh.disabled = false;
    }
  }

  el.btnVideoRefresh.addEventListener("click", () =>
    fetchSources(selectedSeason, false),
  );

  return {
    // лениво загружает источники при первом открытии вкладки, начиная с сезона активного слота
    ensureLoaded() {
      const details = getDetails();
      if (!details || videoFeed || videoLoading) return;
      const initSeason =
        selectedSeason ??
        (details.media_type === "tv"
          ? (getTitleSync()?.watching?.active?.season ?? null)
          : null);
      fetchSources(initSeason, true);
    },

    renderSyncBar,

    // перерисовывает панель после успешного коммита прогресса из плеера
    refreshAfterSync() {
      renderSyncBar();
      if (videoFeed) {
        renderSeasonAndEpisodeFilters(false);
        renderSourcesList();
      }
    },

    getFeed() {
      return videoFeed;
    },

    getSelection() {
      return {
        season: selectedSeason,
        episode: selectedEpisode,
      };
    },

    // применяет выбор серии и озвучки после перехода плеера на следующую серию
    applyExternalSelection({ feed, season, episode, voice }) {
      if (feed && feed !== videoFeed) {
        videoFeed = feed;
        updateMeta(feed);
      }
      selectedSeason = season;
      selectedEpisode = episode;
      selectedVoice = voice;
      syncWarnings = [];
      renderSeasonAndEpisodeFilters(false);
      renderVoiceFilter(false);
      renderSourcesList();
      renderSyncBar();
    },
  };
}
