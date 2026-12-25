// захват кадра из видеопотока ArtPlayer в нативном разрешении PNG,
// сохранение через Rust (stills.rs::save_still) и показ уведомления с превью и кнопкой "Показать"
import { invoke } from "../../store.js";
import { t } from "../../i18n.js";
import { notify } from "../notifications.js";

const STILL_CONTROL_NAME = "pluck-still";
const MAX_TITLE_LEN = 60;
const THUMB_MAX_WIDTH = 320;
const CORS_FALLBACK_TIMEOUT_MS = 5000;

const LATIN_FOLD_MAP = {
  "\u00df": "ss",
  "\u00e6": "ae",
  "\u0153": "oe",
  "\u00f8": "o",
  "\u0142": "l",
  "\u0111": "d",
  "\u00c6": "Ae",
  "\u0152": "Oe",
  "\u00d8": "O",
  "\u0141": "L",
  "\u0110": "D",
};

// иконка сохранения кадра в панели ArtPlayer (andrsrxn:image-panoramic)
const STILL_ICON_SVG =
  '<svg width="20" height="20" viewBox="0 0 24 24" fill="none" aria-hidden="true">' +
  '<path fill="currentColor" opacity=".2" d="M22.3 6.25c0-1.06 0-1.6-.34-1.9s-.87-.22-1.93-.08l-7.76 1.07l-.27.03l-.28-.03l-7.75-1.07c-1.06-.14-1.59-.22-1.93.08s-.34.84-.34 1.9v5.53c0 2.37 0 3.56.66 3.8c.67.23 1.41-.7 2.9-2.55l.93-1.17c.63-.79.94-1.18 1.38-1.21s.8.3 1.54 1l2.98 2.75c.5.46.74.68 1.05.73c.3.04.6-.11 1.2-.41l1.6-.8c.56-.29.84-.43 1.13-.4c.3.03.54.23 1.02.61l.97.77c1.4 1.12 2.11 1.68 2.68 1.41c.56-.27.56-1.17.56-2.97z"/>' +
  '<g fill="none" stroke="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke-width="1.5">' +
  '<path d="M22.3 7.35c0-1.63 0-2.44-.5-2.89s-1.33-.35-2.97-.15c-2.1.25-4.74.5-6.83.5c-2.1 0-4.74-.25-6.83-.5c-1.64-.2-2.47-.3-2.97.15s-.5 1.26-.5 2.89v9.39c0 1.59 0 2.38.49 2.83c.5.45 1.3.36 2.9.2c2.11-.21 4.8-.44 6.9-.44s4.8.23 6.91.44c1.61.16 2.42.25 2.91-.2s.5-1.24.5-2.83z"/>' +
  '<path d="m1.84 17.55l2.81-4.2c1.27-1.9 1.9-2.84 2.79-2.94l.24-.02c.89.01 1.58.89 2.97 2.63l.56.71c.5.62.74.92 1.02 1.1c.47.29 1.04.36 1.56.19c.32-.1.63-.35 1.26-.83c.55-.42.82-.63 1.11-.73c.47-.17.98-.15 1.43.07c.28.13.53.36 1.03.84l3.35 3.18"/>' +
  '<path fill="currentColor" d="M16.43 9.25a.66.66 0 1 0 1.32 0a.66.66 0 0 0-1.32 0"/>' +
  "</g>" +
  "</svg>";

// очищает название до ASCII PascalCase без пробелов, спецсимволов и нелатинских букв
function sanitizeTitlePart(raw) {
  if (typeof raw !== "string") return "";
  const trimmed = raw.trim();
  if (!trimmed) return "";

  const folded = trimmed
    .replace(/[\u00df\u00e6\u0153\u00f8\u0142\u0111\u00c6\u0152\u00d8\u0141\u0110]/g, (ch) => LATIN_FOLD_MAP[ch] ?? ch)
    .normalize("NFKD")
    .replace(/[\u0300-\u036f]/g, "")
    .replace(/['\u2019\u2018`]/g, "");

  const hasAsciiLetters = /[A-Za-z]/.test(folded);
  if (!hasAsciiLetters) {
    // названия вроде "1917" или "300" разрешаем, но отбрасываем строки с кириллицей или иероглифами
    const nonAsciiOnly = folded.replace(/[\x00-\x7f]/g, "");
    if (/\p{L}/u.test(nonAsciiOnly)) {
      return "";
    }
  }

  const words = folded.match(/[A-Za-z0-9]+/g);
  if (!words || words.length === 0) return "";

  let result = "";
  for (const word of words) {
    const part = word[0].toUpperCase() + word.slice(1);
    if (result.length + part.length > MAX_TITLE_LEN) {
      if (!result) {
        result = part.slice(0, MAX_TITLE_LEN);
      }
      break;
    }
    result += part;
  }

  return result;
}

// форматирует тайминг в HH-MM-SS с ведущими нулями для корректной сортировки файлов
function formatTimingPart(seconds) {
  const total = Math.max(0, Math.floor(Number.isFinite(seconds) ? seconds : 0));
  const hh = Math.floor(total / 3600);
  const mm = Math.floor((total % 3600) / 60);
  const ss = total % 60;
  return [hh, mm, ss].map((n) => String(n).padStart(2, "0")).join("-");
}

// собирает базовое имя файла вида Still-EnTitle-[S01E02-]HH-MM-SS
function buildStillStem(details, session, currentTime) {
  const titlePart =
    sanitizeTitlePart(details?.en_title) ||
    sanitizeTitlePart(details?.original_title) ||
    sanitizeTitlePart(details?.title) ||
    (details?.id ? `TMDB${details.id}` : "Video");

  const parts = ["Still", titlePart];

  if (details?.media_type === "tv" && session?.season != null && session?.episode != null) {
    const sTag = String(session.season).padStart(2, "0");
    const eTag = String(session.episode).padStart(2, "0");
    parts.push(`S${sTag}E${eTag}`);
  }

  parts.push(formatTimingPart(currentTime));
  return parts.join("-");
}

// кодирует canvas в PNG Blob и возвращает легкий data URL превью для карточки уведомления
function encodeCanvasArtifacts(canvas) {
  return new Promise((resolve, reject) => {
    let previewUrl = "";
    try {
      const thumbW = Math.min(THUMB_MAX_WIDTH, canvas.width);
      const thumbH = Math.max(1, Math.round((canvas.height * thumbW) / canvas.width));
      const thumb = document.createElement("canvas");
      thumb.width = thumbW;
      thumb.height = thumbH;
      const tctx = thumb.getContext("2d");
      if (tctx) {
        tctx.drawImage(canvas, 0, 0, thumbW, thumbH);
        previewUrl = thumb.toDataURL("image/jpeg", 0.85);
      }
    } catch (err) {
      reject(err);
      return;
    }

    try {
      canvas.toBlob((blob) => {
        if (!blob) {
          reject(new Error("canvas.toBlob returned null"));
          return;
        }
        resolve({ blob, previewUrl });
      }, "image/png");
    } catch (err) {
      reject(err);
    }
  });
}

// рисует текущий кадр video-элемента на canvas в исходном разрешении потока
function drawVideoToCanvas(video) {
  const width = video.videoWidth;
  const height = video.videoHeight;
  if (!width || !height) {
    throw new Error("empty video dimensions");
  }

  const canvas = document.createElement("canvas");
  canvas.width = width;
  canvas.height = height;
  const ctx = canvas.getContext("2d");
  if (!ctx) {
    throw new Error("2d context unavailable");
  }
  ctx.drawImage(video, 0, 0, width, height);
  return { canvas, width, height };
}

// резервный захват для прямых HTTP-потоков без MSE: открывает временный video с crossOrigin="anonymous"
function captureViaCorsFallback(srcUrl, timeSec) {
  return new Promise((resolve, reject) => {
    const probe = document.createElement("video");
    probe.crossOrigin = "anonymous";
    probe.muted = true;
    probe.playsInline = true;
    probe.preload = "auto";

    let settled = false;
    const cleanup = () => {
      clearTimeout(timer);
      probe.removeEventListener("loadeddata", onLoadedData);
      probe.removeEventListener("seeked", onSeeked);
      probe.removeEventListener("error", onError);
      probe.pause();
      probe.removeAttribute("src");
      probe.load();
    };

    const fail = (err) => {
      if (settled) return;
      settled = true;
      cleanup();
      reject(err);
    };

    const grab = () => {
      if (settled) return;
      settled = true;
      try {
        const frame = drawVideoToCanvas(probe);
        cleanup();
        resolve(frame);
      } catch (err) {
        cleanup();
        reject(err);
      }
    };

    const onSeeked = () => grab();
    const onError = () => fail(new Error("cors fallback load failed"));
    const onLoadedData = () => {
      const target =
        Number.isFinite(timeSec) && timeSec > 0.05
          ? Number.isFinite(probe.duration)
            ? Math.min(timeSec, Math.max(0, probe.duration - 0.05))
            : timeSec
          : 0;
      if (target > 0.05 && Math.abs((probe.currentTime || 0) - target) > 0.05) {
        probe.currentTime = target;
      } else {
        grab();
      }
    };

    const timer = setTimeout(() => fail(new Error("cors fallback timeout")), CORS_FALLBACK_TIMEOUT_MS);

    probe.addEventListener("loadeddata", onLoadedData, { once: true });
    probe.addEventListener("seeked", onSeeked, { once: true });
    probe.addEventListener("error", onError, { once: true });
    probe.src = srcUrl;
    probe.load();
  });
}

// проверяет, связана ли ошибка экспорта canvas с кросс-доменным ограничением CORS
function isSecurityError(err) {
  return err?.name === "SecurityError" || /tainted|insecure|cross-origin/i.test(String(err?.message || err));
}

// отправляет сырые байты PNG в Rust (stills.rs::save_still) с заголовком x-still-stem
async function invokeSaveStill(pngBytes, stem) {
  const rawInvoke = window.__TAURI__?.core?.invoke;
  if (typeof rawInvoke !== "function") {
    throw new Error(t("component.player.stills.err_ipc_unavailable"));
  }
  return rawInvoke("save_still", pngBytes, {
    headers: {
      "x-still-stem": stem,
    },
  });
}

// создает контроллер кнопки скриншота в панели ArtPlayer
export function createStillsController({ art, getDetails, getPlaySession, hasActiveStream, isVlcActive, isDestroyed, exitFullscreen }) {
  const videoEl = art.video;

  // захватывает текущий кадр синхронно в момент клика, кодирует PNG и сохраняет через Rust
  async function captureStill() {
    if (isDestroyed()) return;

    if (isVlcActive()) {
      notify(t("component.player.stills.err_vlc_active"));
      return;
    }

    if (!hasActiveStream() || videoEl.readyState < 2 || !videoEl.videoWidth || !videoEl.videoHeight) {
      notify(t("component.player.stills.err_not_ready"));
      return;
    }

    const details = getDetails();
    const session = getPlaySession();
    const captureTime = videoEl.currentTime || 0;
    const stem = buildStillStem(details, session, captureTime);

    try {
      let frame = drawVideoToCanvas(videoEl);
      let artifacts;

      try {
        artifacts = await encodeCanvasArtifacts(frame.canvas);
      } catch (err) {
        // при прямом HTTP-потоке без MSE пробуем одноразовый CORS-захват без влияния на плеер
        const directUrl = videoEl.currentSrc || videoEl.src || "";
        if (isSecurityError(err) && /^https?:\/\//i.test(directUrl)) {
          try {
            frame = await captureViaCorsFallback(directUrl, captureTime);
            artifacts = await encodeCanvasArtifacts(frame.canvas);
          } catch (_) {
            notify(t("component.player.stills.err_cors"));
            return;
          }
        } else {
          throw err;
        }
      }

      const bytes = new Uint8Array(await artifacts.blob.arrayBuffer());
      const saved = await invokeSaveStill(bytes, stem);

      notify({
        title: t("component.player.stills.notif_title"),
        description: t("component.player.stills.notif_desc", {
          file: saved.file_name,
          width: frame.width,
          height: frame.height,
        }),
        image: artifacts.previewUrl,
        imageAlt: saved.file_name,
        actions: [
          {
            label: t("component.player.stills.action_show"),
            primary: true,
            async onClick(handle) {
              try {
                await exitFullscreen();
                await invoke("open_stills_dir", {
                  fileName: saved.file_name,
                });
                handle.dismiss();
              } catch (err) {
                notify(t("component.player.stills.err_open_dir", { err }));
              }
            },
          },
        ],
      });
    } catch (err) {
      notify(t("component.player.stills.err_capture", { err }));
    }
  }

  // монтирует кнопку сохранения кадра слева от меню качества в панели ArtPlayer
  function mount() {
    if (!art?.controls) return;
    const option = {
      name: STILL_CONTROL_NAME,
      position: "right",
      index: 10,
      tooltip: t("component.player.stills.btn_tooltip"),
      html: STILL_ICON_SVG,
      click() {
        void captureStill();
      },
    };
    if (art.controls[STILL_CONTROL_NAME]) {
      art.controls.update(option);
    } else {
      art.controls.add(option);
    }
  }

  // убирает контрол при уничтожении плеера
  function destroy() {
    if (art?.controls?.[STILL_CONTROL_NAME]) {
      art.controls.remove(STILL_CONTROL_NAME);
    }
  }

  return { mount, destroy };
}
