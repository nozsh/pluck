(() => {
  // usage:
  // <span id="app-ver">...</span>       - just text
  // <a id="app-ver-link">...</a>        - text with link on release
  // <a id="dl-win-x64">Windows x64</a>  - dynamic file by id
  // <a id="dl-linux-x64">Linux x64</a>  - dynamic file by id
  // <a id="dl-static">Static</a>        - static filename
  // {tag} or {version} in any text/attr - auto replaced across page

  const GITHUB_URL = "https://github.com";
  const REPO = "nozsh/pluck";

  // can be empty or commented out
  const ASSET = {
    // supports {tag} (raw tag, e.g. v14.1.0), {version} (no v, e.g. 14.1.0), {repoName} + vars
    template: "{name}-{tag}-{os}-{arch}.{ext}",
    vars: {
      name: "pluck",
    },
    tagPrefix: "v", // fallback tag prefix for jsdelivr if ungh fails

    // id -> filename string or object with vars (and optional "file" override)
    files: {
      "dl-win-x64": { os: "windows", arch: "x64", ext: "zip" },
      // "dl-win-arm": { os: "win", arch: "arm64", ext: "exe" },
      "dl-linux-x64": { os: "linux", arch: "x64", ext: "tar.gz" },
      // "dl-linux-deb": {
      //   file: "{name}_{version}_{arch}.{ext}",
      //   arch: "amd64",
      //   ext: "deb",
      // }, // different format example
      // "dl-static": "app-universal.apk", // static filename example
    },
  };

  const LINK_MODE = "latest"; // "latest" or "tag"
  const CACHE_TTL = 10 * 60 * 1000; // 10 minutes

  const STATUS_CLASS = {
    loading: "bp-status--warn",
    success: "bp-status--ok",
    error: "bp-status--err",
  };

  const TEXT = {
    loading: "Получение версии...",
    error: "Ошибка получения версии",
  };

  const assetCfg = typeof ASSET !== "undefined" && ASSET ? ASSET : {};
  const ALL_STATUS = Object.values(STATUS_CLASS);
  const baseUrl = GITHUB_URL.replace(/\/+$/, "");
  const cleanRepo = REPO.trim().replace(/^\/+|\/+$/g, "");
  const repoUrl = `${baseUrl}/${cleanRepo}`;
  const latestUrl = `${repoUrl}/releases/latest`;
  const CACHE_KEY = `release-cache:${cleanRepo}`;
  const baseVars = {
    repo: cleanRepo,
    repoName: cleanRepo.split("/")[1] || "",
    ...(assetCfg.vars || {}),
  };

  const stripV = (s) =>
    String(s)
      .trim()
      .replace(/^v(?=\d)/i, "");
  const hasVer = (tpl) => /\{(tag|version)\}/.test(tpl);
  const fill = (tpl, vars) =>
    String(tpl).replace(/\{(\w+)\}/g, (m, k) =>
      vars[k] !== undefined ? vars[k] : m,
    );

  function readCache() {
    try {
      const raw = localStorage.getItem(CACHE_KEY);
      if (!raw) return null;
      const { ts, data } = JSON.parse(raw);
      if (typeof ts !== "number" || !data?.version) return null;
      return { ts, data };
    } catch {
      return null;
    }
  }

  function writeCache(data) {
    try {
      localStorage.setItem(CACHE_KEY, JSON.stringify({ ts: Date.now(), data }));
    } catch {
      // storage unavailable or full, ignore
    }
  }

  function setStatus(element, status, text) {
    // remove only status classes, keep existing ones
    element.classList.remove(...ALL_STATUS);
    element.classList.add(STATUS_CLASS[status]);
    if (text !== undefined) element.textContent = text;
  }

  function setLink(element, url) {
    if (element.tagName !== "A") return;
    element.href = url;
    if (!element.hasAttribute("target")) {
      element.target = "_blank";
      element.rel = "noopener"; // noreferrer
    }
  }

  function resolveEntry(entry) {
    if (!entry) return null;
    const isStr = typeof entry === "string";
    const template = (
      isStr ? entry : (entry.file ?? assetCfg.template ?? "")
    ).trim();
    if (!template) return null;
    const vars = isStr ? baseVars : { ...baseVars, ...entry };
    return { template, vars, dynamic: hasVer(template) };
  }

  function walkDomVer(root, cb) {
    if (!root) return false;

    for (const el of [root, ...root.querySelectorAll("*")]) {
      if (el.matches("script, style")) continue;

      // check and update attrs (aria-label, title, etc.)
      for (const attr of el.attributes) {
        if (
          hasVer(attr.value) &&
          cb(attr.value, (v) => el.setAttribute(attr.name, v))
        ) {
          return true;
        }
      }

      // check and update text nodes at any depth, keep icons intact
      for (const node of el.childNodes) {
        if (
          node.nodeType === 3 &&
          hasVer(node.nodeValue) &&
          cb(node.nodeValue, (v) => (node.nodeValue = v))
        ) {
          return true;
        }
      }
    }

    return false;
  }

  async function fetchJson(url, timeoutMs, headers) {
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(), timeoutMs);
    try {
      const res = await fetch(url, { signal: controller.signal, headers });
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      return await res.json();
    } finally {
      clearTimeout(timer);
    }
  }

  async function fetchRelease(needExactTag) {
    const tagPrefix = assetCfg.tagPrefix ?? null;

    // cached result is usable only if it satisfies the exact tag requirement
    const cached = readCache();
    const usable = cached && (!needExactTag || cached.data.tag) ? cached : null;
    if (usable && Date.now() - usable.ts < CACHE_TTL) {
      return usable.data;
    }

    const sources = [
      {
        name: "GitHub API",
        exactTag: true,
        url: `https://api.github.com/repos/${cleanRepo}/releases/latest`,
        timeout: 1500,
        headers: { Accept: "application/vnd.github+json" },
        parse: (d) => {
          const tag = d?.tag_name?.trim();
          return tag ? { version: stripV(tag), tag } : null;
        },
      },
      {
        name: "jsDelivr",
        // jsdelivr strips leading "v", so exact tag needs tagPrefix
        exactTag: tagPrefix !== null,
        url: `https://data.jsdelivr.com/v1/packages/gh/${cleanRepo}/resolved`,
        timeout: 2500,
        parse: (d) => {
          if (!d?.version) return null;
          const version = stripV(d.version);
          return {
            version,
            tag: tagPrefix !== null ? `${tagPrefix}${version}` : null,
          };
        },
      },
      {
        name: "rss2json",
        exactTag: true,
        url: `https://api.rss2json.com/v1/api.json?rss_url=${encodeURIComponent(`${repoUrl}/releases.atom`)}`,
        timeout: 8000,
        parse: (d) => {
          if (d?.status !== "ok") return null;
          const item = d.items?.[0];
          if (!item) return null;
          const match = item.link?.match(/\/releases\/tag\/([^/?#]+)/);
          const tag = match ? decodeURIComponent(match[1]).trim() : null;
          const raw = tag || item.title?.trim();
          return raw ? { version: stripV(raw), tag } : null;
        },
      },
      {
        name: "ungh",
        exactTag: true,
        url: `https://ungh.cc/repos/${cleanRepo}/releases/latest`,
        timeout: 8000,
        parse: (d) => {
          const tag = d?.release?.tag?.trim();
          return tag ? { version: stripV(tag), tag } : null;
        },
      },
    ];

    for (const src of sources) {
      if (needExactTag && !src.exactTag) continue;
      try {
        const res = src.parse(
          await fetchJson(src.url, src.timeout, src.headers),
        );
        if (res?.version && (!needExactTag || res.tag)) {
          const result = {
            version: res.version,
            tag: res.tag,
            display:
              res.tag ||
              (/^\d/.test(res.version) ? `v${res.version}` : res.version),
          };
          writeCache(result);
          return result;
        }
      } catch (err) {
        console.warn(`[release] ${src.name} failed:`, err.message);
      }
    }

    // all sources failed: better stale data than an error
    return usable ? usable.data : null;
  }

  async function init() {
    const elVer = document.getElementById("app-ver");
    const elLink = document.getElementById("app-ver-link");
    const verElements = [elVer, elLink].filter(Boolean);

    if (elLink) setLink(elLink, latestUrl);

    // collect download links present on page
    const downloads = Object.entries(assetCfg.files || {})
      .map(([id, entry]) => {
        const el = document.getElementById(id);
        const cfg = el ? resolveEntry(entry) : null;
        return cfg ? { el, ...cfg } : null;
      })
      .filter(Boolean);

    const dynamicDownloads = [];

    downloads.forEach((d) => {
      if (d.dynamic) {
        setLink(d.el, latestUrl);
        dynamicDownloads.push(d);
      } else {
        const file = encodeURIComponent(fill(d.template, d.vars));
        setLink(d.el, `${latestUrl}/download/${file}`);
      }
    });

    const hasDomPlaceholders = walkDomVer(document.body, () => true);

    // skip network if nothing needs version
    if (
      !verElements.length &&
      !dynamicDownloads.length &&
      !hasDomPlaceholders
    ) {
      return;
    }

    verElements.forEach((el) => setStatus(el, "loading", TEXT.loading));

    const needExactTag = Boolean(
      dynamicDownloads.length || (elLink && LINK_MODE === "tag"),
    );
    const release = await fetchRelease(needExactTag);

    if (!release) {
      verElements.forEach((el) => setStatus(el, "error", TEXT.error));
      return;
    }

    verElements.forEach((el) => setStatus(el, "success", release.display));

    if (elLink && LINK_MODE === "tag" && release.tag) {
      setLink(
        elLink,
        `${repoUrl}/releases/tag/${encodeURIComponent(release.tag)}`,
      );
    }

    dynamicDownloads.forEach((d) => {
      const vars = { ...d.vars, ...release };
      const file = encodeURIComponent(fill(d.template, vars));
      setLink(
        d.el,
        `${repoUrl}/releases/download/${encodeURIComponent(release.tag)}/${file}`,
      );
    });

    // replace {tag} and {version} in text and attrs across page
    if (hasDomPlaceholders) {
      const verVars = {
        tag: release.tag || release.display,
        version: release.version,
      };
      walkDomVer(document.body, (val, set) => {
        set(fill(val, verVars));
      });
    }
  }

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", init);
  } else {
    init();
  }
})();
