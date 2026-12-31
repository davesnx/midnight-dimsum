const api = globalThis.browser ?? chrome;
const byId = (id) => document.getElementById(id);
const { openerTabId } = await api.tabs.getCurrent();
const defaults = {
  enabled: true, selectedOnly: false, disabled: [], selected: [], strength: "balanced", devMode: false,
};
let settings = await api.storage.local.get(defaults);
let host;

async function refresh() {
  const page = openerTabId && await api.tabs.sendMessage(openerTabId, { type: "status" }).catch(() => null);
  host = page?.host;
  byId("host").textContent = host || "Open settings from a website using the toolbar icon to change its dimming.";
  byId("counts").textContent = host ? `${page.dimmed} dimmed · ${page.unchanged} unchanged` : "";
  byId("current").hidden = !host;
  byId("reload").hidden = !host;
  render();
}

function render() {
  const { enabled, selectedOnly, strength, devMode } = settings;
  const key = selectedOnly ? "selected" : "disabled";
  const sites = settings[key];
  byId("enabled").checked = enabled;
  byId("site").checked = !!host && sites.includes(host) === selectedOnly;
  byId("site").disabled = !host || !enabled;
  byId("selectedOnly").value = selectedOnly ? "selected" : "all";
  for (const choice of document.getElementsByName("strength")) choice.checked = choice.value === strength;
  byId("devMode").checked = devMode;
  byId("listTitle").textContent = `${selectedOnly ? "Selected" : "Excluded"} sites (${sites.length})`;
  const list = byId("sites");
  list.replaceChildren();
  if (!sites.length) list.textContent = selectedOnly ? "Turn on dimming for each site you want." : "No sites excluded.";
  const remove = (name) => save(key, sites.filter((site) => site !== name));
  for (const name of sites) {
    const row = document.createElement("div");
    const button = document.createElement("button");
    button.textContent = "Remove";
    button.setAttribute("aria-label", `Remove ${name}`);
    button.onclick = () => remove(name);
    row.append(name, button);
    list.append(row);
  }
  byId("site").onchange = async () => {
    const target = host;
    const page = await api.tabs.sendMessage(openerTabId, { type: "status" }).catch(() => null);
    if (!target || page?.host !== target || host !== target) return refresh();
    return sites.includes(target) ? remove(target) : save(key, [...sites, target]);
  };
}

async function save(key, value) {
  try {
    await api.storage.local.set({ [key]: value });
    settings[key] = value;
    byId("status").textContent = "Saved. Reload open tabs to apply changes.";
  } catch {
    byId("status").textContent = "Couldn’t save. Reload settings and try again.";
  }
  render();
}

for (const key of ["enabled", "devMode"]) byId(key).onchange = (e) => save(key, e.target.checked);
byId("selectedOnly").onchange = (e) => save("selectedOnly", e.target.value === "selected");
byId("strength").onchange = (e) => save("strength", e.target.value);
byId("reload").onclick = async () => {
  const target = host;
  const page = await api.tabs.sendMessage(openerTabId, { type: "status" }).catch(() => null);
  if (!target || page?.host !== target || host !== target) return refresh();
  await api.tabs.reload(openerTabId);
  byId("status").textContent = `Reloading ${host}…`;
};
api.storage.onChanged.addListener(async (_, area) => {
  if (area !== "local") return;
  settings = await api.storage.local.get(defaults);
  render();
});
window.addEventListener("focus", refresh);
if (openerTabId) {
  api.tabs.onRemoved.addListener((id) => {
    if (id === openerTabId) refresh();
  });
  api.tabs.onUpdated.addListener((id, change) => {
    if (id !== openerTabId || change.status !== "complete") return;
    byId("status").textContent = "";
    refresh();
  });
}
await refresh();
