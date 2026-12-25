// страница обновлений: рантаймы .NET и Lampac (update_*, downgrade_*), самообновление Pluck (update_app),
// управление сервером (start_lampac, stop_lampac), проверка обновлений, вывод логов и ссылки футера (open_license)
import { store, subscribe, invoke, appendLog, clearLogs, clearProgress, refreshStatus, runCheckUpdates } from "../store.js";
import { t, tp } from "../i18n.js";
import { notify } from "../components/notifications.js";

// ширина ascii-прогрессбара и кадры спиннера для консоли
const BAR_WIDTH = 28;
const SPINNER = ["|", "/", "-", "\\"];

// переводит байты в B/KB/MB для строки загрузки
function fmtBytes(bytes) {
  if (bytes < 1024) return t("page.update.units.b", { value: bytes });
  const kb = bytes / 1024;
  if (kb < 1024) return t("page.update.units.kb", { value: kb.toFixed(1) });
  return t("page.update.units.mb", { value: (kb / 1024).toFixed(1) });
}

// рисует ascii-прогресс из символов "=" и "."
function renderBar(ratio) {
  const clamped = Math.max(0, Math.min(1, ratio));
  const filled = Math.round(clamped * BAR_WIDTH);
  if (filled >= BAR_WIDTH) return "=".repeat(BAR_WIDTH);
  if (filled === 0) return ".".repeat(BAR_WIDTH);
  return "=".repeat(filled - 1) + ">" + ".".repeat(BAR_WIDTH - filled);
}

// форматирует список установленных версий и лимит хранения
function fmtStored(list, max) {
  const count = list ? list.length : 0;
  return tp("page.update.stored", count, {
    max,
    list: count ? list.join(", ") : "",
  });
}

// обновляет статусный бейдж элемента
function setBadge(node, status, text) {
  node.dataset.status = status;
  node.textContent = text;
}

// отражает результат check_updates на бейдже и строке последней версии
function applyCheckResult(badgeEl, latestEl, info) {
  if (info.error) {
    latestEl.textContent = t("common.error");
    setBadge(badgeEl, "error", t("page.update.badge.error"));
    return;
  }
  latestEl.textContent = info.latest ?? t("common.dash");
  if (!info.current) {
    setBadge(badgeEl, "missing", t("page.update.badge.missing"));
  } else if (info.has_update) {
    setBadge(badgeEl, "outdated", t("page.update.badge.outdated"));
  } else {
    setBadge(badgeEl, "ok", t("page.update.badge.ok"));
  }
}

// монтирует страницу, восстанавливает буферы store и отписывается при уходе
export function mount(root) {
  const q = (sel) => root.querySelector(sel);
  const el = {
    dotnetBadge: q("#dotnet-badge"),
    dotnetCurrent: q("#dotnet-current"),
    dotnetLatest: q("#dotnet-latest"),
    dotnetPrevious: q("#dotnet-previous"),
    dotnetInstalled: q("#dotnet-installed"),
    lampacBadge: q("#lampac-badge"),
    lampacCurrent: q("#lampac-current"),
    lampacLatest: q("#lampac-latest"),
    lampacPrevious: q("#lampac-previous"),
    lampacInstalled: q("#lampac-installed"),
    appBadge: q("#app-badge"),
    appCurrent: q("#app-current"),
    appLatest: q("#app-latest"),
    btnCheck: q("#btn-check"),
    btnStart: q("#btn-start"),
    btnStop: q("#btn-stop"),
    btnDotnetUpdate: q("#btn-dotnet-update"),
    btnDotnetDowngrade: q("#btn-dotnet-downgrade"),
    btnLampacUpdate: q("#btn-lampac-update"),
    btnLampacDowngrade: q("#btn-lampac-downgrade"),
    btnAppUpdate: q("#btn-app-update"),
    btnClearLog: q("#btn-clear-log"),
    console: q("#console"),
    ttyProgress: q("#tty-progress"),
    log: q("#log"),
    linkRepo: q("#link-app-repo"),
    linkLicense: q("#link-app-license"),
  };

  let spinnerFrame = 0;

  // обновляет версии компонентов, кнопки запуска/остановки сервера и доступность отката
  function renderStatus(s) {
    if (!s) return;
    const phase = s.server_phase;
    el.btnStart.disabled = phase !== "stopped";
    el.btnStop.disabled = phase === "stopped";

    const none = t("common.none");

    el.dotnetCurrent.textContent = s.dotnet.current ?? none;
    el.dotnetPrevious.textContent = s.dotnet.previous ?? none;
    el.dotnetInstalled.textContent = fmtStored(s.dotnet.installed, s.max_versions);
    el.btnDotnetDowngrade.disabled = !s.dotnet.previous;

    el.lampacCurrent.textContent = s.lampac.current ?? none;
    el.lampacPrevious.textContent = s.lampac.previous ?? none;
    el.lampacInstalled.textContent = fmtStored(s.lampac.installed, s.max_versions);
    el.btnLampacDowngrade.disabled = !s.lampac.previous;

    el.appCurrent.textContent = s.app_version ?? t("common.dash");

    if (el.linkRepo && s.app_repository) {
      el.linkRepo.setAttribute("href", s.app_repository);
    }
  }

  // применяет отчет check_updates к карточкам .NET, Lampac и Pluck
  function renderCheck(report) {
    if (!report) return;
    applyCheckResult(el.dotnetBadge, el.dotnetLatest, report.dotnet);
    applyCheckResult(el.lampacBadge, el.lampacLatest, report.lampac);
    if (report.app) {
      applyCheckResult(el.appBadge, el.appLatest, report.app);
    }
  }

  // рисует этапы checking/downloading/extracting/installing из события runtime-progress
  function renderProgress(ev) {
    if (!ev || ev.stage === "done") {
      el.ttyProgress.hidden = true;
      el.ttyProgress.textContent = "";
      return;
    }

    const label = (ev.version ? `${ev.component} ${ev.version}` : ev.component).padEnd(18);
    spinnerFrame = (spinnerFrame + 1) % SPINNER.length;
    el.ttyProgress.hidden = false;

    if (ev.stage === "checking") {
      el.ttyProgress.textContent = t("page.update.progress.checking", {
        label,
        spinner: SPINNER[spinnerFrame],
      });
    } else if (ev.stage === "downloading") {
      const speed = t("page.update.units.speed", {
        value: fmtBytes(ev.speed_bps),
      }).padStart(10);
      if (ev.total && ev.total > 0) {
        const ratio = ev.downloaded / ev.total;
        const pct = `${(ratio * 100).toFixed(1)}%`.padStart(6);
        el.ttyProgress.textContent = t("page.update.progress.downloading_known", {
          label,
          bar: renderBar(ratio),
          pct,
          downloaded: fmtBytes(ev.downloaded),
          total: fmtBytes(ev.total),
          speed,
        });
      } else {
        el.ttyProgress.textContent = t("page.update.progress.downloading_unknown", {
          label,
          spinner: SPINNER[spinnerFrame],
          downloaded: fmtBytes(ev.downloaded),
          speed,
        });
      }
    } else if (ev.stage === "extracting") {
      el.ttyProgress.textContent = t("page.update.progress.extracting", {
        label,
        bar: "=".repeat(BAR_WIDTH),
      });
    } else if (ev.stage === "installing") {
      el.ttyProgress.textContent = t("page.update.progress.installing", {
        label,
        bar: "=".repeat(BAR_WIDTH),
      });
    }

    el.console.scrollTop = el.console.scrollHeight;
  }

  // восстанавливаем накопленный буфер логов и текущие статусы при возврате на страницу
  el.log.textContent = store.logs.length ? `${store.logs.join("\n")}\n` : "";
  el.console.scrollTop = el.console.scrollHeight;
  renderStatus(store.status);
  renderCheck(store.lastCheck);
  renderProgress(store.progress);

  // подписки на события store обновляют статус, прогресс и лог без перезагрузки страницы
  const unsubs = [
    subscribe("status", renderStatus),
    subscribe("check", renderCheck),
    subscribe("checking", () => {
      const label = t("page.update.badge.checking");
      setBadge(el.dotnetBadge, "busy", label);
      setBadge(el.lampacBadge, "busy", label);
      setBadge(el.appBadge, "busy", label);
    }),
    subscribe("progress", renderProgress),
    subscribe("log", (entry) => {
      el.log.textContent += `${entry}\n`;
      el.console.scrollTop = el.console.scrollHeight;
    }),
    subscribe("logs-cleared", () => {
      el.log.textContent = "";
    }),
  ];

  // выполняет Tauri-команду обновления, пишет результат в лог и обновляет статус после завершения
  async function runAction(tag, cmd, startMsgKey) {
    appendLog(`[${tag}] ${t(startMsgKey)}`);
    try {
      appendLog(`[${tag}] ${await invoke(cmd)}`);
    } catch (err) {
      clearProgress();
      appendLog(t("page.update.log.action_error", { tag, err }));
    }
    await refreshStatus();
  }

  el.btnCheck.addEventListener("click", () => runCheckUpdates());
  el.btnDotnetUpdate.addEventListener("click", () => runAction("dotnet", "update_dotnet", "page.update.log.starting_update"));
  el.btnDotnetDowngrade.addEventListener("click", () => runAction("dotnet", "downgrade_dotnet", "page.update.log.starting_downgrade"));
  el.btnLampacUpdate.addEventListener("click", () => runAction("lampac", "update_lampac", "page.update.log.starting_update"));
  el.btnLampacDowngrade.addEventListener("click", () => runAction("lampac", "downgrade_lampac", "page.update.log.starting_downgrade"));
  // блокируем кнопку на время самообновления, чтобы не запустить процесс дважды
  el.btnAppUpdate.addEventListener("click", async () => {
    el.btnAppUpdate.disabled = true;
    try {
      await runAction("pluck", "update_app", "page.update.log.starting_update");
    } finally {
      el.btnAppUpdate.disabled = false;
    }
  });
  el.btnStart.addEventListener("click", () => runAction("server", "start_lampac", "page.update.log.server_starting"));
  el.btnStop.addEventListener("click", () => runAction("server", "stop_lampac", "page.update.log.server_stopping"));
  el.btnClearLog.addEventListener("click", () => clearLogs());

  // открывает вшитый файл LICENSE во внешнем текстовом редакторе через Rust (external.rs)
  if (el.linkLicense) {
    const openLicense = (e) => {
      e.preventDefault();
      invoke("open_license").catch((err) => {
        notify(String(err));
      });
    };
    el.linkLicense.addEventListener("click", openLicense);
    el.linkLicense.addEventListener("auxclick", (e) => {
      if (e.button === 1) openLicense(e);
    });
  }

  // подтягиваем свежий статус при каждом входе на страницу
  refreshStatus();

  return () => {
    for (const unsub of unsubs) unsub();
  };
}
