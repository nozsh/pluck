// контроллер распознавания музыки (Shazam) в ArtPlayer и VLC:
// кнопка в панели плеера, синхронная анимация волны прогресса и сияния за плеером,
// принудительный показ панели на время распознавания и уведомления через notifications.js
import { invoke, subscribe, notifyShazamHistoryChanged } from "../../store.js";
import { t } from "../../i18n.js";
import { notify, dismissNotification } from "../notifications.js";

const SHAZAM_CONTROL_NAME = "pluck-shazam";
const SHAZAM_NOTIF_ID = "shazam-status";

const GLOW_CANVAS_W = 180;
const GLOW_CANVAS_H = 110;
const RESULT_SETTLE_MS = 380;
const RESULT_HOLD_MS = 2800;
const RESULT_FADE_MS = 450;

// амплитуда живой аудио-волны (в пикселях) для окна и полноэкранного режима
const WAVE_WINDOW_AMP_PX = 7.5;
const WAVE_FS_AMP_PX = 9.5;
const WAVE_SAMPLE_STEP_PX = 4;

// палитра радужных переливов, общая для волны прогресса и сияния за плеером
const RAINBOW_STOPS = [
  [63, 224, 198],
  [77, 166, 255],
  [169, 107, 255],
  [255, 94, 168],
  [255, 148, 77],
  [255, 216, 77],
];

const COLOR_SUCCESS = [46, 204, 113];
const COLOR_FAIL = [255, 92, 92];

// иконка Shazam в панели ArtPlayer
const SHAZAM_ICON_SVG =
  '<svg width="20" height="20" viewBox="0 0 24 24" fill="none" aria-hidden="true">' +
  '<path fill="currentColor" fill-rule="evenodd" d="M11.164 4.414a2 2 0 0 0-2.828-2.828l-4.25 4.25a7.303 7.303 0 1 0 10.328 10.328l1.25-1.25a2 2 0 0 0-2.828-2.828l-1.25 1.25a3.303 3.303 0 1 1-4.672-4.672zm8.75 3.422a7.303 7.303 0 0 0-10.328 0l-1.25 1.25a2 2 0 0 0 2.828 2.828l1.25-1.25a3.303 3.303 0 1 1 4.672 4.672l-4.25 4.25a2 2 0 1 0 2.828 2.828l4.25-4.25a7.303 7.303 0 0 0 0-10.328" clip-rule="evenodd"/>' +
  "</svg>";

// параметры независимых дышащих пятен и выплывающих лучей для сияния за плеером
const GLOW_BLOBS = [
  { orbitX: 0.34, orbitY: 0.36, speed: 0.42, phase: 0.0, radius: 0.34, colorOffset: 0.0 },
  { orbitX: 0.38, orbitY: 0.32, speed: -0.35, phase: 1.4, radius: 0.32, colorOffset: 0.2 },
  { orbitX: 0.32, orbitY: 0.38, speed: 0.51, phase: 2.8, radius: 0.3, colorOffset: 0.42 },
  { orbitX: 0.36, orbitY: 0.34, speed: -0.46, phase: 4.1, radius: 0.33, colorOffset: 0.65 },
  { orbitX: 0.3, orbitY: 0.35, speed: 0.38, phase: 5.2, radius: 0.28, colorOffset: 0.84 },
];

// лучи по периметру (верх, низ, лево, право): асинхронно выплывают за границы окна плеера
const GLOW_RAYS = [
  { angle: -Math.PI * 0.5, freq1: 0.72, freq2: 0.37, seed: 0.3, spread: 0.42, colorOffset: 0.08 },
  { angle: -Math.PI * 0.18, freq1: 0.64, freq2: 0.41, seed: 1.7, spread: 0.38, colorOffset: 0.24 },
  { angle: Math.PI * 0.16, freq1: 0.81, freq2: 0.29, seed: 2.9, spread: 0.4, colorOffset: 0.4 },
  { angle: Math.PI * 0.5, freq1: 0.68, freq2: 0.45, seed: 4.2, spread: 0.44, colorOffset: 0.58 },
  { angle: Math.PI * 0.84, freq1: 0.76, freq2: 0.33, seed: 5.5, spread: 0.38, colorOffset: 0.74 },
  { angle: -Math.PI * 0.82, freq1: 0.69, freq2: 0.39, seed: 6.4, spread: 0.4, colorOffset: 0.9 },
];

function lerp(a, b, k) {
  return a + (b - a) * k;
}

function clamp01(v) {
  return Math.max(0, Math.min(1, v));
}

function easeOutCubic(x) {
  const k = clamp01(x);
  return 1 - Math.pow(1 - k, 3);
}

// плавно выбирает RGB из циклической палитры по нормализованной позиции [0, 1)
function samplePalette(pos) {
  const n = RAINBOW_STOPS.length;
  const wrapped = ((pos % 1) + 1) % 1;
  const scaled = wrapped * n;
  const i0 = Math.floor(scaled) % n;
  const i1 = (i0 + 1) % n;
  const frac = scaled - Math.floor(scaled);
  const c0 = RAINBOW_STOPS[i0];
  const c1 = RAINBOW_STOPS[i1];
  return [Math.round(lerp(c0[0], c1[0], frac)), Math.round(lerp(c0[1], c1[1], frac)), Math.round(lerp(c0[2], c1[2], frac))];
}

function mixRgb(c0, c1, k) {
  const tVal = clamp01(k);
  return [Math.round(lerp(c0[0], c1[0], tVal)), Math.round(lerp(c0[1], c1[1], tVal)), Math.round(lerp(c0[2], c1[2], tVal))];
}

function rgbStr(rgb, alpha = 1) {
  if (alpha >= 0.999) {
    return `rgb(${rgb[0]}, ${rgb[1]}, ${rgb[2]})`;
  }
  return `rgba(${rgb[0]}, ${rgb[1]}, ${rgb[2]}, ${alpha.toFixed(3)})`;
}

// копирует строку в буфер обмена с фолбэком для окружений без Clipboard API
async function copyText(text) {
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

// создает контроллер кнопки Shazam и визуальных эффектов для модального плеера
export function createShazamController({
  art,
  stageWrapEl,
  getCurrentStreamUrl,
  hasActiveStream,
  isVlcActive,
  getActiveVlcSessionId,
  isDestroyed,
  exitFullscreen,
}) {
  const videoEl = art.video;
  const playerEl = art.template?.$player || art.template?.$root;
  const gradId = `shazam-wave-grad-${Math.random().toString(36).slice(2, 8)}`;

  let recognizing = false;
  let activeInVlc = false;
  let activeRunSeq = 0;
  let controlsPinned = false;

  // состояние визуальных эффектов ArtPlayer: "idle" | "recognizing" | "success" | "fail"
  let fxState = "idle";
  let rafId = null;
  let lastFrameAt = 0;
  let phase = 0;
  let waveAmp = 0;
  let glowAlpha = 0;
  let resultStartAt = 0;
  let resultTargetColor = COLOR_SUCCESS;
  let resultStartAmp = 0;

  // DOM-элементы визуальных эффектов создаются лениво и привязаны к жизненному циклу плеера
  let glowCanvas = null;
  let glowCtx = null;
  let waveSvg = null;
  let wavePath = null;
  let waveEchoPath = null;
  let waveGrad = null;
  let waveStops = [];

  // гарантирует наличие низкоразрешающего canvas-сияния строго под видеоплеером
  function ensureGlowCanvas() {
    if (glowCanvas || !stageWrapEl) return;
    const canvas = document.createElement("canvas");
    canvas.className = "shazam-glow-canvas";
    canvas.width = GLOW_CANVAS_W;
    canvas.height = GLOW_CANVAS_H;
    canvas.setAttribute("aria-hidden", "true");
    canvas.hidden = true;
    stageWrapEl.prepend(canvas);
    glowCanvas = canvas;
    glowCtx = canvas.getContext("2d");
  }

  // монтирует SVG-волну поверх внутренней дорожки прогресса ArtPlayer
  function ensureWaveOverlay() {
    if (waveSvg && waveSvg.isConnected) return true;
    const barHost = playerEl?.querySelector(".art-control-progress-inner") || art.template?.$progress;
    if (!barHost) return false;

    const ns = "http://www.w3.org/2000/svg";
    const svg = document.createElementNS(ns, "svg");
    svg.setAttribute("class", "shazam-progress-wave");
    svg.setAttribute("aria-hidden", "true");
    svg.setAttribute("preserveAspectRatio", "none");

    const defs = document.createElementNS(ns, "defs");
    const grad = document.createElementNS(ns, "linearGradient");
    grad.setAttribute("id", gradId);
    grad.setAttribute("gradientUnits", "userSpaceOnUse");
    grad.setAttribute("x1", "0");
    grad.setAttribute("y1", "0");
    grad.setAttribute("x2", "320");
    grad.setAttribute("y2", "0");

    const stops = [];
    for (let i = 0; i < 6; i += 1) {
      const stop = document.createElementNS(ns, "stop");
      stop.setAttribute("offset", `${(i / 5) * 100}%`);
      grad.appendChild(stop);
      stops.push(stop);
    }
    defs.appendChild(grad);

    const echoPath = document.createElementNS(ns, "path");
    echoPath.setAttribute("class", "shazam-progress-wave__echo");
    echoPath.setAttribute("fill", "none");
    echoPath.setAttribute("stroke", `url(#${gradId})`);
    echoPath.setAttribute("stroke-width", "1.8");
    echoPath.setAttribute("stroke-linecap", "round");
    echoPath.setAttribute("stroke-linejoin", "round");

    const path = document.createElementNS(ns, "path");
    path.setAttribute("class", "shazam-progress-wave__path");
    path.setAttribute("fill", "none");
    path.setAttribute("stroke", `url(#${gradId})`);
    path.setAttribute("stroke-width", "3");
    path.setAttribute("stroke-linecap", "round");
    path.setAttribute("stroke-linejoin", "round");

    svg.appendChild(defs);
    svg.appendChild(echoPath);
    svg.appendChild(path);
    barHost.appendChild(svg);

    waveSvg = svg;
    waveGrad = grad;
    waveEchoPath = echoPath;
    wavePath = path;
    waveStops = stops;
    return true;
  }

  // не даем автоскрытию ArtPlayer снять .art-control-show, пока панель закреплена
  function handleArtControlToggle(visible) {
    if (visible || !controlsPinned || isDestroyed()) return;
    queueMicrotask(() => {
      if (controlsPinned && !isDestroyed()) {
        art.controls.show = true;
      }
    });
  }

  art.on("control", handleArtControlToggle);

  // закрепляет панель управления ArtPlayer на время распознавания и перезапускает ее таймер при отпускании
  function setControlsPinned(pinned, { refreshAutoHide = false } = {}) {
    if (!playerEl) return;
    controlsPinned = Boolean(pinned);
    playerEl.classList.toggle("pluck-shazam-pin-controls", controlsPinned);
    if (controlsPinned) {
      art.controls.show = true;
    } else if (refreshAutoHide && !isDestroyed()) {
      // возвращаем штатный отсчет автоскрытия после показа обычной полосы прогресса
      art.controls.show = true;
      playerEl.dispatchEvent(new MouseEvent("mousemove", { bubbles: true }));
    }
  }

  // обновляет состояние кнопки Shazam (подсветка и подсказка при активном распознавании)
  function syncButtonState() {
    const btn = playerEl?.querySelector(`[data-control="${SHAZAM_CONTROL_NAME}"]`) || art.controls?.[SHAZAM_CONTROL_NAME];
    if (btn && btn.classList) {
      btn.classList.toggle("shazam-btn--active", recognizing);
    }
    if (art?.controls?.[SHAZAM_CONTROL_NAME]) {
      art.controls.update({
        name: SHAZAM_CONTROL_NAME,
        position: "right",
        index: 9,
        tooltip: recognizing ? t("component.player.shazam.btn_tooltip_cancel") : t("component.player.shazam.btn_tooltip"),
        html: SHAZAM_ICON_SVG,
        click() {
          void handleButtonClick();
        },
      });
      const updatedEl = art.controls[SHAZAM_CONTROL_NAME];
      if (updatedEl?.classList) {
        updatedEl.classList.toggle("shazam-btn--active", recognizing);
      }
    }
  }

  // рисует живую изгибающуюся аудио-волну (интерференция встречных гармоник + дышащая огибающая)
  // и вторую переплетенную нить, которая растворяется при выпрямлении в финальную линию
  function renderWave(colorMix, targetColor, opacity) {
    if (!waveSvg || !wavePath) return;
    const isFs = Boolean(art.fullscreen);
    const width = Math.max(60, Math.round(waveSvg.clientWidth || 320));
    const height = Math.max(24, Math.round(waveSvg.clientHeight || (isFs ? 32 : 26)));
    waveSvg.setAttribute("viewBox", `0 0 ${width} ${height}`);
    waveSvg.style.opacity = opacity.toFixed(3);

    if (waveGrad) {
      waveGrad.setAttribute("x2", String(width));
    }
    wavePath.setAttribute("stroke-width", isFs ? "3.4" : "2.8");
    if (waveEchoPath) {
      waveEchoPath.setAttribute("stroke-width", isFs ? "2.0" : "1.6");
    }

    const midY = height * 0.5;
    const tVal = phase;

    // длина базовой волны пропорциональна ширине с ограничениями -> одинаковая пластика в окне и fullscreen
    const baseLen = Math.max(68, Math.min(130, width / 9.5));
    const k1 = (Math.PI * 2) / baseLen;
    const k2 = (Math.PI * 2) / (baseLen * 1.47);
    const k3 = (Math.PI * 2) / (baseLen * 0.69);
    const kEnv1 = (Math.PI * 2) / (baseLen * 3.1);
    const kEnv2 = (Math.PI * 2) / (baseLen * 4.7);

    // если волна уже выпрямилась, рисуем идеально ровный отрезок без лишних вершин
    if (waveAmp < 0.08) {
      wavePath.setAttribute("d", `M 0 ${midY.toFixed(2)} L ${width} ${midY.toFixed(2)}`);
      if (waveEchoPath) {
        waveEchoPath.style.opacity = "0";
      }
    } else {
      let dMain = "";
      let dEcho = "";

      for (let x = 0; x <= width; x += WAVE_SAMPLE_STEP_PX) {
        const edge = Math.min(1, x / 28, (width - x) / 28);
        // мягкая огибающая: участки полосы плавно "дышат", усиливаясь и затихая как звук
        const env = 0.56 + 0.44 * Math.sin(x * kEnv1 - tVal * 1.25) * Math.cos(x * kEnv2 + tVal * 0.85);

        // встречные некратные гармоники заставляют кривую перегибаться и перетекать, а не ползти
        const yMainOffset =
          (Math.sin(x * k1 - tVal * 3.6) * 0.48 + Math.sin(x * k2 + tVal * 2.5 + 1.1) * 0.34 + Math.sin(x * k3 - tVal * 1.9 + 2.4) * 0.18) *
          env *
          waveAmp *
          edge;

        const yEchoOffset =
          (Math.sin(x * k1 * 0.88 + tVal * 2.9 + 0.7) * 0.5 +
            Math.sin(x * k2 * 1.18 - tVal * 3.1 + 2.1) * 0.32 +
            Math.sin(x * k3 * 0.92 + tVal * 1.7) * 0.18) *
          (1.12 - env * 0.45) *
          waveAmp *
          0.85 *
          edge;

        const ym = midY + yMainOffset;
        const ye = midY + yEchoOffset;
        const cmd = x === 0 ? "M" : "L";
        dMain += `${cmd} ${x} ${ym.toFixed(2)} `;
        dEcho += `${cmd} ${x} ${ye.toFixed(2)} `;
      }

      dMain += `L ${width} ${midY.toFixed(2)}`;
      dEcho += `L ${width} ${midY.toFixed(2)}`;

      wavePath.setAttribute("d", dMain);
      if (waveEchoPath) {
        waveEchoPath.setAttribute("d", dEcho);
        const echoAlpha = Math.max(0, (1 - colorMix) * 0.42);
        waveEchoPath.style.opacity = echoAlpha.toFixed(3);
      }
    }

    const paletteShift = phase * 0.22;
    for (let i = 0; i < waveStops.length; i += 1) {
      const baseRgb = samplePalette(paletteShift + i / (waveStops.length - 1));
      const finalRgb = colorMix > 0 ? mixRgb(baseRgb, targetColor, colorMix) : baseRgb;
      waveStops[i].setAttribute("stop-color", rgbStr(finalRgb));
    }
  }

  // рисует дышащие цветные пятна и расходящиеся мягкие лучи/пики за пределами плеера
  function renderGlow() {
    if (!glowCanvas || !glowCtx) return;

    // в полноэкранном режиме сияние скрываем и не тратим ресурсы на рендер
    if (art.fullscreen || glowAlpha <= 0.004) {
      if (!glowCanvas.hidden) {
        glowCanvas.hidden = true;
        glowCtx.clearRect(0, 0, GLOW_CANVAS_W, GLOW_CANVAS_H);
      }
      return;
    }

    if (glowCanvas.hidden) {
      glowCanvas.hidden = false;
    }

    const ctx = glowCtx;
    const w = GLOW_CANVAS_W;
    const h = GLOW_CANVAS_H;
    const cx = w * 0.5;
    const cy = h * 0.5;
    const paletteShift = phase * 0.22;

    ctx.globalCompositeOperation = "source-over";
    ctx.globalAlpha = 1;
    ctx.clearRect(0, 0, w, h);

    ctx.globalCompositeOperation = "lighter";
    ctx.globalAlpha = glowAlpha;

    // слой 1: плавающие цветные облака внутри и у кромок плеера
    for (const blob of GLOW_BLOBS) {
      const a = phase * blob.speed + blob.phase;
      const bx = cx + Math.cos(a) * w * blob.orbitX;
      const by = cy + Math.sin(a * 1.15) * h * blob.orbitY;
      const r = Math.max(w, h) * (blob.radius + Math.sin(phase * 1.1 + blob.phase) * 0.05);
      const rgb = samplePalette(paletteShift + blob.colorOffset);

      const g = ctx.createRadialGradient(bx, by, 0, bx, by, r);
      g.addColorStop(0, rgbStr(rgb, 0.72));
      g.addColorStop(0.55, rgbStr(rgb, 0.28));
      g.addColorStop(1, rgbStr(rgb, 0));

      ctx.fillStyle = g;
      ctx.beginPath();
      ctx.arc(bx, by, r, 0, Math.PI * 2);
      ctx.fill();
    }

    // слой 2: мягкие асинхронные пики/лучи, периодически выплывающие за верх/низ/лево/право
    for (const ray of GLOW_RAYS) {
      const wave1 = 0.5 + 0.5 * Math.sin(phase * ray.freq1 + ray.seed);
      const wave2 = 0.5 + 0.5 * Math.sin(phase * ray.freq2 + ray.seed * 1.7);
      const intensity = Math.pow(wave1 * wave2, 0.85);
      if (intensity < 0.08) continue;

      const drift = Math.sin(phase * 0.35 + ray.seed) * 0.26;
      const ang = ray.angle + drift;
      const reachX = w * (0.42 + intensity * 0.16);
      const reachY = h * (0.42 + intensity * 0.18);
      const tipX = cx + Math.cos(ang) * reachX;
      const tipY = cy + Math.sin(ang) * reachY;
      const rad = Math.max(w, h) * (0.19 + intensity * 0.14);

      const rgb = samplePalette(paletteShift + ray.colorOffset);
      const g = ctx.createRadialGradient(tipX, tipY, 0, tipX, tipY, rad);
      g.addColorStop(0, rgbStr(rgb, 0.78 * intensity));
      g.addColorStop(0.5, rgbStr(rgb, 0.34 * intensity));
      g.addColorStop(1, rgbStr(rgb, 0));

      ctx.fillStyle = g;
      ctx.beginPath();
      ctx.arc(tipX, tipY, rad, 0, Math.PI * 2);
      ctx.fill();
    }
  }

  // полностью останавливает rAF-цикл и возвращает ArtPlayer к штатному виду
  function stopVisualFxImmediately({ refreshAutoHide = false } = {}) {
    if (rafId !== null) {
      cancelAnimationFrame(rafId);
      rafId = null;
    }
    fxState = "idle";
    waveAmp = 0;
    glowAlpha = 0;
    playerEl?.classList.remove("pluck-shazam-wave-active");
    setControlsPinned(false, { refreshAutoHide });
    if (waveSvg) {
      waveSvg.hidden = true;
      waveSvg.style.opacity = "0";
    }
    if (glowCanvas && glowCtx) {
      glowCanvas.hidden = true;
      glowCtx.clearRect(0, 0, GLOW_CANVAS_W, GLOW_CANVAS_H);
    }
  }

  // общий цикл requestAnimationFrame, синхронизирующий волну и сияние по одной фазе и палитре
  function tick() {
    if (isDestroyed()) {
      stopVisualFxImmediately();
      return;
    }

    const now = performance.now();
    const dt = lastFrameAt > 0 ? Math.min(0.05, Math.max(0, (now - lastFrameAt) / 1000)) : 0.016;
    lastFrameAt = now;
    phase += dt;

    if (fxState === "recognizing") {
      const targetAmp = art.fullscreen ? WAVE_FS_AMP_PX : WAVE_WINDOW_AMP_PX;
      waveAmp = lerp(waveAmp, targetAmp, clamp01(dt * 7.5));
      const targetGlow = art.fullscreen ? 0 : 0.92;
      glowAlpha = lerp(glowAlpha, targetGlow, clamp01(dt * 3.8));

      renderWave(0, COLOR_SUCCESS, 1);
      renderGlow();
      rafId = requestAnimationFrame(tick);
      return;
    }

    if (fxState === "success" || fxState === "fail") {
      const elapsed = Math.max(0, now - resultStartAt);
      const settleK = easeOutCubic(elapsed / RESULT_SETTLE_MS);
      waveAmp = resultStartAmp * (1 - settleK);

      // сияние за плеером плавно затухает сразу после завершения распознавания
      glowAlpha = Math.max(0, glowAlpha - dt * 2.1);

      let opacity = 1;
      const fadeStart = RESULT_SETTLE_MS + RESULT_HOLD_MS;
      if (elapsed > fadeStart) {
        opacity = 1 - clamp01((elapsed - fadeStart) / RESULT_FADE_MS);
      }

      renderWave(settleK, resultTargetColor, opacity);
      renderGlow();

      if (elapsed >= fadeStart + RESULT_FADE_MS && glowAlpha <= 0.004) {
        stopVisualFxImmediately({ refreshAutoHide: true });
        return;
      }

      rafId = requestAnimationFrame(tick);
      return;
    }

    stopVisualFxImmediately();
  }

  // запускает визуальный режим recognizing в ArtPlayer (без VLC)
  function startRecognizingVisualFx() {
    ensureGlowCanvas();
    ensureWaveOverlay();
    fxState = "recognizing";
    lastFrameAt = performance.now();
    playerEl?.classList.add("pluck-shazam-wave-active");
    setControlsPinned(true);
    if (waveSvg) {
      waveSvg.hidden = false;
      waveSvg.style.opacity = "1";
    }
    if (rafId === null) {
      rafId = requestAnimationFrame(tick);
    }
  }

  // переводит визуал ArtPlayer в финальное состояние success (зеленый) или fail (красный)
  function finishVisualFx(kind) {
    if (fxState === "idle") return;
    fxState = kind === "success" ? "success" : "fail";
    resultTargetColor = kind === "success" ? COLOR_SUCCESS : COLOR_FAIL;
    resultStartAt = performance.now();
    resultStartAmp = waveAmp;
    if (rafId === null) {
      lastFrameAt = resultStartAt;
      rafId = requestAnimationFrame(tick);
    }
  }

  // показывает карточку успешного распознавания трека с кнопками открытия в Shazam и копирования
  function showMatchedNotification(track) {
    const desc = track.year ? `${track.artist} · ${track.year}` : track.artist;
    const actions = [];
    if (track.shazam_url) {
      actions.push({
        label: t("component.player.shazam.action_open"),
        primary: true,
        async onClick(handle) {
          try {
            await exitFullscreen?.();
            await invoke("open_external_url", { url: track.shazam_url });
            handle.dismiss();
          } catch (err) {
            notify(String(err));
          }
        },
      });
    }

    const copyBtnIndex = actions.length;
    actions.push({
      label: t("component.player.shazam.action_copy"),
      async onClick(handle) {
        const text = `${track.title} - ${track.artist}`;
        const ok = await copyText(text);
        if (ok) {
          handle.setAction(copyBtnIndex, { label: t("common.copied") });
        } else {
          notify(t("common.copy_failed"));
        }
      },
    });

    notify({
      id: SHAZAM_NOTIF_ID,
      title: track.title,
      description: desc,
      image: track.cover_url || "",
      imageAlt: track.title,
      urgency: "important",
      actions,
    });
  }

  // показывает статус провала, отмены или ошибки в том же id уведомления
  function showStatusNotification(message) {
    notify({
      id: SHAZAM_NOTIF_ID,
      message,
      urgency: "normal",
    });
  }

  // отменяет текущее распознавание (повторный клик по кнопке или кнопка "Отмена" в уведомлении)
  async function cancelActive({ silent = false } = {}) {
    if (!recognizing) return;
    const wasInVlc = activeInVlc;
    activeRunSeq += 1;
    recognizing = false;
    activeInVlc = false;
    syncButtonState();

    try {
      await invoke("shazam_cancel");
    } catch (_) {}

    if (silent) {
      stopVisualFxImmediately();
      if (wasInVlc) dismissNotification(SHAZAM_NOTIF_ID);
      return;
    }

    if (!wasInVlc) {
      finishVisualFx("fail");
    }
    showStatusNotification(t("component.player.shazam.status_cancelled"));
  }

  // запускает распознавание из активной VLC-сессии или встроенного ArtPlayer
  async function startRecognition() {
    if (isDestroyed()) return;

    const inVlc = Boolean(isVlcActive());
    let streamUrl = "";
    let headers = null;
    let startSec = 0;

    if (inVlc) {
      const vlcSessionId = getActiveVlcSessionId?.();
      if (vlcSessionId == null) {
        showStatusNotification(t("component.player.shazam.err_not_ready"));
        return;
      }
      try {
        // получаем актуальный URL, заголовки и живой таймкод из VLC и снимаем его с паузы
        const ctx = await invoke("vlc_prepare_shazam", { sessionId: vlcSessionId });
        if (isDestroyed()) return;
        streamUrl = ctx.stream_url || "";
        headers = ctx.headers || null;
        startSec = Number.isFinite(ctx.time) ? ctx.time : 0;
      } catch (err) {
        if (!isDestroyed()) {
          showStatusNotification(t("component.player.shazam.err_recognize", { err }));
        }
        return;
      }
    } else {
      if (!hasActiveStream() || videoEl.readyState < 1) {
        showStatusNotification(t("component.player.shazam.err_not_ready"));
        return;
      }
      streamUrl = getCurrentStreamUrl?.() || "";
      if (!streamUrl) {
        showStatusNotification(t("component.player.shazam.err_not_ready"));
        return;
      }
      // если ArtPlayer стоит на паузе, запускаем воспроизведение и захватываем вперед от текущей точки
      if (videoEl.paused) {
        videoEl.play().catch(() => {});
      }
      startSec = Number.isFinite(videoEl.currentTime) ? videoEl.currentTime : 0;
    }

    const seq = ++activeRunSeq;
    recognizing = true;
    activeInVlc = inVlc;
    syncButtonState();

    if (inVlc) {
      // в режиме VLC визуальные эффекты ArtPlayer не включаем - вся обратная связь в уведомлении
      notify({
        id: SHAZAM_NOTIF_ID,
        title: t("component.player.shazam.vlc_listening_title"),
        description: t("component.player.shazam.vlc_listening_desc"),
        urgency: "critical",
        actions: [
          {
            label: t("common.cancel"),
            onClick() {
              void cancelActive({ silent: false });
            },
          },
        ],
      });
    } else {
      startRecognizingVisualFx();
    }

    try {
      const res = await invoke("shazam_recognize", {
        streamUrl,
        headers,
        startSec,
      });

      if (isDestroyed() || seq !== activeRunSeq) return;

      recognizing = false;
      activeInVlc = false;
      syncButtonState();

      if (res?.status === "matched" && res.track) {
        if (!inVlc) finishVisualFx("success");
        showMatchedNotification(res.track);
        notifyShazamHistoryChanged(res.track);
      } else if (res?.status === "cancelled") {
        if (!inVlc) finishVisualFx("fail");
        showStatusNotification(t("component.player.shazam.status_cancelled"));
      } else {
        if (!inVlc) finishVisualFx("fail");
        showStatusNotification(t("component.player.shazam.status_no_match"));
      }
    } catch (err) {
      if (isDestroyed() || seq !== activeRunSeq) return;
      recognizing = false;
      activeInVlc = false;
      syncButtonState();
      if (!inVlc) finishVisualFx("fail");
      showStatusNotification(t("component.player.shazam.err_recognize", { err }));
    }
  }

  async function handleButtonClick() {
    if (recognizing) {
      await cancelActive({ silent: false });
    } else {
      await startRecognition();
    }
  }

  // обновляем статус внутри карточки VLC по этапам shazam:stage без мигания при обычном плеере
  const unsubStage = subscribe("shazam-stage", (payload) => {
    if (!recognizing || !activeInVlc || !payload) return;
    const attempt = payload.attempt || 1;
    const desc =
      payload.stage === "recognizing"
        ? t("component.player.shazam.vlc_stage_recognizing", { attempt })
        : t("component.player.shazam.vlc_stage_fetching", { attempt });
    notify({
      id: SHAZAM_NOTIF_ID,
      title: t("component.player.shazam.vlc_listening_title"),
      description: desc,
      urgency: "critical",
      actions: [
        {
          label: t("common.cancel"),
          onClick() {
            void cancelActive({ silent: false });
          },
        },
      ],
    });
  });

  // монтирует кнопку Shazam слева от кнопки "Сохранить кадр" (у stills.js index: 10)
  function mount() {
    if (!art?.controls) return;
    const option = {
      name: SHAZAM_CONTROL_NAME,
      position: "right",
      index: 9,
      tooltip: t("component.player.shazam.btn_tooltip"),
      html: SHAZAM_ICON_SVG,
      click() {
        void handleButtonClick();
      },
    };
    if (art.controls[SHAZAM_CONTROL_NAME]) {
      art.controls.update(option);
    } else {
      art.controls.add(option);
    }
  }

  // тихо отменяет активное распознавание и сбрасывает визуальные эффекты (при смене серии/источника/закрытии)
  function reset() {
    if (recognizing) {
      void cancelActive({ silent: true });
    } else {
      stopVisualFxImmediately();
    }
  }

  // полностью очищает ресурсы контроллера при уничтожении плеера
  function destroy() {
    reset();
    unsubStage();
    art.off?.("control", handleArtControlToggle);
    if (art?.controls?.[SHAZAM_CONTROL_NAME]) {
      art.controls.remove(SHAZAM_CONTROL_NAME);
    }
    waveSvg?.remove();
    waveSvg = null;
    waveGrad = null;
    wavePath = null;
    waveEchoPath = null;
    waveStops = [];
    glowCanvas?.remove();
    glowCanvas = null;
    glowCtx = null;
  }

  return { mount, reset, destroy };
}
