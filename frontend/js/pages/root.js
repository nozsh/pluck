// главная страница: лента TMDB и вкладки "Смотрю", "Потом" и "Просмотрено" с действиями mark_title_viewed,
// add_to_later, remove_from_later, remove_from_watching, remove_from_viewed и return_to_watching;
// данные кешируются в store.js
import {
  store,
  subscribe,
  invoke,
  loadHomeFeed,
  loadWatchingList,
  invalidateWatchingList,
  loadViewedList,
  invalidateViewedList,
  loadLaterList,
  invalidateLaterList,
} from "../store.js";
import { t } from "../i18n.js";
import { fmtClock, setStatus, buildTitleMetaPayload } from "../utils/media.js";
import { createPhotoPlaceholder } from "../components/photo-placeholder.js";

// форматирует unix-время просмотра в локальную дату ru-RU
function fmtDate(unixSec) {
  if (!unixSec) return "";
  try {
    return new Date(unixSec * 1000).toLocaleDateString("ru-RU");
  } catch (_) {
    return "";
  }
}

// создает общую оболочку карточки: переход на страницу деталей, постер, прогресс и тело с заголовком
function createCardShell(item, className = "", { afterPoster } = {}) {
  const article = document.createElement("article");
  article.className = className ? `media-card ${className}` : "media-card";
  article.dataset.card = "";
  article.dataset.id = String(item.id);
  article.dataset.mediaType = item.media_type;
  article.setAttribute("role", "link");
  article.tabIndex = 0;

  const openDetails = () => {
    window.location.hash = `#/title/${item.media_type}/${item.id}`;
  };
  article.addEventListener("click", openDetails);
  article.addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      openDetails();
    }
  });

  const posterWrap = document.createElement("div");
  posterWrap.className = "media-card__poster bp-col";
  if (item.poster_url) {
    const img = document.createElement("img");
    img.className = "media-card__img";
    img.src = item.poster_url;
    img.alt = item.title;
    img.loading = "lazy";
    img.decoding = "async";
    posterWrap.appendChild(img);
  } else {
    posterWrap.appendChild(
      createPhotoPlaceholder(
        "media-card__placeholder",
        t("component.placeholder.no_cover"),
      ),
    );
  }
  article.appendChild(posterWrap);

  if (afterPoster) {
    article.appendChild(afterPoster);
  }

  const body = document.createElement("div");
  body.className = "media-card__body";

  const title = document.createElement("h3");
  title.className = "media-card__title";
  title.textContent = item.title;
  title.title = item.title;
  body.appendChild(title);

  article.appendChild(body);
  return { article, body };
}

// создает кнопку действия карточки, не пробрасывая клик на открытие тайтла
function createCardActionButton(text, title, onClick, extraClass = "") {
  const btn = document.createElement("button");
  btn.type = "button";
  btn.className = extraClass
    ? `bp-btn bp-btn--sm ${extraClass}`
    : "bp-btn bp-btn--sm";
  btn.textContent = text;
  if (title) btn.title = title;
  btn.addEventListener("click", (e) => {
    e.stopPropagation();
    onClick(btn);
  });
  return btn;
}

// карточка тайтла в ленте с переходом на страницу деталей
function createCardEl(item) {
  const { article, body } = createCardShell(item, "");

  const meta = document.createElement("p");
  meta.className = "media-card__meta";
  meta.dataset.role = "card-meta";
  const parts = [
    item.year,
    item.media_type.toUpperCase(),
    item.rating > 0 ? `★ ${item.rating.toFixed(1)}` : null,
  ].filter(Boolean);
  meta.textContent = parts.join(" · ");
  body.appendChild(meta);

  return article;
}

// карточка списка "Смотрю": прогресс, серия, источник и кнопки действий
function createWatchingCardEl(item, onViewed, onRemove) {
  const slot = item.active;
  const pct = Math.max(0, Math.min(100, Math.round(slot?.percent || 0)));

  const progress = document.createElement("progress");
  progress.className = "watching-card__progress";
  progress.max = 100;
  progress.value = pct;

  const { article, body } = createCardShell(item, "watching-card", {
    afterPoster: progress,
  });

  const infoParts = [];
  if (
    item.media_type === "tv" &&
    slot?.season != null &&
    slot?.episode != null
  ) {
    const tag = `S${String(slot.season).padStart(2, "0")}E${String(slot.episode).padStart(2, "0")}`;
    infoParts.push(
      slot.time <= 0 ? t("util.media.next_episode", { tag }) : tag,
    );
  }
  if (slot?.duration > 0 && slot?.time > 0) {
    infoParts.push(`${fmtClock(slot.time)} / ${fmtClock(slot.duration)}`);
  }
  const progressMeta = document.createElement("p");
  progressMeta.className = "media-card__meta watching-card__time";
  progressMeta.textContent =
    infoParts.join(" · ") || t("page.root.card.in_progress");
  body.appendChild(progressMeta);

  if (slot?.voice || slot?.balancer) {
    const srcMeta = document.createElement("p");
    srcMeta.className = "media-card__meta watching-card__source";
    srcMeta.textContent = [slot.voice, slot.balancer]
      .filter(Boolean)
      .join(" · ");
    body.appendChild(srcMeta);
  }

  const actions = document.createElement("div");
  actions.className = "watching-card__actions";

  const btnViewed = createCardActionButton(
    t("common.mark_viewed"),
    "",
    (btn) => onViewed(item, btn),
  );
  const btnRemove = createCardActionButton(
    "✕",
    t("page.root.card.remove_short_title"),
    (btn) => onRemove(item, btn),
    "bp-btn--danger",
  );

  actions.append(btnViewed, btnRemove);
  body.appendChild(actions);

  return article;
}

// карточка "Просмотрено" с датой просмотра, возвратом в "Смотрю" и кнопкой удаления
function createViewedCardEl(item, onRemove, onReturn) {
  const { article, body } = createCardShell(item, "viewed-card");

  const meta = document.createElement("p");
  meta.className = "media-card__meta";
  const parts = [
    item.year,
    item.media_type.toUpperCase(),
    item.viewed_at ? `✓ ${fmtDate(item.viewed_at)}` : "✓",
  ].filter(Boolean);
  meta.textContent = parts.join(" · ");
  body.appendChild(meta);

  const actions = document.createElement("div");
  actions.className = "watching-card__actions";

  const btnReturn = createCardActionButton(
    t("page.root.card.return_text"),
    t("page.root.card.return_title"),
    (btn) => onReturn(item, btn),
  );
  const btnRemove = createCardActionButton(
    t("common.remove"),
    t("page.root.card.remove_viewed_title"),
    (btn) => onRemove(item, btn),
    "bp-btn--danger",
  );

  actions.append(btnReturn, btnRemove);
  body.appendChild(actions);

  return article;
}

// карточка списка "Потом" с кнопкой удаления
function createLaterCardEl(item, onRemove) {
  const { article, body } = createCardShell(item, "");

  const meta = document.createElement("p");
  meta.className = "media-card__meta";
  meta.textContent = [item.year, item.media_type.toUpperCase()]
    .filter(Boolean)
    .join(" · ");
  body.appendChild(meta);

  const actions = document.createElement("div");
  actions.className = "watching-card__actions";

  const btnRemove = createCardActionButton(
    t("page.root.card.delete_text"),
    t("page.root.card.delete_title"),
    (btn) => onRemove(item, btn),
    "bp-btn--danger",
  );

  actions.append(btnRemove);
  body.appendChild(actions);

  return article;
}

// секция ленты TMDB: заголовок, ошибка загрузки или сетка карточек
function createSectionEl(section) {
  const sec = document.createElement("section");
  sec.className = "feed-section";
  sec.dataset.feedSection = section.id;

  const h2 = document.createElement("h2");
  h2.className = "feed-section__title";
  h2.textContent = section.title;
  sec.appendChild(h2);

  if (section.error) {
    const err = document.createElement("pre");
    err.className = "feed-section__error error-pre";
    err.dataset.status = "error";
    err.textContent = t("page.root.feed.section_error", {
      err: section.error,
    });
    sec.appendChild(err);
    return sec;
  }

  const list = document.createElement("div");
  list.className = "media-list grid";
  list.dataset.role = "cards";
  for (const item of section.items) {
    list.appendChild(createCardEl(item));
  }
  sec.appendChild(list);

  return sec;
}

// монтирует вкладки главной, подписывается на store и возвращает функцию очистки
export function mount(root) {
  const statusEl = root.querySelector("#root-status");
  const feedEl = root.querySelector("#home-feed");
  const watchingStatusEl = root.querySelector("#watching-status");
  const watchingListEl = root.querySelector("#watching-list");
  const viewedStatusEl = root.querySelector("#viewed-status");
  const viewedListEl = root.querySelector("#viewed-list");
  const laterStatusEl = root.querySelector("#later-status");
  const laterListEl = root.querySelector("#later-list");
  const tabFeed = root.querySelector("#root-tab-feed");
  const tabWatching = root.querySelector("#root-tab-watching");
  const tabViewed = root.querySelector("#root-tab-viewed");
  const tabLater = root.querySelector("#root-tab-later");
  const panelFeed = root.querySelector("#root-panel-feed");
  const panelWatching = root.querySelector("#root-panel-watching");
  const panelViewed = root.querySelector("#root-panel-viewed");
  const panelLater = root.querySelector("#root-panel-later");
  const btnRefresh = root.querySelector("#btn-root-refresh");

  let destroyed = false;
  let loadingFeed = false;
  const loading = { watching: false, viewed: false, later: false };
  let activeTab = store.rootTab || "feed";

  // конфигурация вкладок библиотеки: элементы, подписи, загрузчики и команды удаления
  const LIBRARY_LISTS = {
    watching: {
      tab: tabWatching,
      panel: panelWatching,
      status: watchingStatusEl,
      listEl: watchingListEl,
      field: "watchingList",
      event: "watching-list",
      label: t("page.root.tabs.watching"),
      empty: t("page.root.empty.watching"),
      busy: t("page.root.busy.watching"),
      load: loadWatchingList,
      invalidate: invalidateWatchingList,
      removeCommand: "remove_from_watching",
      createCard: (item) =>
        createWatchingCardEl(
          item,
          handleMarkViewed,
          (it, btn) => handleRemoveFromList("watching", it, btn),
        ),
    },
    viewed: {
      tab: tabViewed,
      panel: panelViewed,
      status: viewedStatusEl,
      listEl: viewedListEl,
      field: "viewedList",
      event: "viewed-list",
      label: t("page.root.tabs.viewed"),
      empty: t("page.root.empty.viewed"),
      busy: t("page.root.busy.viewed"),
      load: loadViewedList,
      invalidate: invalidateViewedList,
      removeCommand: "remove_from_viewed",
      createCard: (item) =>
        createViewedCardEl(
          item,
          (it, btn) => handleRemoveFromList("viewed", it, btn),
          handleReturnViewed,
        ),
    },
    later: {
      tab: tabLater,
      panel: panelLater,
      status: laterStatusEl,
      listEl: laterListEl,
      field: "laterList",
      event: "later-list",
      label: t("page.root.tabs.later"),
      empty: t("page.root.empty.later"),
      busy: t("page.root.busy.later"),
      load: loadLaterList,
      invalidate: invalidateLaterList,
      removeCommand: "remove_from_later",
      createCard: (item) =>
        createLaterCardEl(item, (it, btn) =>
          handleRemoveFromList("later", it, btn),
        ),
    },
  };

  // обновляет счетчик элементов на вкладке списка
  function updateTabLabel(tabEl, label, list) {
    const count = Array.isArray(list) ? list.length : 0;
    tabEl.textContent =
      count > 0
        ? t("page.root.tabs.with_count", { label, count })
        : label;
  }

  // перерисовывает секции ленты TMDB
  function renderFeed(feed) {
    if (!feed) return;
    feedEl.replaceChildren(...feed.sections.map(createSectionEl));
  }

  // перерисовывает список библиотеки и его пустое состояние
  function renderLibraryList(key, list) {
    const config = LIBRARY_LISTS[key];
    updateTabLabel(config.tab, config.label, list);
    if (!list || list.length === 0) {
      config.listEl.replaceChildren();
      setStatus(config.status, "idle", config.empty);
      return;
    }
    setStatus(config.status, "ok", "");
    config.listEl.replaceChildren(...list.map((item) => config.createCard(item)));
  }

  // блокирует кнопку на время действия и выводит ошибку в статус списка
  async function runButtonAction(btn, statusEl, action) {
    btn.disabled = true;
    try {
      await action();
    } catch (err) {
      setStatus(statusEl, "error", t("common.err_action", { err }));
    } finally {
      btn.disabled = false;
    }
  }

  // переносит тайтл из "Смотрю" в "Просмотрено" через mark_title_viewed и обновляет списки
  async function handleMarkViewed(item, btn) {
    await runButtonAction(btn, watchingStatusEl, async () => {
      await invoke("mark_title_viewed", {
        payload: buildTitleMetaPayload(item),
      });
      invalidateWatchingList();
      invalidateViewedList();
      invalidateLaterList();
      await Promise.all([
        fetchLibraryList("watching", true),
        fetchLibraryList("viewed", true),
      ]);
    });
  }

  // возвращает тайтл из "Просмотрено" в "Смотрю" через return_to_watching и обновляет списки
  async function handleReturnViewed(item, btn) {
    await runButtonAction(btn, viewedStatusEl, async () => {
      await invoke("return_to_watching", {
        mediaType: item.media_type,
        id: item.id,
      });
      invalidateViewedList();
      invalidateWatchingList();
      invalidateLaterList();
      await Promise.all([
        fetchLibraryList("viewed", true),
        fetchLibraryList("watching", true),
      ]);
    });
  }

  // удаляет тайтл из выбранного списка библиотеки через его команду removeCommand
  async function handleRemoveFromList(key, item, btn) {
    const config = LIBRARY_LISTS[key];
    await runButtonAction(btn, config.status, async () => {
      await invoke(config.removeCommand, {
        mediaType: item.media_type,
        id: item.id,
      });
      config.invalidate();
      await fetchLibraryList(key, true);
    });
  }

  // загружает ленту TMDB через loadHomeFeed; без запущенного Lampac показывает статус остановки
  async function fetchFeed(force = false) {
    if (loadingFeed) return;
    if (store.status?.server_phase !== "running") {
      setStatus(
        statusEl,
        "stopped",
        t("page.root.status.server_not_ready"),
      );
      return;
    }

    loadingFeed = true;
    btnRefresh.disabled = true;
    setStatus(statusEl, "busy", t("page.root.status.feed_loading"));

    try {
      const feed = await loadHomeFeed(force);
      if (destroyed) return;
      setStatus(statusEl, "ok", "");
      renderFeed(feed);
    } catch (err) {
      if (destroyed) return;
      setStatus(
        statusEl,
        "error",
        t("page.root.status.err_load_feed", { err }),
      );
    } finally {
      loadingFeed = false;
      if (!destroyed) {
        btnRefresh.disabled = store.status?.server_phase !== "running";
      }
    }
  }

  // загружает список библиотеки из кеша или через его Tauri-команду
  async function fetchLibraryList(key, force = false) {
    const config = LIBRARY_LISTS[key];
    if (loading[key]) return;
    if (store.status?.server_phase !== "running") {
      setStatus(
        config.status,
        "stopped",
        t("page.root.status.server_not_ready"),
      );
      return;
    }

    loading[key] = true;
    if (activeTab === key) {
      setStatus(config.status, "busy", config.busy);
    }

    try {
      const list = await config.load(force);
      if (destroyed) return;
      renderLibraryList(key, list);
    } catch (err) {
      if (destroyed) return;
      setStatus(
        config.status,
        "error",
        t("page.root.status.err_load_list", { err }),
      );
    } finally {
      loading[key] = false;
    }
  }

  // переключает вкладки и при первом открытии подгружает список; выбор живет в store.rootTab
  function switchTab(tab) {
    activeTab = tab;
    store.rootTab = tab; // запоминаем выбранную вкладку на время жизни приложения
    tabFeed.setAttribute("aria-selected", String(tab === "feed"));
    panelFeed.hidden = tab !== "feed";

    for (const [key, config] of Object.entries(LIBRARY_LISTS)) {
      config.tab.setAttribute("aria-selected", String(tab === key));
      config.panel.hidden = tab !== key;
    }

    if (store.status?.server_phase === "running") {
      const config = LIBRARY_LISTS[tab];
      if (config) fetchLibraryList(tab, !store[config.field]);
    }
  }

  tabFeed.addEventListener("click", () => switchTab("feed"));
  tabWatching.addEventListener("click", () => switchTab("watching"));
  tabViewed.addEventListener("click", () => switchTab("viewed"));
  tabLater.addEventListener("click", () => switchTab("later"));

  // реагирует на фазу Lampac: при running показывает кеш или запускает загрузку данных
  function handleServerStatus(s) {
    if (!s) return;
    const phase = s.server_phase;

    if (phase === "running") {
      btnRefresh.disabled = loadingFeed;

      if (store.homeFeed) {
        setStatus(statusEl, "ok", "");
        renderFeed(store.homeFeed);
      } else {
        fetchFeed(false);
      }

      for (const [key, config] of Object.entries(LIBRARY_LISTS)) {
        if (store[config.field]) {
          renderLibraryList(key, store[config.field]);
        } else {
          fetchLibraryList(key, false);
        }
      }
    } else if (phase === "starting") {
      btnRefresh.disabled = true;
      if (!store.homeFeed) {
        setStatus(statusEl, "busy", t("page.root.status.server_starting"));
      }
    } else {
      btnRefresh.disabled = true;
      if (!store.homeFeed) {
        setStatus(statusEl, "stopped", t("page.root.status.server_stopped"));
      }
    }
  }

  // кнопка обновления перезагружает данные именно активной вкладки
  btnRefresh.addEventListener("click", () => {
    if (activeTab === "feed") fetchFeed(true);
    else if (LIBRARY_LISTS[activeTab]) fetchLibraryList(activeTab, true);
  });

  // подписки на store нужны, чтобы кешированные ответы обновляли открытые вкладки
  const unsubs = [subscribe("status", handleServerStatus)];
  unsubs.push(
    subscribe("home-feed", (feed) => {
      if (!destroyed) renderFeed(feed);
    }),
  );
  for (const [key, config] of Object.entries(LIBRARY_LISTS)) {
    unsubs.push(
      subscribe(config.event, (list) => {
        if (!destroyed) renderLibraryList(key, list);
      }),
    );
  }

  switchTab(activeTab);
  handleServerStatus(store.status);

  return () => {
    destroyed = true;
    for (const unsub of unsubs) unsub();
  };
}
