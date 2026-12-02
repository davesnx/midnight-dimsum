(() => {
  const api = globalThis.browser ?? globalThis.chrome;
  const root = document.documentElement;
  const MIN_SIDE = 64;
  const DARK = 0.35;
  const LOAD_TIMEOUT = 5000;
  const CACHE_CHARS = 32 * 1024 * 1024;
  const SELECTOR = 'img, [style*="background-image"]';
  const PIXEL =
    "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGD4DwABBAEAwS2OUAAAAABJRU5ErkJggg==";

  const records = new WeakMap();
  const results = new Map();
  let cached = 0;
  let red = false;
  let dataOk;
  let io;

  api.storage.local.get({ disabled: [], redFilter: false }).then(
    (s) => {
      if (s.disabled.includes(location.hostname)) off();
      else {
        red = s.redFilter;
        start();
      }
    },
    off,
  );

  function off() {
    root.setAttribute("data-md-off", "");
  }

  function record(el) {
    let r = records.get(el);
    if (!r) {
      r = { gen: 0, busy: false, src: null, applied: null, saved: null };
      records.set(el, r);
    }
    return r;
  }

  function start() {
    dataOk = loads(PIXEL);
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
        else if (m.target.tagName === "SOURCE") {
          const img = m.target.parentElement?.querySelector("img");
          if (img) changed(img, m.attributeName);
        } else changed(m.target, m.attributeName);
      }
    }).observe(document, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ["src", "srcset", "style", "data-md"],
    });
    scan(root);
  }

  function scan(node) {
    if (node.matches(SELECTOR)) track(node);
    for (const el of node.querySelectorAll(SELECTOR)) track(el);
  }

  function track(el) {
    const r = record(el);
    if (el.hasAttribute("data-md") || r.busy) return;
    if (el.tagName !== "IMG") {
      r.src = background(el)?.url ?? null;
      if (!r.src) return mark(el, "skip");
    }
    r.busy = true;
    io.observe(el);
  }

  function changed(el, attribute) {
    const r = record(el);
    if (el.tagName === "IMG") {
      if (attribute === "style") return;
      const src = r.applied !== null && el.getAttribute("src") === r.applied;
      const srcset = r.applied !== null && firstUrl(el.getAttribute("srcset")) === r.applied;
      if (src && srcset) return;
      restore(el, r, src, srcset);
    } else {
      const url = background(el)?.url ?? null;
      if (url === null && r.src === null && r.applied === null) {
        if (el.matches(SELECTOR) && !el.hasAttribute("data-md")) mark(el, "skip");
        return;
      }
      if (url !== null && (url === r.applied || url === r.src)) return;
    }
    redo(el, r);
  }

  function restored(el) {
    if (el.hasAttribute("data-md")) return;
    const r = record(el);
    if (r.busy) return;
    if (r.applied !== null) mark(el, "done");
    else if (el.matches(SELECTOR)) track(el);
  }

  function redo(el, r) {
    r.gen++;
    r.busy = true;
    r.src = el.tagName === "IMG" ? null : (background(el)?.url ?? null);
    r.applied = null;
    el.removeAttribute("data-md");
    io.unobserve(el);
    io.observe(el);
  }

  function restore(el, r, src, srcset) {
    const s = r.saved;
    r.saved = null;
    if (!s) return;
    const applied = r.applied;
    r.applied = null;
    if (src) put(el, "src", s.src);
    if (srcset) {
      put(el, "srcset", s.srcset);
      put(el, "sizes", s.sizes);
    }
    for (const [source, set, sizes] of s.sources)
      if (firstUrl(source.getAttribute("srcset")) === applied) {
        put(source, "srcset", set);
        put(source, "sizes", sizes);
      }
  }

  function put(el, name, value) {
    if (value === null) el.removeAttribute(name);
    else el.setAttribute(name, value);
  }

  function firstUrl(srcset) {
    return srcset?.trim().split(/\s+/)[0] ?? null;
  }

  function mark(el, state) {
    record(el).busy = false;
    el.setAttribute("data-md", state);
  }

  async function handle(el, gen) {
    const r = record(el);
    let state = "skip";
    try {
      const isImg = el.tagName === "IMG";
      const layer = isImg ? null : background(el);
      const src = isImg ? await loaded(el) : layer?.url;
      if (r.gen !== gen) return;
      r.src = src ?? null;
      if (!src || !/^https?:/.test(src)) return;
      if (isImg && Math.min(el.naturalWidth, el.naturalHeight) < MIN_SIDE) return;
      if (isImg && el.parentElement?.tagName === "PICTURE" && el.parentElement.querySelector("source[media]")) return;
      const page = pageOf(el, isImg);
      if (!page) return;
      const res = await result(src, page);
      if (r.gen !== gen || !res) return;
      if (isImg) await applyImg(el, r, res);
      else await applyBackground(el, r, res, layer.token);
      if (r.gen !== gen) return;
      state = "done";
    } catch {
      state = "skip";
    } finally {
      if (r.gen === gen) mark(el, state);
    }
  }

  async function applyImg(el, r, res) {
    const sources = el.parentElement?.tagName === "PICTURE" ? [...el.parentElement.querySelectorAll("source")] : [];
    r.saved = {
      src: el.getAttribute("src"),
      srcset: el.getAttribute("srcset"),
      sizes: el.getAttribute("sizes"),
      sources: sources.map((s) => [s, s.getAttribute("srcset"), s.getAttribute("sizes")]),
    };
    r.applied = res.url;
    const srcset = `${res.url} ${res.width}w`;
    const sizes = `${el.naturalWidth}px`;
    for (const s of sources) {
      s.sizes = sizes;
      s.srcset = srcset;
    }
    const load = settled(el);
    el.sizes = sizes;
    el.srcset = srcset;
    el.src = res.url;
    await load;
    await el.decode().catch(() => {});
  }

  function settled(img) {
    return new Promise((resolve, reject) => {
      const finish = (ok) => () => {
        clearTimeout(timer);
        img.removeEventListener("load", loaded);
        img.removeEventListener("error", failed);
        if (ok) resolve();
        else reject(new Error("image did not load"));
      };
      const loaded = finish(true);
      const failed = finish(false);
      const timer = setTimeout(failed, LOAD_TIMEOUT);
      img.addEventListener("load", loaded);
      img.addEventListener("error", failed);
    });
  }

  async function applyBackground(el, r, res, token) {
    const img = new Image();
    img.src = res.url;
    await img.decode();
    r.applied = res.url;
    el.style.backgroundImage = el.style.backgroundImage.replace(token, `url("${res.url}")`);
  }

  function loaded(img) {
    const src = () => (img.naturalWidth ? img.currentSrc || img.src : null);
    if (img.complete) return Promise.resolve(src());
    return new Promise((resolve) => {
      let timer;
      const done = () => {
        clearTimeout(timer);
        img.removeEventListener("load", done);
        img.removeEventListener("error", done);
        resolve(src());
      };
      const wait = () => {
        timer = setTimeout(() => (!img.isConnected || onScreen(img) ? done() : wait()), LOAD_TIMEOUT);
      };
      img.addEventListener("load", done);
      img.addEventListener("error", done);
      wait();
    });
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

  function hex(c) {
    return `#${[c[0], c[1], c[2]].map((v) => Math.round(v).toString(16).padStart(2, "0")).join("")}`;
  }

  function pageOf(el, isImg) {
    const layers = [];
    let text = null;
    for (let e = isImg ? el.parentElement : el; e; e = e.parentElement) {
      const style = getComputedStyle(e);
      const c = rgba(style.backgroundColor);
      if (c[3] === 0) continue;
      text ??= rgba(style.color);
      layers.push(c);
      if (c[3] === 255) break;
    }
    if (!text) return null;
    let bg = layers.at(-1)[3] === 255 ? [...layers.pop()] : [255, 255, 255];
    for (const c of layers.reverse()) {
      const a = c[3] / 255;
      bg = [0, 1, 2].map((i) => c[i] * a + bg[i] * (1 - a));
    }
    bg = bg.map(Math.round);
    if ((0.2126 * bg[0] + 0.7152 * bg[1] + 0.0722 * bg[2]) / 255 > DARK) return null;
    return { bg: hex(bg), text: hex(text) };
  }

  function result(src, page) {
    const key = `${src}|${page.bg}|${page.text}|${red}`;
    const hit = results.get(key);
    if (hit) {
      results.delete(key);
      results.set(key, hit);
      return hit.promise;
    }
    const entry = { promise: request(src, page), chars: 0 };
    results.set(key, entry);
    const drop = () => {
      if (results.get(key) === entry) results.delete(key);
    };
    entry.promise.then((res) => {
      if (!res) return drop();
      if (results.get(key) !== entry) return;
      entry.chars = res.url.length;
      cached += entry.chars;
      for (const [k, e] of results) {
        if (cached <= CACHE_CHARS || e === entry) break;
        results.delete(k);
        cached -= e.chars;
      }
    }, drop);
    return entry.promise;
  }

  async function request(src, page) {
    const r = await api.runtime.sendMessage({ type: "dim", url: src, bg: page.bg, text: page.text, red });
    if (!r?.dataUrl || !(await dataOk)) return null;
    return { url: r.dataUrl, width: r.width };
  }

  function loads(url) {
    return new Promise((resolve) => {
      const img = document.createElement("img");
      img.onload = () => resolve(true);
      img.onerror = () => resolve(false);
      img.src = url;
    });
  }
})();
