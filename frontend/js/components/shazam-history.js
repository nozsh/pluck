// выпадающий поповер истории Shazam в верхней шапке:
// поиск по трекам и артистам, ленивая пагинация при прокрутке (shazam_list_tracks),
// удаление по одному треку и полная очистка с одним подтверждением, плюс статистика БД в футере
import { invoke, subscribe } from "../store.js";
import { t, tp } from "../i18n.js";
import { notify } from "./notifications.js";

const PAGE_SIZE = 25;
const SEARCH_DEBOUNCE_MS = 220;

const COVER_FALLBACK_SVG =
  '<svg width="18" height="18" viewBox="0 0 24 24" fill="none" aria-hidden="true">' +
  '<path fill="currentColor" fill-rule="evenodd" d="M11.164 4.414a2 2 0 0 0-2.828-2.828l-4.25 4.25a7.303 7.303 0 1 0 10.328 10.328l1.25-1.25a2 2 0 0 0-2.828-2.828l-1.25 1.25a3.303 3.303 0 1 1-4.672-4.672zm8.75 3.422a7.303 7.303 0 0 0-10.328 0l-1.25 1.25a2 2 0 0 0 2.828 2.828l1.25-1.25a3.303 3.303 0 1 1 4.672 4.672l-4.25 4.25a2 2 0 1 0 2.828 2.828l4.25-4.25a7.303 7.303 0 0 0 0-10.328" clip-rule="evenodd"/>' +
  "</svg>";

const OPEN_LINK_SVG =
  '<svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">' +
  '<path d="M14 5h5v5"/>' +
  '<path d="M10 14L19 5"/>' +
  '<path d="M19 14v5H5V5h5"/>' +
  "</svg>";

let initialized = false;

// переводит размер БД в читаемый формат, переиспользуя единицы из page.config.units
function fmtBytes(bytes) {
  const b = Number(bytes || 0);
  if (b < 1024) return t("page.config.units.b", { value: b });
  if (b < 1024 * 1024) {
    return t("page.config.units.kb", { value: (b / 1024).toFixed(1) });
  }
  if (b < 1024 * 1024 * 1024) {
    return t("page.config.units.mb", { value: (b / (1024 * 1024)).toFixed(2) });
  }
  return t("page.config.units.gb", {
    value: (b / (1024 * 1024 * 1024)).toFixed(2),
  });
}

// инициализирует кнопку и выпадающее окно истории Shazam в шапке (вызывается из router.js)
export function initShazamHistory() {
  if (initialized) return;

  const wrapEl = document.getElementById("shazam-history-wrap");
  const btnEl = document.getElementById("btn-shazam-history");
  const popoverEl = document.getElementById("shazam-history-popover");
  const countEl = document.getElementById("shazam-history-count");
  const searchEl = document.getElementById("shazam-history-search");
  const listEl = document.getElementById("shazam-history-list");
  const statsEl = document.getElementById("shazam-history-stats");
  const footActionsEl = document.getElementById("shazam-history-foot-actions");

  if (!wrapEl || !btnEl || !popoverEl || !searchEl || !listEl || !statsEl || !footActionsEl) {
    return;
  }
  initialized = true;

  let isOpen = false;
  let dirty = true;
  let loading = false;
  let clearing = false;
  let query = "";
  let items = [];
  let total = 0;
  let dbTrackCount = 0;
  let dbSizeBytes = 0;
  let loadSeq = 0;
  let debounceTimer = null;

  // активные одношаговые подтверждения: удаление строки или полная очистка
  let confirmingTrackKey = null;
  let confirmingClearAll = false;

  function updateCount() {
    if (countEl) {
      countEl.textContent = String(total);
    }
  }

  // перерисовывает не прокручиваемый футер: статистика БД и кнопка/подтверждение очистки
  function renderFooter() {
    if (confirmingClearAll) {
      statsEl.textContent = t("component.shazam_history.confirm_clear_all");

      const confirmBtn = document.createElement("button");
      confirmBtn.type = "button";
      confirmBtn.className = "bp-btn bp-btn--sm bp-btn--danger";
      confirmBtn.textContent = t("component.shazam_history.btn_confirm_delete");
      confirmBtn.disabled = clearing;
      confirmBtn.addEventListener("click", () => {
        void executeClearAll();
      });

      const cancelBtn = document.createElement("button");
      cancelBtn.type = "button";
      cancelBtn.className = "bp-btn bp-btn--sm";
      cancelBtn.textContent = t("common.cancel");
      cancelBtn.disabled = clearing;
      cancelBtn.addEventListener("click", () => {
        confirmingClearAll = false;
        renderFooter();
      });

      footActionsEl.replaceChildren(cancelBtn, confirmBtn);
      return;
    }

    statsEl.textContent = t("component.shazam_history.stats_line", {
      tracks: tp("component.shazam_history.tracks", dbTrackCount),
      size: fmtBytes(dbSizeBytes),
    });

    const clearBtn = document.createElement("button");
    clearBtn.type = "button";
    clearBtn.className = "bp-btn bp-btn--sm bp-btn--danger";
    clearBtn.textContent = t("component.shazam_history.btn_clear_all");
    clearBtn.disabled = clearing || dbTrackCount === 0;
    clearBtn.addEventListener("click", () => {
      resetRowConfirm();
      confirmingClearAll = true;
      renderFooter();
    });

    footActionsEl.replaceChildren(clearBtn);
  }

  // запрашивает число треков и размер data/shazam.db через shazam_get_settings
  async function loadStats() {
    try {
      const s = await invoke("shazam_get_settings");
      dbTrackCount = Number(s?.track_count || 0);
      dbSizeBytes = Number(s?.db_size_bytes || 0);
      renderFooter();
    } catch (_) {}
  }

  // очищает всю историю после подтверждения в футере
  async function executeClearAll() {
    if (clearing) return;
    clearing = true;
    renderFooter();
    try {
      await invoke("shazam_clear_history");
      confirmingClearAll = false;
      confirmingTrackKey = null;
      items = [];
      total = 0;
      dbTrackCount = 0;
      updateCount();
      renderEmptyState();
      await loadStats();
      notify(t("component.shazam_history.status_cleared"));
    } catch (err) {
      notify(t("component.shazam_history.err_clear", { err }));
    } finally {
      clearing = false;
      renderFooter();
    }
  }

  // сбрасывает незавершенное подтверждение удаления строки
  function resetRowConfirm() {
    if (!confirmingTrackKey) return;
    const prevKey = confirmingTrackKey;
    confirmingTrackKey = null;
    const prevRow = listEl.querySelector(`.shazam-track[data-key="${CSS.escape(prevKey)}"]`);
    if (prevRow && prevRow._renderActions) {
      prevRow._renderActions();
    }
  }

  // собирает DOM-карточку одного трека с одношаговым подтверждением удаления
  function createTrackRow(track) {
    const row = document.createElement("article");
    row.className = "shazam-track";
    row.dataset.key = track.shazam_key;

    const coverWrap = document.createElement("div");
    coverWrap.className = "shazam-track__cover bp-center";
    if (track.cover_url) {
      const img = document.createElement("img");
      img.className = "shazam-track__img";
      img.src = track.cover_url;
      img.alt = track.title;
      img.loading = "lazy";
      img.decoding = "async";
      img.addEventListener("error", () => {
        coverWrap.innerHTML = COVER_FALLBACK_SVG;
      });
      coverWrap.appendChild(img);
    } else {
      coverWrap.innerHTML = COVER_FALLBACK_SVG;
    }

    const info = document.createElement("div");
    info.className = "shazam-track__info";

    const titleEl = document.createElement("div");
    titleEl.className = "shazam-track__title bp-truncate";
    titleEl.textContent = track.title;
    titleEl.title = track.title;

    const metaEl = document.createElement("div");
    metaEl.className = "shazam-track__meta bp-truncate";
    const metaText = track.year ? `${track.artist} · ${track.year}` : track.artist;
    metaEl.textContent = metaText;
    metaEl.title = metaText;

    info.append(titleEl, metaEl);

    const actions = document.createElement("div");
    actions.className = "shazam-track__actions";

    function renderActions() {
      const isConfirming = confirmingTrackKey === track.shazam_key;
      row.dataset.confirming = String(isConfirming);

      if (isConfirming) {
        const confirmBtn = document.createElement("button");
        confirmBtn.type = "button";
        confirmBtn.className = "bp-btn bp-btn--sm bp-btn--danger";
        confirmBtn.textContent = t("component.shazam_history.btn_confirm_delete");
        confirmBtn.addEventListener("click", async () => {
          confirmBtn.disabled = true;
          try {
            await invoke("shazam_delete_track", { shazamKey: track.shazam_key });
            confirmingTrackKey = null;
            items = items.filter((it) => it.shazam_key !== track.shazam_key);
            total = Math.max(0, total - 1);
            updateCount();
            row.remove();
            if (items.length === 0) {
              renderEmptyState();
            }
            await loadStats();
          } catch (err) {
            confirmBtn.disabled = false;
            notify(t("component.shazam_history.err_delete", { err }));
          }
        });

        const cancelBtn = document.createElement("button");
        cancelBtn.type = "button";
        cancelBtn.className = "bp-btn bp-btn--sm";
        cancelBtn.textContent = t("common.cancel");
        cancelBtn.addEventListener("click", () => {
          confirmingTrackKey = null;
          renderActions();
        });

        actions.replaceChildren(confirmBtn, cancelBtn);
        return;
      }

      const nodes = [];
      if (track.shazam_url) {
        const openBtn = document.createElement("button");
        openBtn.type = "button";
        openBtn.className = "bp-btn bp-btn--sm bp-btn--icon shazam-track__btn";
        const openLabel = t("component.shazam_history.open_shazam");
        openBtn.title = openLabel;
        openBtn.setAttribute("aria-label", openLabel);
        openBtn.innerHTML = OPEN_LINK_SVG;
        openBtn.addEventListener("click", () => {
          invoke("open_external_url", { url: track.shazam_url }).catch((err) => {
            notify(String(err));
          });
        });
        nodes.push(openBtn);
      }

      const delBtn = document.createElement("button");
      delBtn.type = "button";
      delBtn.className = "bp-btn bp-btn--sm bp-btn--icon shazam-track__btn";
      const delLabel = t("component.shazam_history.delete_track");
      delBtn.title = delLabel;
      delBtn.setAttribute("aria-label", delLabel);
      delBtn.textContent = "✕";
      delBtn.addEventListener("click", () => {
        if (confirmingClearAll) {
          confirmingClearAll = false;
          renderFooter();
        }
        resetRowConfirm();
        confirmingTrackKey = track.shazam_key;
        renderActions();
      });
      nodes.push(delBtn);

      actions.replaceChildren(...nodes);
    }

    row._renderActions = renderActions;
    renderActions();

    row.append(coverWrap, info, actions);
    return row;
  }

  function renderEmptyState() {
    const empty = document.createElement("div");
    empty.className = "shazam-popover__empty bp-muted";
    empty.textContent = query ? t("component.shazam_history.empty_search") : t("component.shazam_history.empty");
    listEl.replaceChildren(empty);
  }

  // загружает первую или следующую порцию треков через shazam_list_tracks
  async function loadPage({ reset = false } = {}) {
    if (loading && !reset) return;
    if (!reset && items.length >= total) return;

    const seq = ++loadSeq;
    loading = true;

    const offset = reset ? 0 : items.length;
    if (reset) {
      confirmingTrackKey = null;
      if (items.length === 0) {
        const loader = document.createElement("div");
        loader.className = "shazam-popover__empty bp-muted";
        loader.textContent = t("component.shazam_history.loading");
        listEl.replaceChildren(loader);
      }
    }

    try {
      const page = await invoke("shazam_list_tracks", {
        query: query || null,
        limit: PAGE_SIZE,
        offset,
      });

      if (seq !== loadSeq) return;

      total = Number(page.total || 0);
      const nextItems = Array.isArray(page.items) ? page.items : [];
      dirty = false;
      updateCount();

      if (reset) {
        items = nextItems;
        listEl.scrollTop = 0;
        if (items.length === 0) {
          renderEmptyState();
        } else {
          listEl.replaceChildren(...items.map(createTrackRow));
        }
      } else {
        const seen = new Set(items.map((it) => it.shazam_key));
        const frag = document.createDocumentFragment();
        for (const tr of nextItems) {
          if (!seen.has(tr.shazam_key)) {
            seen.add(tr.shazam_key);
            items.push(tr);
            frag.appendChild(createTrackRow(tr));
          }
        }
        listEl.appendChild(frag);
      }
    } catch (err) {
      if (seq !== loadSeq) return;
      const errEl = document.createElement("div");
      errEl.className = "shazam-popover__empty bp-muted";
      errEl.textContent = t("component.shazam_history.err_load", { err });
      if (reset) listEl.replaceChildren(errEl);
    } finally {
      if (seq === loadSeq) {
        loading = false;
      }
    }
  }

  function openPopover() {
    if (isOpen) return;
    isOpen = true;
    confirmingClearAll = false;
    confirmingTrackKey = null;
    popoverEl.hidden = false;
    btnEl.setAttribute("aria-expanded", "true");
    btnEl.dataset.active = "true";
    void loadStats();
    if (dirty || items.length === 0) {
      void loadPage({ reset: true });
    }
  }

  function closePopover() {
    if (!isOpen) return;
    isOpen = false;
    confirmingClearAll = false;
    resetRowConfirm();
    popoverEl.hidden = true;
    btnEl.setAttribute("aria-expanded", "false");
    btnEl.dataset.active = "false";
  }

  btnEl.addEventListener("click", (e) => {
    e.stopPropagation();
    if (isOpen) {
      closePopover();
    } else {
      openPopover();
    }
  });

  // закрытие по клику снаружи и по клавише Escape
  document.addEventListener("pointerdown", (e) => {
    if (!isOpen) return;
    if (!wrapEl.contains(e.target)) {
      closePopover();
    }
  });

  document.addEventListener("keydown", (e) => {
    if (isOpen && e.key === "Escape") {
      e.stopPropagation();
      closePopover();
    }
  });

  // поиск с небольшой задержкой, чтобы не дергать SQLite на каждую клавишу
  searchEl.addEventListener("input", () => {
    clearTimeout(debounceTimer);
    debounceTimer = setTimeout(() => {
      query = searchEl.value.trim();
      void loadPage({ reset: true });
    }, SEARCH_DEBOUNCE_MS);
  });

  // догрузка следующей порции треков при приближении к низу списка
  listEl.addEventListener("scroll", () => {
    if (loading || items.length >= total) return;
    const remain = listEl.scrollHeight - listEl.scrollTop - listEl.clientHeight;
    if (remain < 120) {
      void loadPage({ reset: false });
    }
  });

  // при новом распознавании или очистке данных обновляем открытый поповер и статистику
  subscribe("shazam-history-changed", () => {
    dirty = true;
    if (isOpen) {
      void Promise.all([loadPage({ reset: true }), loadStats()]);
    }
  });
}
