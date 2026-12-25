// сборка публичных share-ссылок на лендинг (https://pluck.nzsh.cc/share), генерация ASCII-слага tl
// и копирование в буфер обмена с показом in-app уведомления
import { t } from "../i18n.js";
import { notify } from "../components/notifications.js";

const SHARE_BASE_URL = "https://pluck.nzsh.cc/share";
const MAX_SHARE_SLUG_LEN = 60;
const SHARE_LATIN_MAP = {
  "\u00df": "ss",
  "\u00e6": "ae",
  "\u0153": "oe",
  "\u00f8": "o",
  "\u0142": "l",
  "\u0111": "d",
};

// формирует ASCII-слаг для косметического параметра tl; при наличии нелатинских букв возвращает пустую строку
export function slugifyShareTitle(raw) {
  if (typeof raw !== "string") return "";
  const trimmed = raw.trim();
  if (!trimmed) return "";

  const folded = trimmed
    .toLowerCase()
    .replace(/[\u00df\u00e6\u0153\u00f8\u0142\u0111]/g, (ch) => SHARE_LATIN_MAP[ch] ?? ch)
    .normalize("NFKD")
    .replace(/[\u0300-\u036f]/g, "");

  // если в названии остались кириллица, иероглифы или другие не-ASCII буквы, tl опускаем целиком
  if (/[^\x00-\x7f]/.test(folded.replace(/[^\p{L}]/gu, ""))) {
    return "";
  }

  let slug = folded
    .replace(/['\u2019\u2018`]/g, "")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");

  if (slug.length > MAX_SHARE_SLUG_LEN) {
    const cut = slug.slice(0, MAX_SHARE_SLUG_LEN);
    const lastDash = cut.lastIndexOf("-");
    slug = (lastDash >= 12 ? cut.slice(0, lastDash) : cut).replace(/-+$/g, "");
  }

  return slug;
}

// собирает ссылку вида https://pluck.nzsh.cc/share?type=...&id=...[&tl=...]
export function buildShareUrl(type, id, enTitle) {
  if (type !== "movie" && type !== "tv" && type !== "person") return null;
  const numId = Number(id);
  if (!Number.isSafeInteger(numId) || numId <= 0) return null;

  const params = new URLSearchParams({
    type,
    id: String(numId),
  });
  const tl = slugifyShareTitle(enTitle);
  if (tl) {
    params.set("tl", tl);
  }
  return `${SHARE_BASE_URL}?${params.toString()}`;
}

// копирует строку в буфер обмена с фолбэком для окружений без Clipboard API
async function copyTextToClipboard(text) {
  if (navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch (_) {}
  }

  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "");
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    ta.style.pointerEvents = "none";
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand("copy");
    ta.remove();
    return ok;
  } catch (_) {
    return false;
  }
}

// копирует share-ссылку сущности и показывает компактное уведомление через движок уведомлений
export async function shareEntity(type, id, enTitle) {
  const url = buildShareUrl(type, id, enTitle);
  if (!url) return;

  const ok = await copyTextToClipboard(url);
  notify(ok ? t("common.copied") : t("common.copy_failed"));
}
