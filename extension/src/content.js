(() => {
  const api = globalThis.browser ?? chrome;
  const MIN_SIDE = 64;
  const SMALL_SIDE = 96;
  const AVATAR = /avatar|profile[-_ ]?(?:photo|pic(?:ture)?|image)/i;
  const DARK = 0.35;
  const CONTRAST = 0.25;
  const LOAD_TIMEOUT = 5000;
  const FETCH_TIMEOUT = 10000;
  const REPLY_TIMEOUT = 15000;
  const MAX_REDOS = 5;
  const MAX_BYTES = 16 * 1024 * 1024;
  const CACHE_CHARS = 32 * 1024 * 1024;
  const SELECTOR = 'img, [style*="background-image"]';

  const records = new WeakMap();
  const results = new Map();
  const fetched = new Set();
  const waiting = new Map();
  let cached = 0;
  let devMode = false;
  let strength;
  let blocked = false;
  let io;

  api.runtime.onMessage.addListener((msg, _sender, reply) => {
    if (msg?.type !== "status") return;
    let dimmed = 0;
    let unchanged = 0;
    for (const el of document.querySelectorAll("[data-md]")) {
      const record = records.get(el);
      if (!record) continue;
      if (record.applied && !record.original) dimmed++;
      else unchanged++;
    }
    reply({ host: location.hostname, dimmed, unchanged });
  });

  if (!(document instanceof HTMLDocument)) off();
  else
    api.storage.local.get({ enabled: true, selectedOnly: false, selected: [], disabled: [], devMode: false, strength: "balanced" }).then(
      (s) => {
        if (!s.enabled || (s.selectedOnly ? !s.selected.includes(location.hostname) : s.disabled.includes(location.hostname))) return off();
        strength = s.strength;
        devMode = s.devMode === true;
        try {
          start();
        } catch {
          off();
        }
      },
      off,
    );

  function off() {
    const keep = () => {
      const root = document.documentElement;
      if (root && !root.hasAttribute("data-md-off")) root.setAttribute("data-md-off", "");
    };
    keep();
    new MutationObserver(keep).observe(document, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ["data-md-off"],
    });
  }

  function record(el) {
    let r = records.get(el);
    if (!r) {
      r = {
        gen: 0,
        busy: false,
        redos: 0,
        given: false,
        sig: null,
        src: null,
        page: null,
        applied: null,
        width: 0,
        token: null,
        css: null,
        value: null,
        original: false,
      };
      records.set(el, r);
    }
    return r;
  }

  function start() {
    new PerformanceObserver((list) => {
      for (const e of list.getEntries()) {
        if (e.duration === 0) continue;
        fetched.add(e.name);
        for (const resolve of [...(waiting.get(e.name) ?? [])]) resolve(true);
      }
    }).observe({ type: "resource", buffered: true });
    document.addEventListener(
      "securitypolicyviolation",
      (e) => {
        if (e.blockedURI === "data" || e.blockedURI.startsWith("data:")) giveUp();
      },
      true,
    );
    addEventListener("pageshow", (e) => {
      if (!e.persisted) return;
      for (const [k, entry] of results) if (!entry.chars) results.delete(k);
      for (const el of document.querySelectorAll(SELECTOR)) {
        const r = records.get(el);
        if (r?.busy) redo(el, r);
      }
    });
    io = new IntersectionObserver(
      (entries) => {
        for (const e of entries) {
          if (!e.isIntersecting) continue;
          io.unobserve(e.target);
          handle(e.target, record(e.target).gen);
        }
      },
      { rootMargin: "1500px" },
    );
    new MutationObserver((list) => {
      for (const m of list) {
        if (m.type === "childList") {
          for (const n of m.addedNodes) if (n.nodeType === 1) scan(n);
        } else if (m.attributeName === "data-md") restored(m.target);
        else if (m.attributeName === "class" || m.attributeName.startsWith("data-")) {
          if (m.attributeName !== "class" || isPageRoot(m.target)) themeChanged();
        } else if (m.target.localName === "source") {
          const img = m.target.parentElement?.querySelector("img");
          if (img) changed(img, "srcset");
        } else {
          if (m.attributeName === "style" && isPageRoot(m.target)) themeChanged();
          changed(m.target, m.attributeName);
        }
      }
    }).observe(document, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ["src", "srcset", "style", "data-md", "class", "data-theme", "data-color-mode", "data-color-scheme"],
    });
    matchMedia("(prefers-color-scheme: dark)").addEventListener("change", themeChanged);
    document.addEventListener("transitionend", (e) => {
      if (isPageRoot(e.target) && ["color", "background-color"].includes(e.propertyName)) themeChanged();
    });
    addEventListener("resize", resize);
    debug();
    scan(document.documentElement);
  }

  function isPageRoot(el) {
    return el === document.body || el === document.documentElement;
  }

  let themeTimer;
  function themeChanged() {
    clearTimeout(themeTimer);
    themeTimer = setTimeout(() => {
      if (blocked) return;
      for (const el of document.querySelectorAll(SELECTOR)) {
        const r = records.get(el);
        if (!r || r.given || r.page === null || r.original) continue;
        const page = pageOf(el);
        if (pageKey(page) === r.page) continue;
        if (page) redo(el, r, false);
        else {
          r.gen++;
          r.page = pageKey(null);
          if (r.applied) unapply(el, r);
          mark(el, "skip");
        }
      }
    }, 150);
  }

  let resizeFrame = 0;
  function resize() {
    if (resizeFrame) return;
    resizeFrame = requestAnimationFrame(() => {
      resizeFrame = 0;
      for (const el of document.querySelectorAll('img[data-md="done"]')) {
        const r = records.get(el);
        if (r?.applied) paint(el, r);
      }
    });
  }

  function giveUp() {
    if (blocked) return;
    blocked = true;
    for (const el of document.querySelectorAll("[data-md]")) {
      const r = records.get(el);
      if (r?.applied) unapply(el, r);
      el.setAttribute("data-md", "skip");
    }
  }

  function scan(node) {
    if (node.matches(SELECTOR)) track(node);
    for (const el of node.querySelectorAll(SELECTOR)) track(el);
  }

  function track(el) {
    const r = record(el);
    if (el.hasAttribute("data-md") || r.busy) return;
    if (el.localName !== "img") {
      r.src = background(el)?.url ?? null;
      if (!r.src) return mark(el, "skip");
    }
    r.busy = true;
    io.observe(el);
  }

  function changed(el, attribute) {
    const r = record(el);
    if (r.given) return;
    if (el.localName === "img") {
      if (attribute === "style") {
        if (r.applied && el.style.getPropertyValue("content") !== r.value && !overCap(el, r)) paint(el, r);
        return;
      }
      if (r.sig !== null && signature(el) === r.sig) return;
    } else {
      const url = background(el)?.url ?? null;
      if (url === null && r.src === null && r.applied === null) {
        if (el.matches(SELECTOR) && !el.hasAttribute("data-md")) mark(el, "skip");
        return;
      }
      if (r.applied !== null && url === (r.original ? r.src : r.applied)) return;
      if (url !== null && url === r.src) {
        if (r.applied !== null && !overCap(el, r)) paint(el, r);
        return;
      }
    }
    redo(el, r, true);
  }

  function restored(el) {
    if (el.hasAttribute("data-md")) return;
    const r = record(el);
    if (r.given) return;
    if (r.busy || overCap(el, r)) return;
    if (r.applied !== null) el.setAttribute("data-md", "done");
    else if (el.matches(SELECTOR)) track(el);
  }

  function overCap(el, r) {
    if (++r.redos <= MAX_REDOS) return false;
    r.given = true;
    r.gen++;
    r.busy = false;
    if (r.applied !== null) unapply(el, r);
    if (el.hasAttribute("data-md")) el.setAttribute("data-md", "skip");
    else el.style.setProperty("opacity", "1", "important");
    return true;
  }

  function redo(el, r, bySite) {
    if (bySite && overCap(el, r)) return;
    const keep = !bySite && r.applied !== null && pageOf(el) !== null;
    if (r.applied !== null && !keep) unapply(el, r);
    r.gen++;
    r.sig = null;
    r.page = null;
    r.busy = true;
    if (!keep) {
      r.src = el.localName === "img" ? null : (background(el)?.url ?? null);
      el.removeAttribute("data-md");
    }
    io.unobserve(el);
    io.observe(el);
  }

  function mark(el, state) {
    const r = record(el);
    r.busy = false;
    if (state === "done") r.redos = 0;
    el.setAttribute("data-md", state);
  }

  function signature(img) {
    const sources = img.parentElement?.localName === "picture" ? img.parentElement.querySelectorAll("source") : [];
    return [img.getAttribute("src"), img.getAttribute("srcset"), ...[...sources].map((s) => s.getAttribute("srcset"))].join(
      "\n",
    );
  }

  function paint(el, r) {
    if (el.localName === "img") {
      if (r.original) {
        el.style.removeProperty("content");
        r.css = null;
        r.value = "";
        return;
      }
      if (!el.naturalWidth) return;
      const value = `image-set(url("${r.applied}") ${r.width / el.naturalWidth}x)`;
      if (value === r.css && el.style.getPropertyValue("content") === r.value) return;
      el.style.setProperty("content", value, "important");
      r.css = value;
      r.value = el.style.getPropertyValue("content");
    } else {
      const layer = background(el);
      if (layer && layer.url !== (r.original ? r.src : r.applied))
        el.style.backgroundImage = el.style.backgroundImage.replace(layer.token, () =>
          r.original ? r.token : `url("${r.applied}")`,
        );
    }
  }

  function unapply(el, r) {
    r.file = null;
    const applied = r.applied;
    r.applied = null;
    r.css = null;
    r.value = null;
    r.original = false;
    if (el.localName === "img") el.style.removeProperty("content");
    else {
      const layer = background(el);
      if (layer?.url === applied) el.style.backgroundImage = el.style.backgroundImage.replace(layer.token, () => r.token);
    }
  }

  function toggle(el) {
    const r = records.get(el);
    if (!r?.applied || el.getAttribute("data-md") !== "done") return;
    r.original = !r.original;
    if (!r.original && pageKey(pageOf(el)) !== r.page) return redo(el, r, false);
    paint(el, r);
  }

  async function originalPng(file) {
    const bitmap = await createImageBitmap(file);
    const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
    canvas.getContext("2d").drawImage(bitmap, 0, 0);
    bitmap.close();
    return canvas.convertToBlob({ type: "image/png" });
  }

  async function report(el, button) {
    const file = records.get(el)?.file;
    if (!devMode || !file || button.disabled) return;
    button.disabled = true;
    try {
      if ((await api.storage.local.get("devMode")).devMode !== true) {
        button.style.display = "none";
        devMode = false;
        return;
      }
      await navigator.clipboard.write([new ClipboardItem({ "image/png": originalPng(file) })]);
      const opened = await api.runtime.sendMessage({ type: "report" }).catch(() => false);
      button.textContent = opened ? "Paste in GitHub" : "Draft failed";
    } catch {
      button.textContent = "Copy failed";
    } finally {
      button.disabled = false;
    }
  }

  function debug() {
    let host = null;
    let button = null;
    let reportButton = null;
    let target = null;
    let x = -1;
    let y = -1;
    let frame = 0;
    const place = () => {
      if (!target) {
        if (button) button.style.display = "none";
        if (reportButton) reportButton.style.display = "none";
        return;
      }
      if (!host) {
        host = document.createElement("midnight-dimsum");
        const root = host.attachShadow({ mode: "closed" });
        const sheet = new CSSStyleSheet();
        sheet.replaceSync(`
          :host { all: initial !important; position: fixed !important; top: 0 !important; left: 0 !important; width: 0 !important; height: 0 !important; z-index: 2147483647 !important; }
          button { all: initial; position: absolute; transform: translateX(-100%); padding: 2px 6px; border: 1px solid #fff8; border-radius: 4px; background: #000c; color: #fff; font: 12px/16px system-ui, sans-serif; cursor: pointer; white-space: nowrap; }
        `);
        root.adoptedStyleSheets = [sheet];
        button = document.createElement("button");
        root.append(button);
        if (devMode) {
          reportButton = document.createElement("button");
          reportButton.title = "Copy the original image and open a GitHub issue draft";
          root.append(reportButton);
        }
      }
      if (!host.isConnected) document.documentElement.append(host);
      const original = records.get(target).original;
      const b = target.getBoundingClientRect();
      button.textContent = original ? "original" : "dimmed";
      button.title = original ? "Show the dimmed image" : "Show the original image";
      if (devMode) button.title += `\n${records.get(target).diagnostics}`;
      button.style.left = `${b.right - 6}px`;
      button.style.top = `${b.top + 6}px`;
      button.style.display = "block";
      if (reportButton && devMode) {
        reportButton.textContent = "Report";
        reportButton.style.left = button.style.left;
        reportButton.style.top = `${b.top + 32}px`;
        reportButton.style.display = records.get(target).file ? "block" : "none";
      }
    };
    const hover = () => {
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        target =
          document
            .elementsFromPoint(x, y)
            .find(
              (el) => el.getAttribute("data-md") === "done" && records.get(el)?.applied && getComputedStyle(el).opacity !== "0",
            ) ?? null;
        place();
      });
    };
    addEventListener(
      "pointermove",
      (e) => {
        x = e.clientX;
        y = e.clientY;
        hover();
      },
      { capture: true, passive: true },
    );
    addEventListener("scroll", hover, { capture: true, passive: true });
    for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click", "dblclick", "auxclick"])
      addEventListener(
        type,
        (e) => {
          if (!host || e.target !== host) return;
          e.preventDefault();
          e.stopImmediatePropagation();
          if (type !== "click" || !target) return;
          if (reportButton && reportButton.getRootNode().elementFromPoint(e.clientX, e.clientY) === reportButton) {
            if (e.isTrusted) report(target, reportButton);
            return;
          }
          toggle(target);
          place();
        },
        true,
      );
  }

  function smallOrAvatar(el) {
    const { width, height } = el.getBoundingClientRect();
    if (Math.min(width, height) <= SMALL_SIDE) return true;
    for (const node of [el, el.parentElement]) {
      if (!node) continue;
      for (const attr of ["class", "id", "data-testid", "aria-label", "alt"]) {
        if (AVATAR.test(node.getAttribute(attr) ?? "")) return true;
      }
    }
    return false;
  }

  async function handle(el, gen) {
    const r = record(el);
    let state = "skip";
    try {
      if (blocked || el.isContentEditable || document.designMode === "on") return;
      const isImg = el.localName === "img";
      if (isImg) r.sig = signature(el);
      if (!pageOf(el)) {
        r.page = pageKey(null);
        return;
      }
      let src;
      let layer = null;
      if (isImg) src = await loaded(el);
      else {
        layer = background(el);
        if (layer && r.applied !== null && layer.url === r.applied) layer = { token: r.token, url: r.src };
        src = layer?.url;
      }
      if (r.gen !== gen) return;
      r.src = src ?? null;
      if (!src || !/^https?:/.test(src)) return;
      if (smallOrAvatar(el)) return;
      if (!isImg && (!(await pageFetched(el, src)) || r.gen !== gen)) return;
      if (isImg && Math.min(el.naturalWidth, el.naturalHeight) < MIN_SIDE) return;
      if (isImg && el.parentElement?.localName === "picture" && el.parentElement.querySelector("source[media]")) return;
      const page = pageOf(el);
      r.page = pageKey(page);
      if (!page) return;
      const size = isImg ? { width: el.naturalWidth, height: el.naturalHeight, exact: !hasCandidates(el) } : null;
      const res = await result(src, page, size);
      if (r.gen !== gen || !res || blocked) return;
      if (!isImg && res.scaled && /auto/.test(getComputedStyle(el).backgroundSize)) return;
      const img = new Image();
      img.src = res.url;
      await img.decode();
      if (r.gen !== gen || blocked) return;
      if (pageKey(pageOf(el)) !== r.page) return redo(el, r, false);
      r.applied = res.url;
      r.file = res.file;
      if (devMode) r.diagnostics = `Background ${page.bg} · Text ${page.text} · ${res.ms.toFixed(1)} ms`;
      if (isImg) r.width = res.width;
      else r.token = layer.token;
      paint(el, r);
      state = "done";
    } catch {
      state = "skip";
    } finally {
      if (r.gen === gen) {
        if (state !== "done" && r.applied !== null) unapply(el, r);
        mark(el, blocked ? "skip" : state);
      }
    }
  }

  function hasCandidates(img) {
    return img.hasAttribute("srcset") || img.parentElement?.localName === "picture";
  }

  function wait(el, ready, register) {
    return new Promise((resolve) => {
      let timer;
      let unregister;
      const done = (ok) => {
        clearTimeout(timer);
        unregister?.();
        resolve(ok);
      };
      const check = () => {
        timer = setTimeout(() => (!el.isConnected || onScreen(el) ? done(false) : check()), LOAD_TIMEOUT);
      };
      unregister = register(done);
      if (ready()) done(true);
      else check();
    });
  }

  function loaded(img) {
    const src = () => (img.naturalWidth ? img.currentSrc || img.src : null);
    if (img.complete) return Promise.resolve(src());
    return wait(
      img,
      () => false,
      (done) => {
        const finish = () => {
          img.removeEventListener("load", finish);
          img.removeEventListener("error", finish);
          done(true);
        };
        img.addEventListener("load", finish);
        img.addEventListener("error", finish);
        return () => {
          img.removeEventListener("load", finish);
          img.removeEventListener("error", finish);
        };
      },
    ).then(src);
  }

  function pageFetched(el, url) {
    return wait(
      el,
      () => fetched.has(url),
      (done) => {
        if (!waiting.has(url)) waiting.set(url, new Set());
        waiting.get(url).add(done);
        return () => {
          waiting.get(url)?.delete(done);
          if (waiting.get(url)?.size === 0) waiting.delete(url);
        };
      },
    );
  }

  function onScreen(el) {
    const b = el.getBoundingClientRect();
    return b.bottom > 0 && b.right > 0 && b.top < innerHeight && b.left < innerWidth;
  }

  function background(el) {
    const layers = [...el.style.backgroundImage.matchAll(/url\(\s*(["']?)(.*?)\1\s*\)/g)];
    if (layers.length !== 1) return null;
    const [token, , raw] = layers[0];
    if (raw.startsWith("data:")) return { token, url: raw };
    try {
      return { token, url: new URL(raw, document.baseURI).href };
    } catch {
      return null;
    }
  }

  const ctx = document.createElement("canvas").getContext("2d", { willReadFrequently: true });

  function rgba(css) {
    ctx.clearRect(0, 0, 1, 1);
    ctx.fillStyle = "#0000";
    ctx.fillStyle = css;
    ctx.fillRect(0, 0, 1, 1);
    return ctx.getImageData(0, 0, 1, 1).data;
  }

  function over(c, under) {
    const a = c[3] / 255;
    return [0, 1, 2].map((i) => c[i] * a + under[i] * (1 - a));
  }

  const luma = (c) => (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]) / 255;
  const hex = (c) => `#${c.map((v) => Math.round(v).toString(16).padStart(2, "0")).join("")}`;

  function pageOf(el) {
    const layers = [];
    for (let e = el; e; e = e.parentElement) {
      const c = rgba(getComputedStyle(e).backgroundColor);
      if (c[3] === 0) continue;
      layers.push(c);
      if (c[3] === 255) break;
    }
    if (!layers.length) return null;
    let bg = layers.at(-1)[3] === 255 ? [...layers.pop()].slice(0, 3) : [255, 255, 255];
    for (const c of layers.reverse()) bg = over(c, bg);
    bg = bg.map(Math.round);
    const brightness = luma(bg);
    if (brightness > DARK) return null;
    const link = el.closest("a[href]");
    for (let e = link?.parentElement ?? el; e; e = e.parentElement) {
      const text = over(rgba(getComputedStyle(e).color), bg).map(Math.round);
      if (luma(text) - brightness >= CONTRAST) return { bg: hex(bg), text: hex(text) };
    }
    return null;
  }

  function pageKey(page) {
    return page ? `${page.bg}|${page.text}` : "none";
  }

  function result(src, page, size) {
    const key = `${src}|${pageKey(page)}|${size ? `${size.width}x${size.height}` : ""}`;
    const hit = results.get(key);
    if (hit) {
      results.delete(key);
      results.set(key, hit);
      return hit.promise;
    }
    const entry = { promise: request(src, page, size), chars: 0 };
    results.set(key, entry);
    const drop = () => {
      if (results.get(key) === entry) results.delete(key);
    };
    entry.promise.then((res) => {
      if (!res) return drop();
      if (results.get(key) !== entry) return;
      entry.chars = res.url.length + (res.file?.size ?? 0);
      cached += entry.chars;
      for (const [k, e] of results) {
        if (cached <= CACHE_CHARS || e === entry) break;
        results.delete(k);
        cached -= e.chars;
      }
    }, drop);
    return entry.promise;
  }

  async function read(res) {
    const reader = res.body.getReader();
    const parts = [];
    let total = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      total += value.byteLength;
      if (total > MAX_BYTES) {
        reader.cancel();
        return null;
      }
      const part = new Uint8Array(value.byteLength);
      part.set(new Uint8Array(value.buffer, value.byteOffset, value.byteLength));
      parts.push(part);
    }
    const bytes = new Uint8Array(total);
    let offset = 0;
    for (const part of parts) {
      bytes.set(part, offset);
      offset += part.byteLength;
    }
    return bytes;
  }

  async function request(src, page, size) {
    const res = await fetch(src, {
      mode: "cors",
      credentials: "same-origin",
      signal: AbortSignal.timeout(FETCH_TIMEOUT),
    });
    if (!res.ok || Number(res.headers.get("content-length") ?? 0) > MAX_BYTES) return null;
    const bytes = await read(res);
    if (!bytes) return null;
    let timer;
    const r = await Promise.race([
      api.runtime.sendMessage({ type: "dim", file: bytes.toBase64(), mime: res.headers.get("content-type") ?? "", bg: page.bg, text: page.text, size, strength }),
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error("no reply")), REPLY_TIMEOUT);
      }),
    ]).finally(() => clearTimeout(timer));
    if (!r?.dataUrl) return null;
    const file = devMode ? new Blob([bytes], { type: res.headers.get("content-type") ?? "" }) : null;
    return { url: r.dataUrl, width: r.width, scaled: r.scaled, file, ms: r.ms };
  }
})();
