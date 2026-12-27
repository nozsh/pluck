// общий модуль заглушек для слотов без изображения: единый набор классов из monochrome.css
import { t } from "../i18n.js";

export const PHOTO_PLACEHOLDER_CLASS =
  "bp-frame bp-frame--blueprint bp-center bp-meta bp-grow bp-w-full";

// создает заглушку для динамически рендеримых карточек с сохранением семантического класса
export function createPhotoPlaceholder(semanticClass, label = null) {
  const el = document.createElement("span");
  el.className = `${semanticClass} ${PHOTO_PLACEHOLDER_CLASS}`;
  el.textContent = label ?? t("component.placeholder.no_photo");
  return el;
}

// добавляет стилевые классы к статической заглушке из HTML-шаблона, сохраняя семантический класс
export function decoratePhotoPlaceholder(el, label = null) {
  if (!el) return;
  el.classList.add(...PHOTO_PLACEHOLDER_CLASS.split(" "));
  el.textContent = label ?? t("component.placeholder.no_photo");
}

// переключает показ изображения и заглушки, выставляя src и alt для загруженной картинки
export function togglePhotoFallback(img, placeholder, url, alt) {
  if (url) {
    img.src = url;
    img.alt = alt;
    img.loading = "lazy";
    img.decoding = "async";
    img.hidden = false;
    placeholder.hidden = true;
  } else {
    img.hidden = true;
    placeholder.hidden = false;
  }
}
