import { TRANSFORMS } from "../src/pipeline.js";
import { THEMES, DEFAULT_SETTINGS } from "../src/context.js";
import { CLASSES } from "../src/analyze.js";

const $ = (s, el = document) => el.querySelector(s);
const h = (tag, attrs = {}, ...kids) => {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === "class") el.className = v;
    else if (k.startsWith("on")) el.addEventListener(k.slice(2), v);
    else if (v !== undefined && v !== null) el.setAttribute(k, v);
  }
  for (const kid of kids.flat()) if (kid != null) el.append(kid);
  return el;
};

/** Make a non-button element clickable by mouse and keyboard. */
function pressable(el, onPress, label) {
  el.setAttribute("role", "button");
  el.tabIndex = 0;
  // A visually hidden name that stays first, so the accessible name also
  // contains the visible text (WCAG 2.5.3 label in name).
  el._name = label ? h("span", { class: "sr-only" }, label) : null;
  if (el._name) el.prepend(el._name);
  el.addEventListener("click", onPress);
  el.addEventListener("keydown", (e) => {
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      onPress();
    }
  });
  return el;
}

/** Replace an element's content but keep its hidden accessible name. */
const setContent = (el, ...kids) => el.replaceChildren(...(el._name ? [el._name] : []), ...kids);


const saved = JSON.parse(localStorage.getItem("bench") || "{}");
const state = {
  settings: { ...DEFAULT_SETTINGS, ...saved.settings },
  theme: saved.theme || "x-lights-out",
  maxSide: saved.maxSide || 480,
  // Saved as the transforms turned off, so new ones show up enabled.
  disabled: saved.disabled || [],
  night: !!saved.night,
  dim: saved.dim ?? 0.3,
  view: saved.view || "grid",
  feedTransform: saved.feedV3 ? saved.feedTransform || "textInvert" : "textInvert",
  source: "",
  labelFilter: "",
  manifest: [],
  labels: {},
  summaries: new Map(), // `${image}|${settingsKey}` -> {features, decision, chromium, metrics}
};
const persist = () =>
  localStorage.setItem(
    "bench",
    JSON.stringify({
      settings: state.settings,
      theme: state.theme,
      maxSide: state.maxSide,
      disabled: state.disabled,
      night: state.night,
      dim: state.dim,
      view: state.view,
      feedTransform: state.feedTransform,
      feedV3: true,
    }),
  );
const settingsKey = () => JSON.stringify([state.settings, state.maxSide]);
const imageUrl = (e) => `/corpus/images/${encodeURIComponent(e.file)}`;


const POOL = Math.max(1, Math.min(6, (navigator.hardwareConcurrency || 4) - 1));
const workers = [];
const queue = [];
const pending = new Map();
let jobSeq = 0;
let busy = 0;
for (let i = 0; i < POOL; i++) {
  const w = new Worker(new URL("./worker.js", import.meta.url), { type: "module" });
  w.idle = true;
  w.onmessage = (e) => {
    const p = pending.get(e.data.job);
    pending.delete(e.data.job);
    w.idle = true;
    busy--;
    pump();
    e.data.ok ? p.resolve(e.data) : p.reject(new Error(e.data.error));
  };
  workers.push(w);
}
function pump() {
  for (const w of workers) {
    if (!w.idle || queue.length === 0) continue;
    const { msg, resolve, reject, isStale } = queue.shift();
    if (isStale?.()) {
      reject(new Error("stale"));
      continue;
    }
    w.idle = false;
    busy++;
    pending.set(msg.job, { resolve, reject });
    w.postMessage(msg);
  }
  $("#status").textContent = busy || queue.length ? `working… ${busy + queue.length}` : "";
}
function process(entry, ids, { priority = false, isStale } = {}) {
  // Snapshot now: the inputs mutate state.settings while jobs are queued.
  const settings = structuredClone(state.settings);
  const key = settingsKey();
  return new Promise((resolve, reject) => {
    const msg = {
      job: ++jobSeq,
      url: imageUrl(entry),
      maxSide: state.maxSide,
      settings,
      ids,
      feedWidth: 400,
      viewport: [400, 800],
      ref: state.labels[entry.id]?.best || undefined,
    };
    const item = { msg, resolve, reject, isStale };
    priority ? queue.unshift(item) : queue.push(item);
    pump();
  }).then((r) => {
    state.summaries.set(`${entry.id}|${key}`, {
      features: r.features,
      decision: r.decision,
      chromium: r.chromium,
      metrics: Object.fromEntries(
        Object.entries(r.results).map(([k, v]) => [k, { ...v.metrics, ms: v.ms, via: v.via }]),
      ),
    });
    return r;
  });
}


let labelTimer;
let labelPatch = {};
function setLabel(id, patch) {
  state.labels[id] = { ...state.labels[id], ...patch };
  labelPatch[id] = { ...labelPatch[id], ...patch };
  clearTimeout(labelTimer);
  labelTimer = setTimeout(async () => {
    const sent = labelPatch;
    labelPatch = {};
    const ok = await fetch("/api/labels", {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: JSON.stringify(sent),
    }).then((r) => r.ok, () => false);
    if (!ok) {
      // Put the edits back under any newer ones and retry.
      for (const [id, v] of Object.entries(sent)) labelPatch[id] = { ...v, ...labelPatch[id] };
      $("#status").textContent = "label save failed, retrying…";
      clearTimeout(labelTimer);
      labelTimer = setTimeout(() => setLabel(Object.keys(sent)[0], {}), 2000);
    }
  }, 300);
}


function initControls() {
  const theme = $("#theme");
  for (const [id, t] of Object.entries(THEMES)) theme.append(h("option", { value: id }, t.name));
  theme.append(h("option", { value: "custom" }, "custom"));
  theme.value = state.theme;
  theme.onchange = () => {
    state.theme = theme.value;
    if (THEMES[theme.value]) Object.assign(state.settings, THEMES[theme.value]);
    syncControls();
    rerender();
  };
  for (const key of ["bg", "text"]) {
    $(`#${key}`).oninput = (e) => {
      state.settings[key] = e.target.value;
      state.theme = "custom";
      syncControls();
      rerenderSoon();
    };
  }
  for (const key of ["k", "knee", "white", "darkMax", "whiteKnee", "whiteMostly"]) {
    $(`#${key}`).oninput = (e) => {
      state.settings[key] = Number(e.target.value);
      syncControls();
      rerenderSoon();
    };
  }
  $("#lumMode").onchange = (e) => {
    state.settings.lumMode = e.target.value;
    rerender();
  };
  $("#maxSide").onchange = (e) => {
    state.maxSide = Number(e.target.value);
    rerender();
  };
  $("#night").onchange = (e) => {
    state.night = e.target.checked;
    syncControls();
  };
  $("#dim").oninput = (e) => {
    state.dim = Number(e.target.value);
    syncControls();
  };
  $("#source").onchange = (e) => {
    state.source = e.target.value;
    rerender();
  };
  $("#labelFilter").onchange = (e) => {
    state.labelFilter = e.target.value;
    rerender();
  };
  for (const c of CLASSES) $("#labelFilter").append(h("option", { value: c }, c));
  for (const b of document.querySelectorAll("#views button"))
    b.onclick = () => {
      state.view = b.dataset.view;
      syncControls();
      rerender();
    };

  const tbox = $("#transforms");
  tbox.append("transforms: ");
  for (const t of TRANSFORMS) {
    const cb = h("input", { type: "checkbox" });
    cb.checked = !state.disabled.includes(t.id);
    cb.onchange = () => {
      state.disabled = cb.checked
        ? state.disabled.filter((id) => id !== t.id)
        : [...state.disabled, t.id];
      rerender();
    };
    tbox.append(h("label", { class: t.kind }, cb, ` ${t.name}`));
  }

  const ft = $("#feedTransform");
  for (const t of TRANSFORMS) ft.append(h("option", { value: t.id }, t.name));
  ft.value = state.feedTransform;
  ft.onchange = () => {
    state.feedTransform = ft.value;
    rerender();
  };

  $("#runAll").onclick = runAll;
  $("#exportDataset").onclick = exportDataset;
  syncControls();
}

function syncControls() {
  const s = state.settings;
  $("#theme").value = state.theme;
  $("#bg").value = s.bg;
  $("#text").value = s.text;
  $("#k").value = s.k;
  $("#k-out").textContent = s.k;
  $("#knee").value = s.knee;
  $("#knee-out").textContent = s.knee;
  for (const key of ["white", "darkMax", "whiteKnee", "whiteMostly"]) {
    $(`#${key}`).value = s[key];
    $(`#${key}-out`).textContent = s[key];
  }
  $("#lumMode").value = s.lumMode;
  $("#maxSide").value = String(state.maxSide);
  $("#night").checked = state.night;
  $("#dim").value = state.dim;
  document.body.classList.toggle("night", state.night);
  document.body.style.setProperty("--dim", state.dim);
  document.body.style.setProperty("--bg", s.bg);
  document.body.style.setProperty("--text", s.text);
  for (const b of document.querySelectorAll("#views button"))
  {
    b.classList.toggle("on", b.dataset.view === state.view);
    b.setAttribute("aria-pressed", String(b.dataset.view === state.view));
  }
  for (const v of document.querySelectorAll(".view")) v.classList.toggle("on", v.id === state.view);
  persist();
}


let generation = 0;
let renderTimer;
const rerenderSoon = () => {
  clearTimeout(renderTimer);
  renderTimer = setTimeout(rerender, 250);
};

function filtered() {
  return state.manifest.filter((e) => {
    if (state.source && e.source !== state.source) return false;
    const label = state.labels[e.id]?.label;
    if (state.labelFilter === "__none") return !label;
    if (state.labelFilter) return label === state.labelFilter;
    return true;
  });
}

let observer;
function rerender() {
  generation++;
  persist();
  observer?.disconnect();
  queue.splice(0).forEach((q) => q.reject(new Error("stale")));
  if (state.view === "grid") renderGrid();
  if (state.view === "feed") renderFeed();
  if (state.view === "stats") renderStats();
}

function lazy(onVisible, onHidden) {
  observer = new IntersectionObserver(
    (entries) => {
      for (const en of entries) {
        if (en.isIntersecting) onVisible(en.target);
        else onHidden?.(en.target);
      }
    },
    { rootMargin: "1200px 0px" },
  );
  return observer;
}

function drawCanvas(rgba, label) {
  const c = h("canvas", { width: rgba.width, height: rgba.height, role: "img", "aria-label": label });
  c.getContext("2d").putImageData(new ImageData(rgba.data, rgba.width, rgba.height), 0, 0);
  return c;
}

const fmt = (x, d = 3) => (x < 0.001 && x > 0 ? x.toExponential(1) : x.toFixed(d));
const badge = (ok, label) => h("span", { class: ok ? "ok" : "no" }, `${label}${ok ? "✓" : "✗"}`);

function metricLine(m, extra) {
  return h(
    "div",
    { class: "m" },
    badge(m.t1, "T1"), " ", badge(m.t2, "T2"),
    ` jump ${m.jump.toFixed(1)}× p99 ${fmt(m.p99Y)}`,
    h("br"),
    `hue±${m.hueErrDeg.toFixed(0)}° contrast ${m.contrastKept.toFixed(2)} ${m.ms.toFixed(0)}ms`,
    extra ? h("br") : null,
    extra,
  );
}

function renderGrid() {
  const grid = $("#grid");
  grid.replaceChildren();
  const ids = TRANSFORMS.map((t) => t.id).filter((id) => !state.disabled.includes(id));
  const cols = ids.length;
  const head = h("div", { class: "row head", style: `--cols:${cols}` }, h("div", {}, "image"));
  for (const id of ids) head.append(h("div", {}, TRANSFORMS.find((t) => t.id === id).name));
  grid.append(head);
  const gen = generation;
  const obs = lazy(
    (row) => {
      if (row.dataset.state) return;
      row.dataset.state = "loading";
      const entry = state.manifest.find((e) => e.id === row.dataset.id);
      process(entry, ids, { isStale: () => gen !== generation })
        .then((r) => gen === generation && fillRow(row, entry, ids, r))
        .catch((e) => {
          delete row.dataset.state;
          if (e.message !== "stale") row.querySelector(".meta").append(h("div", { class: "no" }, e.message));
        });
    },
    (row) => {
      // Free canvases far off screen; they are recomputed on the way back.
      if (row.dataset.state !== "done") return;
      delete row.dataset.state;
      row.querySelectorAll(".cell").forEach((c) => setContent(c, h("div", { class: "placeholder" })));
    },
  );
  for (const entry of filtered()) {
    const row = h("div", { class: "row", style: `--cols:${cols}`, "data-id": entry.id });
    row.append(metaBlock(entry));
    for (const id of ids) {
      const tname = TRANSFORMS.find((t) => t.id === id).name;
      const cell = h("div", { class: "cell", "data-t": id }, h("div", { class: "placeholder" }));
      pressable(cell, () => {
        const best = state.labels[entry.id]?.best === id ? null : id;
        setLabel(entry.id, { best });
        row.querySelectorAll(".cell").forEach((c) => {
          c.classList.toggle("best", c.dataset.t === best);
          c.setAttribute("aria-pressed", String(c.dataset.t === best));
        });
      }, `Mark ${tname} as best for: ${entry.title || entry.file}.`);
      const isBest = state.labels[entry.id]?.best === id;
      cell.classList.toggle("best", isBest);
      cell.setAttribute("aria-pressed", String(isBest));
      row.append(cell);
    }
    grid.append(row);
    obs.observe(row);
  }
}

function metaBlock(entry) {
  const sel = h("select", { "aria-label": `Class of: ${entry.title || entry.file}` }, h("option", { value: "" }, "label…"), CLASSES.map((c) => h("option", { value: c }, c)));
  sel.value = state.labels[entry.id]?.label || "";
  sel.onchange = () => setLabel(entry.id, { label: sel.value || null });
  return h(
    "div",
    { class: "meta" },
    h("div", { class: "title" }, entry.title || entry.file),
    h("div", {}, entry.source, entry.page ? [" · ", h("a", { href: entry.page, target: "_blank" }, "post")] : null),
    sel,
    h("div", { class: "decision" }),
    h("details", { class: "feats" }, h("summary", {}, "features"), h("pre")),
  );
}

function fillRow(row, entry, ids, r) {
  row.dataset.state = "done";
  const d = row.querySelector(".decision");
  d.replaceChildren(
    `${r.natural[0]}×${r.natural[1]} · v0: `,
    h("b", {}, r.decision.label), ` → ${r.decision.transform} (${r.decision.why})`,
    h("br"),
    `chromium: ${r.chromium.invert ? "invert" : "keep"} (${r.chromium.why}) · analyse ${r.analyseMs.toFixed(0)}ms`,
  );
  row.querySelector(".feats pre").textContent = Object.entries(r.features)
    .map(([k, v]) => `${k.padEnd(22)} ${typeof v === "number" ? +v.toFixed(4) : v}`)
    .join("\n");
  for (const id of ids) {
    const res = r.results[id];
    const cell = row.querySelector(`.cell[data-t="${id}"]`);
    cell.classList.toggle("auto-pick", id === r.decision.transform && ids.includes("auto"));
    setContent(
      cell,
      drawCanvas(res.rgba, `${TRANSFORMS.find((t) => t.id === id).name}: ${entry.title || entry.file}`),
      metricLine(
        { ...res.metrics, ms: res.ms },
        [res.via ? `via ${res.via}` : "", res.note ? `${res.note} ` : "", res.gain !== undefined ? ` gain ${fmt(res.gain, 2)}` : res.cap !== undefined ? ` cap ${fmt(res.cap)}` : ""].join(""),
      ),
    );
  }
}

function renderFeed() {
  const col = $("#feed-col");
  col.replaceChildren();
  const id = state.feedTransform;
  const gen = generation;
  const obs = lazy((post) => {
    if (post.dataset.state) return;
    post.dataset.state = "loading";
    const entry = state.manifest.find((e) => e.id === post.dataset.id);
    const ids = id === "none" ? ["none"] : [id, "none"];
    process(entry, ids, { isStale: () => gen !== generation })
      .then((r) => {
        if (gen !== generation) return;
        const what = entry.title || entry.file;
        const shown = drawCanvas(r.results[id].rgba, `${what} (transformed)`);
        const orig = drawCanvas(r.results.none.rgba, `${what} (original)`);
        let flipped = false;
        const slot = post.querySelector(".img");
        slot.replaceChildren();
        slot.setAttribute("aria-pressed", "false");
        pressable(slot, () => {
          flipped = !flipped;
          slot.setAttribute("aria-pressed", String(flipped));
          setContent(slot, flipped ? orig : shown);
        }, `Show original: ${what}`);
        setContent(slot, shown);
      })
      .catch(() => delete post.dataset.state);
  });
  for (const entry of filtered()) {
    const post = h(
      "article",
      { class: "post", "data-id": entry.id },
      h("div", { class: "who" }, entry.source),
      h("div", { class: "txt" }, entry.title || ""),
      h("div", { class: "img" }, h("div", { class: "placeholder" })),
    );
    col.append(post);
    obs.observe(post);
  }
}


async function runAll() {
  const ids = TRANSFORMS.map((t) => t.id);
  const list = filtered();
  const gen = generation;
  let done = 0;
  const key = settingsKey();
  $("#runStatus").textContent = `0/${list.length}`;
  await Promise.all(
    list.map((e) => {
      const have = state.summaries.get(`${e.id}|${key}`);
      if (have && ids.every((i) => have.metrics[i])) {
        done++;
        return null;
      }
      return process(e, ids, { isStale: () => gen !== generation })
        .catch(() => null)
        .finally(() => {
          $("#runStatus").textContent = `${++done}/${list.length}`;
        });
    }),
  );
  renderStats();
}

function collect() {
  const key = settingsKey();
  return filtered()
    .map((e) => ({ entry: e, s: state.summaries.get(`${e.id}|${key}`), label: state.labels[e.id] }))
    .filter((x) => x.s);
}

function renderStats() {
  const out = $("#statsOut");
  const rows = collect();
  const total = filtered().length;
  if (!rows.length) {
    out.replaceChildren(h("p", { class: "note" }, `No results for these settings yet (${total} images). Run all, or scroll the grid.`));
    return;
  }
  const med = (xs) => {
    const s = xs.filter((x) => Number.isFinite(x)).sort((a, b) => a - b);
    return s.length ? s[Math.floor(s.length / 2)] : NaN;
  };
  const pct = (xs) => `${Math.round((100 * xs.filter(Boolean).length) / Math.max(1, xs.length))}%`;

  // How close each transform gets to the user's pick, and how often it is
  // the closest of all transforms (ties within 0.002 all count).
  const picks = rows.filter((r) => r.label?.best && r.s.metrics[r.label.best]?.pickDist !== undefined);
  const nearest = {};
  for (const r of picks) {
    const ds = Object.entries(r.s.metrics).filter(([, m]) => m.pickDist !== undefined);
    const min = Math.min(...ds.filter(([id]) => id !== r.label.best).map(([, m]) => m.pickDist));
    for (const [id, m] of ds) if (id !== r.label.best && m.pickDist <= min + 0.002) nearest[id] = (nearest[id] || 0) + 1;
  }
  const tbl = h("table", {}, h("tr", {}, ["transform", "T1", "T2", "both", "median jump", "p90 jump", "median hue err°", "median contrast", "median ms", "picked best", "mean dist to pick", "≤3% from pick", "closest to pick"].map((c) => h("th", {}, c))));
  for (const t of TRANSFORMS) {
    const ms = rows.map((r) => r.s.metrics[t.id]).filter(Boolean);
    if (!ms.length) continue;
    const jumps = ms.map((m) => m.jump).sort((a, b) => a - b);
    const best = rows.filter((r) => r.label?.best === t.id).length;
    tbl.append(h("tr", {}, [
      t.name, pct(ms.map((m) => m.t1)), pct(ms.map((m) => m.t2)), pct(ms.map((m) => m.t1 && m.t2)),
      med(jumps).toFixed(1), jumps[Math.floor(jumps.length * 0.9)].toFixed(1),
      med(ms.map((m) => m.hueErrDeg)).toFixed(0), med(ms.map((m) => m.contrastKept)).toFixed(2),
      med(ms.map((m) => m.ms)).toFixed(0), best,
      ...(() => {
        const d = picks.map((r) => r.s.metrics[t.id]?.pickDist).filter((x) => x !== undefined);
        return d.length
          ? [(d.reduce((a, b) => a + b, 0) / d.length).toFixed(3), pct(d.map((x) => x <= 0.03)), nearest[t.id] || 0]
          : ["", "", ""];
      })(),
    ].map((c) => h("td", {}, String(c)))));
  }

  // Labels vs v0 decision and user's best pick.
  const labelled = rows.filter((r) => r.label?.label);
  const conf = {};
  for (const r of labelled) {
    const k = `${r.label.label}→${r.s.decision.label}`;
    conf[k] = (conf[k] || 0) + 1;
  }
  const agree = labelled.filter((r) => r.label.label === r.s.decision.label).length;
  const picked = rows.filter((r) => r.label?.best);
  const autoAgree = picked.filter((r) => r.label.best === r.s.decision.transform || r.label.best === "auto").length;
  const byLabel = {};
  for (const r of picked) {
    const l = r.label.label || "(none)";
    byLabel[l] ??= {};
    byLabel[l][r.label.best] = (byLabel[l][r.label.best] || 0) + 1;
  }

  out.replaceChildren(
    h("p", { class: "note" }, `${rows.length}/${total} images with results · theme bg ${state.settings.bg} text ${state.settings.text} · k=${state.settings.k} · knee ${state.settings.knee} · glare Y=${state.settings.lumMode}. `,
      "jump = image mean ÷ viewport mean (T2 passes at ≤ k). T1 = p99 ≤ page text luminance. ",
      "dist to pick = mean |Δ| in 8-bit sRGB ÷ 255 between this transform's output and the output you picked (the pick itself scores 0); 'closest' excludes the pick itself."),
    tbl,
    h("h2", {}, `Labels: ${labelled.length} labelled, v0 class agrees on ${agree}`),
    h("pre", {}, Object.entries(conf).sort((a, b) => b[1] - a[1]).map(([k, v]) => `${String(v).padStart(4)}  ${k}`).join("\n") || "label images in the grid"),
    h("h2", {}, `Best picks: ${picked.length}, auto's transform matches ${autoAgree}`),
    h("pre", {}, Object.entries(byLabel).map(([l, m]) => `${l.padEnd(12)} ${Object.entries(m).map(([t, n]) => `${t}:${n}`).join("  ")}`).join("\n") || "click the best cell in a grid row"),
  );
}

async function exportDataset() {
  const rows = collect().map(({ entry, s, label }) => ({
    id: entry.id,
    file: entry.file,
    source: entry.source,
    label: label?.label ?? null,
    best: label?.best ?? null,
    v0: s.decision,
    chromium: s.chromium,
    features: s.features,
    metrics: s.metrics,
  }));
  const data = { settings: state.settings, maxSide: state.maxSide, at: new Date().toISOString(), rows };
  const r = await (await fetch("/api/dataset", {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(data),
  })).json();
  $("#runStatus").textContent = `saved ${r.rows} rows to corpus/dataset.json`;
}


const [manifest, labels] = await Promise.all([
  fetch("/api/manifest").then((r) => r.json()),
  fetch("/api/labels").then((r) => r.json()),
]);
state.manifest = manifest;
state.labels = labels;
for (const s of [...new Set(manifest.map((e) => e.source))].sort())
  $("#source").append(h("option", { value: s }, s));
initControls();
const setHeaderHeight = () =>
  document.body.style.setProperty("--header-h", `${document.querySelector("header").offsetHeight}px`);
new ResizeObserver(setHeaderHeight).observe(document.querySelector("header"));
rerender();
