// страница персоны: загружает данные через get_person_details, показывает биографию
// и фильмографию (cast/crew) с фильтрацией по типу и сортировкой
import { store, subscribe, invoke } from "../store.js";
import { t } from "../i18n.js";
import { shareEntity } from "../utils/share.js";
import { createPhotoPlaceholder, decoratePhotoPlaceholder, togglePhotoFallback } from "../components/photo-placeholder.js";

// вычисляет возраст на дату смерти или на текущую дату
function calcAge(birthStr, deathStr = null) {
  if (!birthStr || birthStr.length < 10) return null;
  const birth = new Date(birthStr);
  const end = deathStr && deathStr.length >= 10 ? new Date(deathStr) : new Date();
  if (Number.isNaN(birth.getTime()) || Number.isNaN(end.getTime())) return null;

  let age = end.getFullYear() - birth.getFullYear();
  const m = end.getMonth() - birth.getMonth();
  if (m < 0 || (m === 0 && end.getDate() < birth.getDate())) {
    age -= 1;
  }
  return age >= 0 ? age : null;
}

// переводит ISO-дату YYYY-MM-DD в формат ДД.ММ.ГГГГ
function fmtDateRu(iso) {
  if (!iso || iso.length < 10) return iso || t("common.dash");
  const [y, m, d] = iso.slice(0, 10).split("-");
  return `${d}.${m}.${y}`;
}

// создает карточку работы со ссылкой на страницу тайтла
function createCreditCard(item) {
  const article = document.createElement("article");
  article.className = "media-card credit-card bp-frame bp-frame--crosshair bp-p-2 bp-gap-2";
  article.dataset.card = "";
  article.dataset.id = String(item.id);
  article.dataset.mediaType = item.media_type;
  article.setAttribute("role", "link");
  article.tabIndex = 0;

  const openTitle = () => {
    window.location.hash = `#/title/${item.media_type}/${item.id}`;
  };
  article.addEventListener("click", openTitle);
  article.addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      openTitle();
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
    posterWrap.appendChild(createPhotoPlaceholder("media-card__placeholder", t("component.placeholder.no_cover")));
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
  const parts = [item.year, item.media_type.toUpperCase(), item.rating > 0 ? `★ ${item.rating.toFixed(1)}` : null].filter(Boolean);
  meta.textContent = parts.join(" · ");
  body.appendChild(meta);

  if (item.role) {
    const role = document.createElement("p");
    role.className = "media-card__meta credit-card__role";
    role.textContent = item.role;
    role.title = item.role;
    body.appendChild(role);
  }

  article.appendChild(body);
  return article;
}

// монтирует страницу и возвращает функцию отписки; данные грузятся только после запуска Lampac
export function mount(root, params = {}) {
  const q = (sel) => root.querySelector(sel);
  const el = {
    metaId: q("#person-meta-id"),
    status: q("#person-status"),
    content: q("#person-content"),
    photo: q("#person-photo"),
    photoPlaceholder: q("#person-photo-placeholder"),
    btnShare: q("#btn-person-share"),
    name: q("#person-name"),
    aka: q("#person-aka"),
    dept: q("#person-dept"),
    birthday: q("#person-birthday"),
    deathdayLabel: q("#person-deathday-label"),
    deathday: q("#person-deathday"),
    birthplace: q("#person-birthplace"),
    creditsCount: q("#person-credits-count"),
    bio: q("#person-bio"),
    tabCast: q("#person-tab-cast"),
    tabCrew: q("#person-tab-crew"),
    typeFilter: q("#person-type-filter"),
    sortBar: q("#person-sort"),
    creditsEmpty: q("#person-credits-empty"),
    creditsList: q("#person-credits-list"),
  };

  const { id } = params;
  let destroyed = false;
  let loading = false;
  let person = null;

  let activeRoleTab = "cast";
  let mediaFilter = "all";
  let sortMode = "popularity";

  el.metaId.textContent = `PERSON // TMDB:${id ?? t("common.unknown")}`;
  decoratePhotoPlaceholder(el.photoPlaceholder);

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

  // фильтрует и сортирует фильмографию активной вкладки по выбранным критериям
  function renderCredits() {
    if (!person) return;

    const source = activeRoleTab === "crew" ? person.crew : person.cast;
    const filtered = mediaFilter === "all" ? source.slice() : source.filter((item) => item.media_type === mediaFilter);

    if (sortMode === "year") {
      filtered.sort((a, b) => {
        const ya = Number(a.year || 0);
        const yb = Number(b.year || 0);
        return yb - ya || b.popularity - a.popularity;
      });
    } else if (sortMode === "rating") {
      filtered.sort((a, b) => {
        // приоритет тайтлам с реальным числом голосов, чтобы 10.0 с одним голосом не забивали топ
        const score = (x) => (x.vote_count >= 20 ? x.rating : x.rating * 0.5);
        return score(b) - score(a) || b.vote_count - a.vote_count;
      });
    } else {
      filtered.sort((a, b) => b.popularity - a.popularity || b.vote_count - a.vote_count);
    }

    if (filtered.length === 0) {
      el.creditsList.replaceChildren();
      el.creditsEmpty.hidden = false;
    } else {
      el.creditsEmpty.hidden = true;
      el.creditsList.replaceChildren(...filtered.map(createCreditCard));
    }
  }

  // переключает вкладки cast/crew и перерисовывает список работ
  function switchRoleTab(tab) {
    activeRoleTab = tab;
    el.tabCast.setAttribute("aria-selected", String(tab === "cast"));
    el.tabCrew.setAttribute("aria-selected", String(tab === "crew"));
    renderCredits();
  }

  el.tabCast.addEventListener("click", () => switchRoleTab("cast"));
  el.tabCrew.addEventListener("click", () => switchRoleTab("crew"));

  // кнопка "Поделиться": копирует ссылку на страницу персоны через лендинг
  el.btnShare?.addEventListener("click", () => {
    if (!person) return;
    void shareEntity("person", person.id, person.name);
  });

  for (const btn of el.typeFilter.querySelectorAll("[data-filter]")) {
    btn.addEventListener("click", () => {
      mediaFilter = btn.dataset.filter;
      for (const b of el.typeFilter.querySelectorAll("[data-filter]")) {
        b.dataset.active = String(b === btn);
      }
      renderCredits();
    });
  }

  for (const btn of el.sortBar.querySelectorAll("[data-sort]")) {
    btn.addEventListener("click", () => {
      sortMode = btn.dataset.sort;
      for (const b of el.sortBar.querySelectorAll("[data-sort]")) {
        b.dataset.active = String(b === btn);
      }
      renderCredits();
    });
  }

  // заполняет карточку персоны, возраст и биографию, скрывая отсутствующие поля
  function renderPerson(p) {
    el.metaId.textContent = `PERSON // TMDB:${p.id}`;

    togglePhotoFallback(el.photo, el.photoPlaceholder, p.photo_url, p.name);

    el.name.textContent = p.name;

    if (p.also_known_as.length > 0) {
      el.aka.textContent = p.also_known_as.join(" · ");
      el.aka.hidden = false;
    } else {
      el.aka.hidden = true;
    }

    el.dept.textContent = p.known_for_department ?? t("common.dash");

    const age = calcAge(p.birthday, p.deathday);
    if (p.birthday) {
      el.birthday.textContent = age != null && !p.deathday ? `${fmtDateRu(p.birthday)} (${age})` : fmtDateRu(p.birthday);
    } else {
      el.birthday.textContent = t("common.dash");
    }

    if (p.deathday) {
      el.deathday.textContent = age != null ? `${fmtDateRu(p.deathday)} (${age})` : fmtDateRu(p.deathday);
      el.deathdayLabel.hidden = false;
      el.deathday.hidden = false;
    } else {
      el.deathdayLabel.hidden = true;
      el.deathday.hidden = true;
    }

    el.birthplace.textContent = p.place_of_birth ?? t("common.dash");
    el.creditsCount.textContent =
      p.crew.length > 0
        ? t("page.person.credits.summary", {
            cast: p.cast.length,
            crew: p.crew.length,
          })
        : `${p.cast.length}`;
    el.bio.textContent = p.biography || t("page.person.no_biography");

    el.tabCast.textContent = t("page.person.tabs.cast_count", {
      count: p.cast.length,
    });
    el.tabCrew.textContent = t("page.person.tabs.crew_count", {
      count: p.crew.length,
    });
    el.tabCrew.hidden = p.crew.length === 0;

    // если у персоны нет актерских ролей, а есть только съемочная группа, сразу открываем вкладку crew
    activeRoleTab = p.cast.length === 0 && p.crew.length > 0 ? "crew" : "cast";
    el.tabCast.setAttribute("aria-selected", String(activeRoleTab === "cast"));
    el.tabCrew.setAttribute("aria-selected", String(activeRoleTab === "crew"));

    renderCredits();
    el.content.hidden = false;
  }

  // запрашивает get_person_details один раз; повторные статусы сервера не дублируют запрос
  async function fetchPerson() {
    if (loading || person) return;
    if (!id) {
      setStatus("error", t("page.person.status.err_invalid_id"));
      return;
    }

    loading = true;
    setStatus("busy", t("page.person.status.loading"));

    try {
      const data = await invoke("get_person_details", { id });
      if (destroyed) return;
      person = data;
      setStatus("ok", "");
      renderPerson(data);
    } catch (err) {
      if (destroyed) return;
      setStatus("error", t("page.person.status.err_load", { err }));
    } finally {
      loading = false;
    }
  }

  // запускает загрузку при переходе Lampac в running и показывает ожидание или остановку
  function handleServerStatus(s) {
    if (!s || person) return;
    if (s.server_phase === "running") {
      fetchPerson();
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
