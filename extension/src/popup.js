const api = globalThis.browser ?? globalThis.chrome;
const [tab] = await api.tabs.query({ active: true, currentWindow: true });
const host = tab ? await api.tabs.sendMessage(tab.id, { type: "host" }).catch(() => "") : "";
const site = document.getElementById("site");
const red = document.getElementById("red");
const { disabled, redFilter } = await api.storage.local.get({ disabled: [], redFilter: false });

document.getElementById("host").textContent = host;
site.checked = !disabled.includes(host);
site.disabled = !host;
red.checked = redFilter;

site.onchange = async () => {
  const { disabled } = await api.storage.local.get({ disabled: [] });
  const next = disabled.filter((h) => h !== host);
  if (!site.checked) next.push(host);
  await api.storage.local.set({ disabled: next });
  api.tabs.reload(tab.id);
};

red.onchange = async () => {
  await api.storage.local.set({ redFilter: red.checked });
  if (tab) api.tabs.reload(tab.id);
};
