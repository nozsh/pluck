// страница тайтла: загружает детали через get_media_details и синхронизацию через get_title_sync,
// собирает вкладку VIDEO (video-tab.js) и модальный плеер (player.js) и показывает полосу продолжения просмотра
import {
  store,
  subscribe,
  invoke,
  invalidateWatchingList,
  invalidateViewedList,
} from "../store.js";
import { fmtDuration, formatSlotSummary, setStatus } from "../utils/media.js";
import { createVideoTab } from "../components/video-tab.js";
import { createPlayer } from "../components/player.js";

// карточка актера со ссылкой на страницу персоны
function createCastCard(person) {
  const article = document.createElement("article");
  article.className =
    "cast-card bp-frame bp-frame--flush bp-img--cover bp-frame--crosshair bp-p-2 bp-gap-2";
  article.dataset.personId = String(person.id);
  article.setAttribute("role", "link");
  article.tabIndex = 0;

  const openPerson = () => {
    window.location.hash = `#/person/${person.id}`;
  };
  article.addEventListener("click", openPerson);
  article.addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      openPerson();
    }
  });

  const photoWrap = document.createElement("div");
  photoWrap.className = "cast-card__photo";

  if (person.photo_url) {
    const img = document.createElement("img");
    img.className = "cast-card__img bp-aspect-1x1";
    img.src = person.photo_url;
    img.alt = person.name;
    img.loading = "lazy";
    photoWrap.appendChild(img);
  } else {
    const empty = document.createElement("span");
    empty.className = "cast-card__placeholder";
    empty.textContent = "NO PHOTO";
    photoWrap.appendChild(empty);
  }
  article.appendChild(photoWrap);

  const body = document.createElement("div");
  body.className = "cast-card__body";

  const name = document.createElement("h3");
  name.className = "cast-card__name bp-strong";
  name.textContent = person.name;
  name.title = person.name;
  body.appendChild(name);

  if (person.character) {
    const role = document.createElement("p");
    role.className = "cast-card__role";
    role.textContent = person.character;
    body.appendChild(role);
  }

  article.appendChild(body);
  return article;
}

// монтирует страницу и связывает videoTab и player через общие геттеры состояния
export function mount(root, params = {}) {
  const q = (sel) => root.querySelector(sel);

  const el = {
    tabInfo: q("#tab-info"),
    tabVideo: q("#tab-video"),
    panelInfo: q("#panel-info"),
    panelVideo: q("#panel-video"),
    metaId: q("#title-meta-id"),
    status: q("#title-status"),
    content: q("#title-content"),
    resumeBar: q("#title-resume-bar"),
    resumeText: q("#title-resume-text"),
    resumeActions: q("#title-resume-actions"),
    backdropWrap: q("#title-backdrop-wrap"),
    backdrop: q("#title-backdrop"),
    poster: q("#title-poster"),
    posterPlaceholder: q("#title-poster-placeholder"),
    name: q("#title-name"),
    original: q("#title-original"),
    tagline: q("#title-tagline"),
    year: q("#title-year"),
    type: q("#title-type"),
    rating: q("#title-rating"),
    duration: q("#title-duration"),
    releaseStatus: q("#title-release-status"),
    genres: q("#title-genres"),
    countries: q("#title-countries"),
    directorsLabel: q("#title-directors-label"),
    directors: q("#title-directors"),
    overview: q("#title-overview"),
    castSection: q("#title-cast-section"),
    castList: q("#title-cast-list"),
  };

  const { mediaType, id } = params;
  let destroyed = false;
  let loadingDetails = false;
  let details = null;
  let titleSync = null;
  let activeTab = "info";

  el.metaId.textContent = `${String(mediaType ?? "?").toUpperCase()} // TMDB:${id ?? "?"}`;

  // подключаем вкладку VIDEO и плеер, передавая им геттеры текущих деталей и синхронизации

  const videoTab = createVideoTab({
    el: {
      videoMeta: q("#video-meta"),
      btnVideoRefresh: q("#btn-video-refresh"),
      videoStatus: q("#video-status"),
      syncBar: q("#video-sync-bar"),
      syncActive: q("#video-sync-active"),
      syncPrev: q("#video-sync-prev"),
      syncWarn: q("#video-sync-warn"),
      seasonsWrap: q("#video-seasons-wrap"),
      seasons: q("#video-seasons"),
      episodesWrap: q("#video-episodes-wrap"),
      episodes: q("#video-episodes"),
      voicesWrap: q("#video-voices-wrap"),
      voices: q("#video-voices"),
      sourcesWrap: q("#video-sources-wrap"),
      sources: q("#video-sources"),
    },
    mediaType,
    getDetails: () => details,
    getTitleSync: () => titleSync,
    isDestroyed: () => destroyed,
    onPlay: (src) => player.open(src),
  });

  // onSyncUpdated обновляет полосу просмотра и слоты на вкладке VIDEO после коммита прогресса
  const player = createPlayer({
    el: {
      modal: q("#player-modal"),
      playerTitle: q("#player-title"),
      playerStatus: q("#player-status"),
      playerVideo: q("#player-video"),
      playerQualities: q("#player-qualities"),
      playerSubtitles: q("#player-subtitles"),
      playerFootMeta: q("#player-foot-meta"),
      btnOpenVlc: q("#btn-player-open-vlc"),
      btnJumpSaved: q("#btn-player-jump-saved"),
      btnNextEp: q("#btn-player-next-ep"),
    },
    mediaType,
    getDetails: () => details,
    getTitleSync: () => titleSync,
    getVideoFeed: () => videoTab.getFeed(),
    getSelection: () => videoTab.getSelection(),
    isDestroyed: () => destroyed,
    onSyncUpdated: (updated) => {
      titleSync = updated;
      renderResumeBar();
      videoTab.refreshAfterSync();
    },
    onEpisodeSwitched: (next) => {
      videoTab.applyExternalSelection(next);
    },
  });

  // полоса статуса просмотра на вкладке INFO с действиями mark_title_viewed,
  // remove_from_watching и remove_from_viewed

  // рисует состояние watching или is_viewed и соответствующие кнопки действий
  function renderResumeBar() {
    if (!titleSync || !details) {
      el.resumeBar.hidden = true;
      el.resumeActions.replaceChildren();
      return;
    }

    if (titleSync.watching) {
      el.resumeText.textContent = formatSlotSummary(
        mediaType,
        titleSync.watching.active,
      );

      const btnResume = document.createElement("button");
      btnResume.type = "button";
      btnResume.className = "bp-btn bp-btn--sm bp-btn--primary";
      btnResume.textContent = "Продолжить";
      btnResume.addEventListener("click", () => switchTab("video"));

      const btnViewed = document.createElement("button");
      btnViewed.type = "button";
      btnViewed.className = "bp-btn bp-btn--sm bp-btn--ghost";
      btnViewed.textContent = "✓ Просмотрено";
      btnViewed.addEventListener("click", async () => {
        btnViewed.disabled = true;
        try {
          await invoke("mark_title_viewed", {
            payload: {
              id: details.id,
              media_type: details.media_type,
              title: details.title,
              original_title: details.original_title,
              year: details.year,
              poster_url: details.poster_url,
            },
          });
          invalidateWatchingList();
          invalidateViewedList();
          await fetchTitleSync();
        } finally {
          btnViewed.disabled = false;
        }
      });

      const btnDrop = document.createElement("button");
      btnDrop.type = "button";
      btnDrop.className = "bp-btn bp-btn--sm bp-btn--danger";
      btnDrop.textContent = "✕ Убрать";
      btnDrop.addEventListener("click", async () => {
        btnDrop.disabled = true;
        try {
          await invoke("remove_from_watching", { mediaType, id });
          invalidateWatchingList();
          await fetchTitleSync();
        } finally {
          btnDrop.disabled = false;
        }
      });

      el.resumeActions.replaceChildren(btnResume, btnViewed, btnDrop);
      el.resumeBar.hidden = false;
      return;
    }

    if (titleSync.is_viewed) {
      el.resumeText.textContent = "Статус: Просмотрено ✓";

      const btnUnview = document.createElement("button");
      btnUnview.type = "button";
      btnUnview.className = "bp-btn bp-btn--sm";
      btnUnview.textContent = "✕ Убрать из просмотренных";
      btnUnview.addEventListener("click", async () => {
        btnUnview.disabled = true;
        try {
          await invoke("remove_from_viewed", { mediaType, id });
          invalidateViewedList();
          await fetchTitleSync();
        } finally {
          btnUnview.disabled = false;
        }
      });

      el.resumeActions.replaceChildren(btnUnview);
      el.resumeBar.hidden = false;
      return;
    }

    el.resumeText.textContent = "";
    el.resumeActions.replaceChildren();
    el.resumeBar.hidden = true;
  }

  // получает get_title_sync и обновляет полосу и панель синхронизации видео; ошибки не блокируют страницу
  async function fetchTitleSync() {
    if (!mediaType || !id) return;
    try {
      const data = await invoke("get_title_sync", { mediaType, id });
      if (destroyed) return;
      titleSync = data;
      renderResumeBar();
      videoTab.renderSyncBar();
    } catch (_) {}
  }

  // переключение вкладок INFO и VIDEO с ленивой загрузкой источников

  function switchTab(tab) {
    activeTab = tab;
    const isVideo = tab === "video";
    el.tabInfo.setAttribute("aria-selected", String(!isVideo));
    el.tabVideo.setAttribute("aria-selected", String(isVideo));
    el.panelInfo.hidden = isVideo;
    el.panelVideo.hidden = !isVideo;

    if (isVideo) {
      videoTab.ensureLoaded();
    }
  }

  el.tabInfo.addEventListener("click", () => switchTab("info"));
  el.tabVideo.addEventListener("click", () => switchTab("video"));

  // загрузка и отрисовка вкладки INFO

  // заполняет карточку тайтла, характеристики и список актеров из get_media_details
  function renderDetails(d) {
    const ids = [`${d.media_type.toUpperCase()}`, `TMDB:${d.id}`];
    if (d.imdb_id) ids.push(`IMDB:${d.imdb_id}`);
    el.metaId.textContent = ids.join(" // ");

    if (d.backdrop_url) {
      el.backdrop.src = d.backdrop_url;
      el.backdrop.alt = d.title;
      el.backdropWrap.hidden = false;
    } else {
      el.backdropWrap.hidden = true;
    }

    if (d.poster_url) {
      el.poster.src = d.poster_url;
      el.poster.alt = d.title;
      el.poster.hidden = false;
      el.posterPlaceholder.hidden = true;
    } else {
      el.poster.hidden = true;
      el.posterPlaceholder.hidden = false;
    }

    el.name.textContent = d.title;

    if (d.original_title && d.original_title !== d.title) {
      el.original.textContent = d.original_title;
      el.original.hidden = false;
    } else {
      el.original.hidden = true;
    }

    if (d.tagline) {
      el.tagline.textContent = d.tagline;
      el.tagline.hidden = false;
    } else {
      el.tagline.hidden = true;
    }

    el.year.textContent = d.year ?? "—";
    el.type.textContent = d.media_type === "tv" ? "SERIES" : "MOVIE";
    el.rating.textContent =
      d.rating > 0 ? `★ ${d.rating.toFixed(1)} (${d.vote_count})` : "—";
    el.duration.textContent = fmtDuration(d);
    el.releaseStatus.textContent = d.status ?? "—";
    el.genres.textContent = d.genres.length ? d.genres.join(", ") : "—";
    el.countries.textContent = d.countries.length
      ? d.countries.join(", ")
      : "—";
    el.directorsLabel.textContent =
      d.media_type === "tv" ? "СОЗДАТЕЛИ" : "РЕЖИССЕР(Ы)";
    el.directors.textContent = d.directors.length
      ? d.directors.join(", ")
      : "—";
    el.overview.textContent = d.overview || "Описание отсутствует.";

    if (d.cast.length > 0) {
      el.castList.replaceChildren(...d.cast.map(createCastCard));
      el.castSection.hidden = false;
    } else {
      el.castSection.hidden = true;
    }

    el.content.hidden = false;
  }

  // параллельно запрашивает get_media_details и get_title_sync, затем отрисовывает страницу
  async function fetchDetails() {
    if (loadingDetails || details) return;
    if (!mediaType || !id) {
      setStatus(el.status, "error", "Некорректный адрес страницы.");
      return;
    }

    loadingDetails = true;
    setStatus(el.status, "busy", "Загрузка информации о тайтле...");

    try {
      const [data] = await Promise.all([
        invoke("get_media_details", { mediaType, id }),
        fetchTitleSync(),
      ]);
      if (destroyed) return;
      details = data;
      setStatus(el.status, "ok", "");
      renderDetails(data);
      renderResumeBar();
      if (activeTab === "video") {
        videoTab.ensureLoaded();
      }
    } catch (err) {
      if (destroyed) return;
      setStatus(el.status, "error", `Не удалось загрузить информацию: ${err}`);
    } finally {
      loadingDetails = false;
    }
  }

  // ждем запуска Lampac, чтобы запросить детали после старта сервера

  // при running загружает детали, при starting и stopped показывает ожидание или остановку
  function handleServerStatus(s) {
    if (!s || details) return;
    if (s.server_phase === "running") {
      fetchDetails();
    } else if (s.server_phase === "starting") {
      setStatus(el.status, "busy", "Ожидание запуска Lampac...");
    } else {
      setStatus(el.status, "stopped", "Сервер Lampac остановлен.");
    }
  }

  const unsub = subscribe("status", handleServerStatus);
  handleServerStatus(store.status);

  // при размонтировании останавливаем плеер и отписываемся от статуса сервера
  return () => {
    destroyed = true;
    player.destroy();
    unsub();
  };
}
