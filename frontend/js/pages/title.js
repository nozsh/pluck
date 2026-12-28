// страница тайтла: загружает детали (get_media_details), коллекцию (get_media_collection) и синхронизацию (get_title_sync),
// собирает вкладку VIDEO (video-tab.js) и модальный плеер (player.js) и показывает полосу продолжения просмотра
import { store, subscribe, invoke, invalidateWatchingList, invalidateViewedList, invalidateLaterList } from "../store.js";
import { t } from "../i18n.js";
import { fmtDuration, formatSlotSummary, formatCollectionMeta, setStatus, buildTitleMetaPayload } from "../utils/media.js";
import { shareEntity } from "../utils/share.js";
import { createVideoTab } from "../components/video-tab.js";
import { createPlayer } from "../components/player.js";
import { createPhotoPlaceholder, decoratePhotoPlaceholder, togglePhotoFallback } from "../components/photo-placeholder.js";

// карточка актера со ссылкой на страницу персоны
function createCastCard(person) {
  const article = document.createElement("article");
  article.className = "cast-card bp-frame bp-frame--flush bp-img--cover bp-frame--crosshair bp-p-2 bp-gap-2";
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
  photoWrap.className = "cast-card__photo bp-col bp-aspect-1x1";

  if (person.photo_url) {
    const img = document.createElement("img");
    img.className = "cast-card__img bp-aspect-1x1";
    img.src = person.photo_url;
    img.alt = person.name;
    img.loading = "lazy";
    img.decoding = "async";
    photoWrap.appendChild(img);
  } else {
    photoWrap.appendChild(createPhotoPlaceholder("cast-card__placeholder"));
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
    btnLater: q("#btn-title-later"),
    btnShare: q("#btn-title-share"),
    seriesWrap: q("#title-series"),
    seriesList: q("#title-series-list"),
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

  el.metaId.textContent = `${String(mediaType ?? t("common.unknown")).toUpperCase()} // TMDB:${id ?? t("common.unknown")}`;
  decoratePhotoPlaceholder(el.posterPlaceholder, t("component.placeholder.no_cover"));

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
      playerMount: q("#player-mount"),
      playerMeta: q("#player-meta"),
      playerMetaTitle: q("#player-meta-title"),
      playerMetaSub: q("#player-meta-sub"),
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
      renderTitleAction();
      videoTab.refreshAfterSync();
    },
    onEpisodeSwitched: (next) => {
      videoTab.applyExternalSelection(next);
    },
  });

  // полоса статуса просмотра на вкладке INFO с действиями mark_title_viewed и remove_from_watching

  // блокирует кнопку на время действия, затем обновляет синхронизацию и выводит ошибку в статус
  async function runTitleAction(btn, action) {
    btn.disabled = true;
    try {
      await action();
      await fetchTitleSync();
    } catch (err) {
      setStatus(el.status, "error", t("common.err_action", { err }));
    } finally {
      btn.disabled = false;
    }
  }

  // определяет состояние кнопки "+ Добавить" по данным get_title_sync
  function titleLaterState() {
    if (!titleSync) return "none";
    if (titleSync.watching) return "watching";
    if (titleSync.is_viewed) return "viewed";
    if (titleSync.is_later) return "later";
    return "none";
  }

  // рисует кнопку под постером: добавить в "Потом", убрать из "Потом" или убрать из "Смотрю"
  function renderTitleAction() {
    if (!details || !el.btnLater) return;
    const base = "bp-btn bp-btn--sm bp-btn--block bp-mt-3";
    if (!titleSync) {
      el.btnLater.className = base;
      el.btnLater.textContent = t("page.title.actions.add");
      el.btnLater.title = "";
      el.btnLater.disabled = true;
      return;
    }

    const state = titleLaterState();
    el.btnLater.disabled = false;
    if (state === "watching") {
      el.btnLater.className = `${base} bp-btn--danger`;
      el.btnLater.textContent = t("common.remove");
      el.btnLater.title = t("page.title.actions.remove_watching_title");
    } else if (state === "later") {
      el.btnLater.className = `${base} bp-btn--danger`;
      el.btnLater.textContent = t("page.title.actions.added");
      el.btnLater.title = t("page.title.actions.remove_later_title");
    } else {
      el.btnLater.className = base;
      el.btnLater.textContent = t("page.title.actions.add");
      el.btnLater.title = t("page.title.actions.add_later_title");
    }
  }

  // отрисовывает полосу продолжения просмотра для активной сессии или статуса "Просмотрено"
  function renderResumeBar() {
    if (!titleSync || !details) {
      el.resumeBar.hidden = true;
      el.resumeActions.replaceChildren();
      return;
    }

    if (titleSync.watching) {
      el.resumeText.textContent = formatSlotSummary(mediaType, titleSync.watching.active);

      const btnResume = document.createElement("button");
      btnResume.type = "button";
      btnResume.className = "bp-btn bp-btn--sm bp-btn--primary";
      btnResume.textContent = t("page.title.actions.resume");
      btnResume.addEventListener("click", () => switchTab("video"));

      const btnViewed = document.createElement("button");
      btnViewed.type = "button";
      btnViewed.className = "bp-btn bp-btn--sm bp-btn--ghost";
      btnViewed.textContent = t("common.mark_viewed");
      btnViewed.addEventListener("click", () =>
        runTitleAction(btnViewed, async () => {
          await invoke("mark_title_viewed", {
            payload: buildTitleMetaPayload(details),
          });
          invalidateWatchingList();
          invalidateViewedList();
          invalidateLaterList();
        }),
      );

      el.resumeActions.replaceChildren(btnResume, btnViewed);
      el.resumeBar.hidden = false;
      return;
    }

    if (titleSync.is_viewed) {
      el.resumeText.textContent = t("page.title.actions.status_viewed");
      el.resumeActions.replaceChildren();
      el.resumeBar.hidden = false;
      return;
    }

    el.resumeText.textContent = "";
    el.resumeActions.replaceChildren();
    el.resumeBar.hidden = true;
  }

  // кнопка под постером: add_to_later, remove_from_later или remove_from_watching по состоянию тайтла
  el.btnLater?.addEventListener("click", () => {
    if (!details || !titleSync) return;
    const state = titleLaterState();
    runTitleAction(el.btnLater, async () => {
      if (state === "watching") {
        await invoke("remove_from_watching", { mediaType, id });
        invalidateWatchingList();
      } else if (state === "later") {
        await invoke("remove_from_later", { mediaType, id });
        invalidateLaterList();
      } else {
        await invoke("add_to_later", {
          payload: buildTitleMetaPayload(details),
        });
        invalidateLaterList();
        invalidateViewedList();
        invalidateWatchingList();
      }
    });
  });

  // кнопка "Поделиться": копирует ссылку на лендинг с английским tl и показывает уведомление
  el.btnShare?.addEventListener("click", () => {
    if (!details) return;
    void shareEntity(details.media_type, details.id, details.en_title);
  });

  // получает get_title_sync и обновляет полосу, кнопку добавления и панель синхронизации видео
  async function fetchTitleSync() {
    if (!mediaType || !id) return;
    try {
      const data = await invoke("get_title_sync", { mediaType, id });
      if (destroyed) return;
      titleSync = data;
      renderResumeBar();
      renderTitleAction();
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

    togglePhotoFallback(el.poster, el.posterPlaceholder, d.poster_url, d.title);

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

    el.year.textContent = d.year ?? t("common.dash");
    el.type.textContent = d.media_type === "tv" ? t("page.title.meta.type_series") : t("page.title.meta.type_movie");
    el.rating.textContent = d.rating > 0 ? `★ ${d.rating.toFixed(1)} (${d.vote_count})` : t("common.dash");
    el.duration.textContent = fmtDuration(d);
    el.releaseStatus.textContent = d.status ?? t("common.dash");
    el.genres.textContent = d.genres.length ? d.genres.join(", ") : t("common.dash");
    el.countries.textContent = d.countries.length ? d.countries.join(", ") : t("common.dash");
    el.directorsLabel.textContent = d.media_type === "tv" ? t("page.title.meta.directors_tv") : t("page.title.meta.directors_movie");
    el.directors.textContent = d.directors.length ? d.directors.join(", ") : t("common.dash");
    el.overview.textContent = d.overview || t("page.title.meta.no_overview");

    if (d.cast.length > 0) {
      el.castList.replaceChildren(...d.cast.map(createCastCard));
      el.castSection.hidden = false;
    } else {
      el.castSection.hidden = true;
    }

    el.content.hidden = false;
    renderTitleAction();
  }

  // рисует список частей коллекции в обратном хронологическом порядке; меньше двух частей скрывает виджет
  function renderSeries(parts) {
    if (!Array.isArray(parts) || parts.length < 2) {
      el.seriesList.replaceChildren();
      el.seriesWrap.hidden = true;
      return;
    }

    const fragment = document.createDocumentFragment();
    for (let i = parts.length - 1; i >= 0; i -= 1) {
      const part = parts[i];
      const item = document.createElement("li");
      item.className = "title-series__item";

      const num = document.createElement("span");
      num.className = "title-series__num bp-meta bp-tabular";
      num.textContent = `${part.order}.`;

      const content = document.createElement("span");
      content.className = "title-series__content";

      if (part.id === Number(id)) {
        // текущий фильм не ссылка, а инвертированная плашка как активный пункт
        const current = document.createElement("span");
        current.className = "title-series__current";
        current.setAttribute("aria-current", "page");
        current.textContent = part.title;
        content.appendChild(current);
      } else {
        const link = document.createElement("a");
        link.className = "title-series__link";
        link.href = `#/title/${part.media_type}/${part.id}`;
        link.textContent = part.title;
        content.appendChild(link);
      }

      content.appendChild(document.createTextNode(" "));

      const meta = document.createElement("span");
      meta.className = "title-series__meta bp-meta bp-tabular";
      meta.textContent = formatCollectionMeta(part);
      content.appendChild(meta);

      item.appendChild(num);
      item.appendChild(content);
      fragment.appendChild(item);
    }

    el.seriesList.replaceChildren(fragment);
    el.seriesWrap.hidden = false;
  }

  // фоновая загрузка коллекции через get_media_collection без блокировки рендера и без ошибок на странице
  async function fetchCollection(collectionId) {
    if (!collectionId || mediaType !== "movie") return;
    try {
      const parts = await invoke("get_media_collection", {
        collectionId,
      });
      if (destroyed) return;
      renderSeries(parts);
    } catch (_) {
      // при ошибке виджет остается скрытым, страница тайтла продолжает работать
    }
  }

  // параллельно запрашивает get_media_details и get_title_sync, затем отрисовывает страницу
  async function fetchDetails(forceRefresh = false) {
    if (loadingDetails || details) return;
    if (!mediaType || !id) {
      setStatus(el.status, "error", t("page.title.status.err_invalid_route"));
      return;
    }

    loadingDetails = true;
    setStatus(el.status, "busy", t("page.title.status.loading_details"));

    try {
      const [data] = await Promise.all([invoke("get_media_details", { mediaType, id, forceRefresh }), fetchTitleSync()]);
      if (destroyed) return;
      details = data;
      setStatus(el.status, "ok", "");
      renderDetails(data);
      void fetchCollection(data.collection_id);
      renderResumeBar();
      if (activeTab === "video") {
        videoTab.ensureLoaded();
      }
    } catch (err) {
      if (destroyed) return;
      setStatus(el.status, "error", t("page.title.status.err_load_details", { err }), {
        onRetry: () => fetchDetails(true),
      });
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
      setStatus(el.status, "busy", t("common.waiting_lampac"));
    } else {
      setStatus(el.status, "stopped", t("common.server_stopped"));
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
