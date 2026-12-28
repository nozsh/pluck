// общие форматирующие и вспомогательные функции для времени, длительности, ключей эпизодов и запросов источников
import { t } from "../i18n.js";

// форматирует секунды в часы:минуты:секунды или минуты:секунды
export function fmtClock(sec) {
  const s = Math.max(0, Math.floor(sec || 0));
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const r = s % 60;
  const pad = (n) => String(n).padStart(2, "0");
  return h > 0 ? `${h}:${pad(m)}:${pad(r)}` : `${pad(m)}:${pad(r)}`;
}

// собирает человекочитаемую длительность из полей MediaDetails (tmdb.rs)
export function fmtDuration(d) {
  const parts = [];
  if (d.media_type === "tv") {
    if (d.seasons) {
      parts.push(t("util.media.seasons_short", { count: d.seasons }));
    }
    if (d.episodes) {
      parts.push(t("util.media.episodes_short", { count: d.episodes }));
    }
    if (d.runtime) {
      parts.push(t("util.media.minutes_approx", { count: d.runtime }));
    }
  } else if (d.runtime) {
    const h = Math.floor(d.runtime / 60);
    const m = d.runtime % 60;
    parts.push(
      h > 0
        ? t("util.media.duration_hm", {
            hours: h,
            minutes: m,
            total: d.runtime,
          })
        : t("util.media.minutes_short", { count: m }),
    );
  }
  return parts.length ? parts.join(" · ") : t("common.dash");
}

// форматирует год и рейтинг в суффикс "(год) [рейтинг]", отсутствующие значения заменяет на тире
export function formatYearRating(year, rating) {
  const y = year || t("common.dash");
  const r = typeof rating === "number" && rating > 0 ? rating.toFixed(2) : t("common.dash");
  return `(${y}) [${r}]`;
}

// форматирует год и рейтинг части коллекции для виджета "Из серии" (CollectionPart из tmdb.rs)
export function formatCollectionMeta(part) {
  return formatYearRating(part.year, part.rating);
}

// собирает части метаданных тайтла для модального плеера: название и суффикс "(год) [рейтинг]"
export function formatTitleMeta(details) {
  if (!details) return { title: "", suffix: "" };
  return {
    title: (details.title || "").trim(),
    suffix: formatYearRating(details.year, details.rating),
  };
}

// ключ таймкода в формате sXXeYY для сериалов и movie для фильмов; совпадает с sync.rs
export function episodeKey(mediaType, season, episode) {
  if (mediaType === "tv") {
    const s = String(season ?? 1).padStart(2, "0");
    const e = String(episode ?? 1).padStart(2, "0");
    return `s${s}e${e}`;
  }
  return "movie";
}

// строка сводки слота просмотра: серия, таймкод, озвучка и балансер
export function formatSlotSummary(mediaType, slot) {
  if (!slot) return "";
  const parts = [];
  if (mediaType === "tv" && slot.season != null && slot.episode != null) {
    const tag = `S${String(slot.season).padStart(2, "0")}E${String(slot.episode).padStart(2, "0")}`;
    parts.push(slot.time <= 0 ? t("util.media.next_episode", { tag }) : tag);
  }
  if (slot.time > 0) {
    parts.push(slot.duration > 0 ? `${fmtClock(slot.time)} / ${fmtClock(slot.duration)}` : fmtClock(slot.time));
  }
  if (slot.voice) {
    const voiceLabel =
      slot.raw_voice && slot.raw_voice.toLowerCase() !== slot.voice.toLowerCase() ? `${slot.voice} (${slot.raw_voice})` : slot.voice;
    parts.push(voiceLabel);
  }
  if (slot.balancer) parts.push(slot.balancer);
  return parts.join(" · ");
}

// унифицированно показывает статус узла, а для ошибок оборачивает текст в pre;
// опция pre включает pre-вывод для любого непустого сообщения (статус плеера),
// а onRetry добавляет кнопку обновления в блок ошибки
export function setStatus(node, state, text, options = {}) {
  if (!text) {
    node.hidden = true;
    node.replaceChildren();
    return;
  }
  node.hidden = false;
  node.dataset.status = state;
  if (state === "error" || options.pre) {
    const pre = document.createElement("pre");
    pre.className = "error-pre";
    pre.textContent = text;

    if (state === "error" && typeof options.onRetry === "function") {
      pre.classList.add("bp-m-0", "bp-grow");
      const row = document.createElement("div");
      row.className = "bp-row bp-between bp-align-start bp-gap-3";

      const btn = document.createElement("button");
      btn.type = "button";
      btn.className = "bp-btn bp-btn--sm bp-shrink-0";
      btn.textContent = options.retryLabel || t("common.refresh");
      btn.addEventListener("click", () => {
        btn.disabled = true;
        options.onRetry();
      });

      row.append(pre, btn);
      node.replaceChildren(row);
    } else {
      node.replaceChildren(pre);
    }
  } else {
    node.textContent = text;
  }
}

// собирает метаданные тайтла для команд mark_title_viewed и add_to_later (sync.rs)
export function buildTitleMetaPayload(item) {
  return {
    id: item.id,
    media_type: item.media_type,
    title: item.title ?? "",
    original_title: item.original_title ?? "",
    year: item.year ?? null,
    poster_url: item.poster_url ?? null,
  };
}

// формирует VideoQuery для команды get_video_sources; для сериалов подставляет год сезона
export function buildVideoQuery(details, season = null) {
  const knownSeasons = (details.season_list || []).map((s) => s.season_number).filter((n) => n > 0);
  const targetSeasonNum = season ?? (details.media_type === "tv" ? 1 : null);
  const seasonYear = (details.season_list || []).find((s) => s.season_number === targetSeasonNum)?.year ?? details.year;

  return {
    id: details.id,
    media_type: details.media_type,
    imdb_id: details.imdb_id,
    title: details.title,
    original_title: details.original_title,
    original_language: details.original_language,
    year: details.year,
    season,
    season_year: seasonYear,
    known_seasons: knownSeasons,
  };
}
