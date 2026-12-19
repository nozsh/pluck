// главная страница: лента TMDB и вкладки "Смотрю" и "Просмотрено" с действиями mark_title_viewed,
// remove_from_watching и remove_from_viewed; данные кешируются в store.js
import {
  store,
  subscribe,
  invoke,
  loadHomeFeed,
  loadWatchingList,
  invalidateWatchingList,
  loadViewedList,
  invalidateViewedList,
} from "../store.js";

// форматирует секунды в минуты:секунды или часы:минуты:секунды
function fmtClock(sec) {
  const s = Math.max(0, Math.floor(sec || 0));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = s % 60;
  const pad = (n) => String(n).padStart(2, "0");
  return h > 0 ? `${h}:${pad(m)}:${pad(r)}` : `${pad(m)}:${pad(r)}`;
}

// форматирует unix-время просмотра в локальную дату ru-RU
function fmtDate(unixSec) {
  if (!unixSec) return "";
  try {
    return new Date(unixSec * 1000).toLocaleDateString("ru-RU");
  } catch (_) {
    return "";
  }
}

// карточка тайтла в ленте с переходом на страницу деталей
function createCardEl(item) {
  const article = document.createElement("article");
  article.className = "media-card";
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
  posterWrap.className = "media-card__poster";

  if (item.poster_url) {
    const img = document.createElement("img");
    img.className = "media-card__img";
    img.src = item.poster_url;
    img.alt = item.title;
    img.loading = "lazy";
    posterWrap.appendChild(img);
  } else {
    const empty = document.createElement("span");
    empty.className = "media-card__placeholder";
    empty.textContent = "NO POSTER";
    posterWrap.appendChild(empty);
  }
  article.appendChild(posterWrap);

  const body = document.createElement("div");
  body.className = "media-card__body";

  const title = document.createElement("h3");
  title.className = "media-card__title";
  title.textContent = item.title;
  title.title = item.title;
  body.appendChild(title);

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

  article.appendChild(body);
  return article;
}

// карточка списка "Смотрю": прогресс, серия, источник и кнопки действий
function createWatchingCardEl(item, onViewed, onRemove) {
  const article = document.createElement("article");
  article.className = "media-card watching-card";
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
  posterWrap.className = "media-card__poster";
  if (item.poster_url) {
    const img = document.createElement("img");
    img.className = "media-card__img";
    img.src = item.poster_url;
    img.alt = item.title;
    img.loading = "lazy";
    posterWrap.appendChild(img);
  } else {
    const empty = document.createElement("span");
    empty.className = "media-card__placeholder";
    empty.textContent = "NO POSTER";
    posterWrap.appendChild(empty);
  }
  article.appendChild(posterWrap);

  const slot = item.active;
  const pct = Math.max(0, Math.min(100, Math.round(slot?.percent || 0)));

  const progress = document.createElement("progress");
  progress.className = "watching-card__progress";
  progress.max = 100;
  progress.value = pct;
  article.appendChild(progress);

  const body = document.createElement("div");
  body.className = "media-card__body";

  const title = document.createElement("h3");
  title.className = "media-card__title";
  title.textContent = item.title;
  title.title = item.title;
  body.appendChild(title);

  const infoParts = [];
  if (
    item.media_type === "tv" &&
    slot?.season != null &&
    slot?.episode != null
  ) {
    const tag = `S${String(slot.season).padStart(2, "0")}E${String(slot.episode).padStart(2, "0")}`;
    infoParts.push(slot.time <= 0 ? `Далее ${tag}` : tag);
  }
  if (slot?.duration > 0 && slot?.time > 0) {
    infoParts.push(`${fmtClock(slot.time)} / ${fmtClock(slot.duration)}`);
  }
  const progressMeta = document.createElement("p");
  progressMeta.className = "media-card__meta watching-card__time";
  progressMeta.textContent = infoParts.join(" · ") || "В процессе";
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

  const btnViewed = document.createElement("button");
  btnViewed.type = "button";
  btnViewed.className = "bp-btn bp-btn--sm";
  btnViewed.textContent = "✓ Просмотрено";
  btnViewed.addEventListener("click", (e) => {
    e.stopPropagation();
    onViewed(item, btnViewed);
  });

  const btnRemove = document.createElement("button");
  btnRemove.type = "button";
  btnRemove.className = "bp-btn bp-btn--sm bp-btn--danger";
  btnRemove.textContent = "✕";
  btnRemove.title = "Убрать";
  btnRemove.addEventListener("click", (e) => {
    e.stopPropagation();
    onRemove(item, btnRemove);
  });

  actions.append(btnViewed, btnRemove);
  body.appendChild(actions);

  article.appendChild(body);
  return article;
}

// карточка "Просмотрено" с датой просмотра и кнопкой удаления
function createViewedCardEl(item, onRemove) {
  const article = document.createElement("article");
  article.className = "media-card viewed-card";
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
  posterWrap.className = "media-card__poster";
  if (item.poster_url) {
    const img = document.createElement("img");
    img.className = "media-card__img";
    img.src = item.poster_url;
    img.alt = item.title;
    img.loading = "lazy";
    posterWrap.appendChild(img);
  } else {
    const empty = document.createElement("span");
    empty.className = "media-card__placeholder";
    empty.textContent = "NO POSTER";
    posterWrap.appendChild(empty);
  }
  article.appendChild(posterWrap);

  const body = document.createElement("div");
  body.className = "media-card__body";

  const title = document.createElement("h3");
  title.className = "media-card__title";
  title.textContent = item.title;
  title.title = item.title;
  body.appendChild(title);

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

  const btnRemove = document.createElement("button");
  btnRemove.type = "button";
  btnRemove.className = "bp-btn bp-btn--sm";
  btnRemove.textContent = "✕ Убрать";
  btnRemove.title = "Убрать из просмотренных";
  btnRemove.addEventListener("click", (e) => {
    e.stopPropagation();
    onRemove(item, btnRemove);
  });

  actions.appendChild(btnRemove);
  body.appendChild(actions);

  article.appendChild(body);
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
    err.textContent = `ERROR: ${section.error}`;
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
  const tabFeed = root.querySelector("#root-tab-feed");
  const tabWatching = root.querySelector("#root-tab-watching");
  const tabViewed = root.querySelector("#root-tab-viewed");
  const panelFeed = root.querySelector("#root-panel-feed");
  const panelWatching = root.querySelector("#root-panel-watching");
  const panelViewed = root.querySelector("#root-panel-viewed");
  const btnRefresh = root.querySelector("#btn-root-refresh");

  let destroyed = false;
  let loadingFeed = false;
  let loadingWatching = false;
  let loadingViewed = false;
  let activeTab = store.rootTab || "feed";

  // локальный аналог setStatus из utils/media.js для узлов главной страницы
  function setStatus(node, state, text) {
    if (!text) {
      node.hidden = true;
      node.replaceChildren();
      return;
    }
    node.hidden = false;
    node.dataset.status = state;
    if (state === "error") {
      const pre = document.createElement("pre");
      pre.className = "error-pre";
      pre.textContent = text;
      node.replaceChildren(pre);
    } else {
      node.textContent = text;
    }
  }

  // обновляет счетчик элементов на вкладке "Смотрю"
  function updateWatchingTabLabel(list) {
    const count = Array.isArray(list) ? list.length : 0;
    tabWatching.textContent = count > 0 ? `Смотрю (${count})` : "Смотрю";
  }

  // обновляет счетчик элементов на вкладке "Просмотрено"
  function updateViewedTabLabel(list) {
    const count = Array.isArray(list) ? list.length : 0;
    tabViewed.textContent = count > 0 ? `Просмотрено (${count})` : "Просмотрено";
  }

  // перерисовывает секции ленты TMDB
  function renderFeed(feed) {
    if (!feed) return;
    feedEl.replaceChildren(...feed.sections.map(createSectionEl));
  }

  // перерисовывает список "Смотрю" и его пустое состояние
  function renderWatching(list) {
    updateWatchingTabLabel(list);
    if (!list || list.length === 0) {
      watchingListEl.replaceChildren();
      setStatus(watchingStatusEl, "idle", "Список «Смотрю сейчас» пуст.");
      return;
    }
    setStatus(watchingStatusEl, "ok", "");
    watchingListEl.replaceChildren(
      ...list.map((item) =>
        createWatchingCardEl(item, handleMarkViewed, handleRemoveWatching),
      ),
    );
  }

  // перерисовывает список "Просмотрено" и его пустое состояние
  function renderViewed(list) {
    updateViewedTabLabel(list);
    if (!list || list.length === 0) {
      viewedListEl.replaceChildren();
      setStatus(viewedStatusEl, "idle", "Список «Просмотрено» пуст.");
      return;
    }
    setStatus(viewedStatusEl, "ok", "");
    viewedListEl.replaceChildren(
      ...list.map((item) => createViewedCardEl(item, handleRemoveViewed)),
    );
  }

  // переносит тайтл из "Смотрю" в "Просмотрено" через mark_title_viewed и обновляет оба списка
  async function handleMarkViewed(item, btn) {
    btn.disabled = true;
    try {
      await invoke("mark_title_viewed", {
        payload: {
          id: item.id,
          media_type: item.media_type,
          title: item.title,
          original_title: item.original_title,
          year: item.year,
          poster_url: item.poster_url,
        },
      });
      invalidateWatchingList();
      invalidateViewedList();
      await Promise.all([fetchWatching(true), fetchViewed(true)]);
    } catch (err) {
      btn.disabled = false;
      setStatus(watchingStatusEl, "error", `Ошибка: ${err}`);
    }
  }

  // удаляет тайтл из списка "Смотрю" через remove_from_watching
  async function handleRemoveWatching(item, btn) {
    btn.disabled = true;
    try {
      await invoke("remove_from_watching", {
        mediaType: item.media_type,
        id: item.id,
      });
      invalidateWatchingList();
      await fetchWatching(true);
    } catch (err) {
      btn.disabled = false;
      setStatus(watchingStatusEl, "error", `Ошибка: ${err}`);
    }
  }

  // удаляет тайтл из "Просмотрено" через remove_from_viewed
  async function handleRemoveViewed(item, btn) {
    btn.disabled = true;
    try {
      await invoke("remove_from_viewed", {
        mediaType: item.media_type,
        id: item.id,
      });
      invalidateViewedList();
      await fetchViewed(true);
    } catch (err) {
      btn.disabled = false;
      setStatus(viewedStatusEl, "error", `Ошибка: ${err}`);
    }
  }

  // загружает ленту TMDB через loadHomeFeed; без запущенного Lampac показывает статус остановки
  async function fetchFeed(force = false) {
    if (loadingFeed) return;
    if (store.status?.server_phase !== "running") {
      setStatus(statusEl, "stopped", "Сервер Lampac не готов.");
      return;
    }

    loadingFeed = true;
    btnRefresh.disabled = true;
    setStatus(statusEl, "busy", "Загрузка каталога из TMDB/CUB...");

    try {
      const feed = await loadHomeFeed(force);
      if (destroyed) return;
      setStatus(statusEl, "ok", "");
      renderFeed(feed);
    } catch (err) {
      if (destroyed) return;
      setStatus(statusEl, "error", `Не удалось загрузить каталог: ${err}`);
    } finally {
      loadingFeed = false;
      if (!destroyed) {
        btnRefresh.disabled = store.status?.server_phase !== "running";
      }
    }
  }

  // загружает список "Смотрю" из кеша или через get_watching_list
  async function fetchWatching(force = false) {
    if (loadingWatching) return;
    if (store.status?.server_phase !== "running") {
      setStatus(watchingStatusEl, "stopped", "Сервер Lampac не готов.");
      return;
    }

    loadingWatching = true;
    if (activeTab === "watching") {
      setStatus(watchingStatusEl, "busy", "Загрузка списка просмотров...");
    }

    try {
      const list = await loadWatchingList(force);
      if (destroyed) return;
      renderWatching(list);
    } catch (err) {
      if (destroyed) return;
      setStatus(
        watchingStatusEl,
        "error",
        `Не удалось загрузить список: ${err}`,
      );
    } finally {
      loadingWatching = false;
    }
  }

  // загружает список "Просмотрено" из кеша или через get_viewed_list
  async function fetchViewed(force = false) {
    if (loadingViewed) return;
    if (store.status?.server_phase !== "running") {
      setStatus(viewedStatusEl, "stopped", "Сервер Lampac не готов.");
      return;
    }

    loadingViewed = true;
    if (activeTab === "viewed") {
      setStatus(viewedStatusEl, "busy", "Загрузка просмотренного...");
    }

    try {
      const list = await loadViewedList(force);
      if (destroyed) return;
      renderViewed(list);
    } catch (err) {
      if (destroyed) return;
      setStatus(viewedStatusEl, "error", `Не удалось загрузить список: ${err}`);
    } finally {
      loadingViewed = false;
    }
  }

  // переключает вкладки и при первом открытии подгружает список; выбор живет в store.rootTab
  function switchTab(tab) {
    activeTab = tab;
    store.rootTab = tab; // запоминаем выбранную вкладку на время жизни приложения
    tabFeed.setAttribute("aria-selected", String(tab === "feed"));
    tabWatching.setAttribute("aria-selected", String(tab === "watching"));
    tabViewed.setAttribute("aria-selected", String(tab === "viewed"));

    panelFeed.hidden = tab !== "feed";
    panelWatching.hidden = tab !== "watching";
    panelViewed.hidden = tab !== "viewed";

    if (store.status?.server_phase === "running") {
      if (tab === "watching") fetchWatching(!store.watchingList);
      if (tab === "viewed") fetchViewed(!store.viewedList);
    }
  }

  tabFeed.addEventListener("click", () => switchTab("feed"));
  tabWatching.addEventListener("click", () => switchTab("watching"));
  tabViewed.addEventListener("click", () => switchTab("viewed"));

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

      if (store.watchingList) renderWatching(store.watchingList);
      else fetchWatching(false);

      if (store.viewedList) renderViewed(store.viewedList);
      else fetchViewed(false);
    } else if (phase === "starting") {
      btnRefresh.disabled = true;
      if (!store.homeFeed) {
        setStatus(statusEl, "busy", "Запуск сервера...");
      }
    } else {
      btnRefresh.disabled = true;
      if (!store.homeFeed) {
        setStatus(
          statusEl,
          "stopped",
          "Сервер остановлен.",
        );
      }
    }
  }

  // кнопка обновления перезагружает данные именно активной вкладки
  btnRefresh.addEventListener("click", () => {
    if (activeTab === "watching") fetchWatching(true);
    else if (activeTab === "viewed") fetchViewed(true);
    else fetchFeed(true);
  });

  // подписки на store нужны, чтобы кешированные ответы обновляли открытые вкладки
  const unsubStatus = subscribe("status", handleServerStatus);
  const unsubFeed = subscribe("home-feed", (feed) => {
    if (!destroyed) renderFeed(feed);
  });
  const unsubWatching = subscribe("watching-list", (list) => {
    if (!destroyed) renderWatching(list);
  });
  const unsubViewed = subscribe("viewed-list", (list) => {
    if (!destroyed) renderViewed(list);
  });

  switchTab(activeTab);
  handleServerStatus(store.status);

  return () => {
    destroyed = true;
    unsubStatus();
    unsubFeed();
    unsubWatching();
    unsubViewed();
  };
}
