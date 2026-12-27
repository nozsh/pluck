// страница поиска TMDB через search_tmdb: поддерживает тайтлы и людей (префикс u:),
// фильтр по типу media_type и постраничную догрузку результатов
import { store, subscribe, invoke } from "../store.js";
import { t } from "../i18n.js";
import { createPhotoPlaceholder } from "../components/photo-placeholder.js";

// карточка фильма или сериала с переходом на страницу тайтла
function createTitleCard(item) {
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
    item.rating > 0 ? `★ ${item.rating.toFixed(1)}` : null,
  ].filter(Boolean);
  meta.textContent = parts.join(" · ");
  body.appendChild(meta);

  article.appendChild(body);
  return article;
}

// карточка персоны с переходом на страницу person
function createPersonCard(item) {
  const article = document.createElement("article");
  article.className = "media-card person-card";
  article.dataset.card = "";
  article.dataset.personId = String(item.id);
  article.dataset.mediaType = "person";

  article.setAttribute("role", "link");
  article.tabIndex = 0;

  const openPerson = () => {
    window.location.hash = `#/person/${item.id}`;
  };
  article.addEventListener("click", openPerson);
  article.addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      openPerson();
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
    posterWrap.appendChild(createPhotoPlaceholder("media-card__placeholder"));
  }
  article.appendChild(posterWrap);

  const body = document.createElement("div");
  body.className = "media-card__body";

  const title = document.createElement("h3");
  title.className = "media-card__title";
  title.textContent = item.title;
  title.title = item.title;
  body.appendChild(title);

  if (item.subtitle) {
    const meta = document.createElement("p");
    meta.className = "media-card__meta person-card__meta";
    meta.textContent = item.subtitle;
    meta.title = item.subtitle;
    body.appendChild(meta);
  }

  article.appendChild(body);
  return article;
}

// монтирует поиск, подписывается на статус Lampac и возвращает функцию очистки
export function mount(root, params = {}) {
  const q = (sel) => root.querySelector(sel);
  const el = {
    heading: q("#search-heading"),
    meta: q("#search-meta"),
    typeFilter: q("#search-type-filter"),
    status: q("#search-status"),
    results: q("#search-results"),
    pager: q("#search-pager"),
    btnMore: q("#btn-search-more"),
  };

  const rawQuery = (params.q || "").trim();
  let destroyed = false;
  let loading = false;
  let loadedOnce = false;
  let currentMode = "titles";
  let currentFilter = "all";
  let currentPage = 0;
  let totalPages = 1;
  let totalResults = 0;
  let allItems = [];

  // локальный статус страницы поиска с pre-блоком для ошибок
  function setStatus(state, text) {
    if (!text) {
      el.status.hidden = true;
      el.status.replaceChildren();
      return;
    }
    el.status.hidden = false;
    el.status.dataset.status = state;
    if (state === "error") {
      const pre = document.createElement("pre");
      pre.className = "error-pre";
      pre.textContent = text;
      el.status.replaceChildren(pre);
    } else {
      el.status.textContent = text;
    }
  }

  // применяет фильтр по типу, рисует карточки и показывает кнопку догрузки только при наличии следующих страниц
  function renderResults() {
    const visible =
      currentMode === "person" || currentFilter === "all"
        ? allItems
        : allItems.filter((it) => it.media_type === currentFilter);

    el.typeFilter.hidden = currentMode !== "titles" || allItems.length === 0;

    if (visible.length === 0) {
      el.results.replaceChildren();
      if (loadedOnce) {
        setStatus("idle", t("page.search.empty"));
      }
    } else {
      setStatus("ok", "");
      const cards = visible.map((it) =>
        it.media_type === "person" ? createPersonCard(it) : createTitleCard(it),
      );
      el.results.replaceChildren(...cards);
    }

    const hasMore = currentPage < totalPages;
    el.pager.hidden = !hasMore;
    el.btnMore.disabled = loading;
  }

  for (const btn of el.typeFilter.querySelectorAll("[data-filter]")) {
    btn.addEventListener("click", () => {
      currentFilter = btn.dataset.filter;
      for (const b of el.typeFilter.querySelectorAll("[data-filter]")) {
        b.dataset.active = String(b === btn);
      }
      renderResults();
    });
  }

  // запрашивает search_tmdb для страницы и накапливает уникальные результаты при пагинации
  async function runSearch(page = 1) {
    if (loading) return;
    if (!rawQuery) {
      el.heading.textContent = t("page.search.heading_upper");
      el.meta.textContent = t("page.search.prompt");
      setStatus("idle", t("page.search.empty_query"));
      return;
    }

    loading = true;
    el.btnMore.disabled = true;
    if (page === 1) {
      setStatus("busy", t("page.search.searching", { query: rawQuery }));
    }

    try {
      const res = await invoke("search_tmdb", { query: rawQuery, page });
      if (destroyed) return;

      loadedOnce = true;
      currentMode = res.mode;
      currentPage = res.page;
      totalPages = res.total_pages;
      totalResults = res.total_results;

      if (page === 1) {
        allItems = res.items;
      } else {
        const seen = new Set(allItems.map((x) => `${x.media_type}:${x.id}`));
        for (const it of res.items) {
          const key = `${it.media_type}:${it.id}`;
          if (!seen.has(key)) {
            seen.add(key);
            allItems.push(it);
          }
        }
      }

      const modeLabel =
        res.mode === "person"
          ? t("page.search.mode_person")
          : t("page.search.mode_titles");
      el.heading.textContent = t("page.search.heading_result", {
        mode: modeLabel,
        query: res.query,
      });
      el.meta.textContent = t("page.search.meta", {
        total: totalResults,
        page: currentPage,
        pages: totalPages,
      });
      renderResults();
    } catch (err) {
      if (destroyed) return;
      setStatus("error", t("page.search.err_search", { err }));
    } finally {
      loading = false;
      if (!destroyed) el.btnMore.disabled = false;
    }
  }

  el.btnMore.addEventListener("click", () => {
    if (currentPage < totalPages) {
      runSearch(currentPage + 1);
    }
  });

  // запускает поиск при первом переходе Lampac в running, не повторяя запрос после загрузки
  function handleServerStatus(s) {
    if (!s || loadedOnce) return;
    if (s.server_phase === "running") {
      runSearch(1);
    } else if (s.server_phase === "starting") {
      setStatus("busy", t("common.waiting_lampac"));
    } else {
      setStatus("stopped", t("common.server_stopped"));
    }
  }

  const unsub = subscribe("status", handleServerStatus);
  handleServerStatus(store.status);

  return () => {
    destroyed = true;
    unsub();
  };
}
