import { mkdtemp } from "node:fs/promises";
import { connect } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, firefox } from "playwright";

export const EXTENSION = process.env.EXTENSION_DIR ?? fileURLToPath(new URL("../src", import.meta.url));

export async function launchChromium() {
  const context = await chromium.launchPersistentContext(await mkdtemp(join(tmpdir(), "md-chromium-")), {
    channel: "chromium",
    headless: true,
    args: [`--disable-extensions-except=${EXTENSION}`, `--load-extension=${EXTENSION}`],
  });
  const worker = context.serviceWorkers()[0] ?? (await context.waitForEvent("serviceworker"));
  const errors = [];
  worker.on("console", (m) => m.type() === "error" && errors.push(`background: ${m.text()}`));
  return {
    context,
    errors,
    storage: (s) => worker.evaluate((s) => chrome.storage.local.clear().then(() => chrome.storage.local.set(s)), s),
    close: () => context.close(),
  };
}

export async function launchFirefox() {
  const port = 20000 + Math.floor(Math.random() * 20000);
  const context = await firefox.launchPersistentContext(await mkdtemp(join(tmpdir(), "md-firefox-")), {
    headless: true,
    args: ["-start-debugger-server", String(port)],
    firefoxUserPrefs: {
      "devtools.debugger.remote-enabled": true,
      "devtools.debugger.prompt-connection": false,
      "devtools.chrome.enabled": true,
    },
  });
  const rdp = await debuggerClient(port);
  const root = await rdp.request({ to: "root", type: "getRoot" });
  const { addon } = await rdp.request({ to: root.addonsActor, type: "installTemporaryAddon", addonPath: EXTENSION });
  if (!addon) throw new Error("installTemporaryAddon failed");
  const { addons } = await rdp.request({ to: "root", type: "listAddons" });
  const descriptor = addons.find((a) => a.id === addon.id).actor;
  const watcher = await rdp.request({ to: descriptor, type: "getWatcher" });
  const available = rdp.wait((m) => m.type === "target-available-form" && /background/.test(m.target.url));
  await rdp.request({ to: watcher.actor, type: "watchTargets", targetType: "frame" });
  const { target: form } = await available;
  const evaluate = async (text) => {
    const { resultID } = await rdp.request({ to: form.consoleActor, type: "evaluateJSAsync", text });
    const r = await rdp.wait((m) => m.type === "evaluationResult" && m.resultID === resultID);
    if (r.exceptionMessage) throw new Error(r.exceptionMessage);
    return r.result;
  };
  return {
    context,
    errors: [],
    storage: (s) => evaluate(`browser.storage.local.clear().then(() => browser.storage.local.set(${JSON.stringify(s)}))`),
    close: async () => {
      rdp.close();
      await context.close();
    },
  };
}

async function debuggerClient(port) {
  const socket = await new Promise((resolve, reject) => {
    const s = connect(port, "127.0.0.1", () => resolve(s));
    s.on("error", reject);
  });
  let buffer = Buffer.alloc(0);
  const waiting = [];
  socket.on("data", (chunk) => {
    buffer = Buffer.concat([buffer, chunk]);
    for (;;) {
      const colon = buffer.indexOf(":");
      if (colon < 0) return;
      const length = Number(buffer.subarray(0, colon).toString());
      if (buffer.length < colon + 1 + length) return;
      const message = JSON.parse(buffer.subarray(colon + 1, colon + 1 + length).toString());
      buffer = buffer.subarray(colon + 1 + length);
      const i = waiting.findIndex((w) => w.match(message));
      if (i >= 0) waiting.splice(i, 1)[0].resolve(message);
    }
  });
  const wait = (match) => new Promise((resolve) => waiting.push({ match, resolve }));
  await wait((m) => m.from === "root" && m.applicationType);
  return {
    wait,
    request(message) {
      const reply = wait((m) => m.from === message.to && !m.type);
      const json = Buffer.from(JSON.stringify(message));
      socket.write(`${json.length}:`);
      socket.write(json);
      return reply;
    },
    close: () => socket.end(),
  };
}
