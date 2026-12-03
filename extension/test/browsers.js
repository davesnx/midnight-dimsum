import { mkdtemp } from "node:fs/promises";
import { connect, createServer } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, firefox } from "playwright";

export const EXTENSION = process.env.EXTENSION_DIR ?? fileURLToPath(new URL("../src", import.meta.url));

export async function launchChromium() {
  const context = await chromium.launchPersistentContext(await mkdtemp(join(tmpdir(), "md-chromium-")), {
    channel: "chromium",
    headless: true,
    args: [
      `--disable-extensions-except=${EXTENSION}`,
      `--load-extension=${EXTENSION}`,
    ],
    ignoreDefaultArgs: ["--disable-back-forward-cache"],
  });
  const worker = context.serviceWorkers()[0] ?? (await context.waitForEvent("serviceworker"));
  const errors = [];
  worker.on("console", (m) => m.type() === "error" && errors.push(`background: ${m.text()}`));
  return {
    context,
    errors,
    storage: (s) => bounded(chromiumStorage(context, worker, s), "storage"),
    close: () => context.close(),
  };
}

async function chromiumStorage(context, worker, s) {
  const page = await context.newPage();
  await page.goto(new URL("/popup.html", worker.url()).href);
  await page.evaluate((s) => chrome.storage.local.clear().then(() => chrome.storage.local.set(s)), s);
  await page.close();
}

export async function launchFirefox() {
  const port = await freePort();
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
    let timer;
    const r = await Promise.race([
      rdp.wait((m) => m.type === "evaluationResult" && m.resultID === resultID),
      new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error(`no evaluationResult for ${text}`)), 15000);
      }),
    ]).finally(() => clearTimeout(timer));
    if (r.exceptionMessage) throw new Error(r.exceptionMessage);
    return r.result;
  };
  return {
    context,
    errors: [],
    storage: (s) =>
      bounded(evaluate(`browser.storage.local.clear().then(() => browser.storage.local.set(${JSON.stringify(s)}))`), "storage"),
    close: async () => {
      rdp.close();
      await context.close();
    },
  };
}

export function bounded(promise, label, ms = 30000) {
  let timer;
  return Promise.race([
    promise,
    new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(`${label} took more than ${ms} ms`)), ms);
    }),
  ]).finally(() => clearTimeout(timer));
}

function freePort() {
  return new Promise((resolve, reject) => {
    const server = createServer().listen(0, "127.0.0.1", () => {
      const { port } = server.address();
      server.close(() => resolve(port));
    });
    server.on("error", reject);
  });
}

async function debuggerClient(port) {
  let socket;
  for (let attempt = 0; !socket; attempt++) {
    socket = await new Promise((resolve, reject) => {
      const s = connect(port, "127.0.0.1", () => resolve(s));
      s.on("error", reject);
    }).catch((e) => {
      if (attempt >= 150) throw e;
      return new Promise((r) => setTimeout(() => r(null), 100));
    });
  }
  let buffer = Buffer.alloc(0);
  const waiting = [];
  const unclaimed = [];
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
      else unclaimed.push(message) > 1000 && unclaimed.shift();
    }
  });
  const wait = (match) => {
    const i = unclaimed.findIndex(match);
    if (i >= 0) return Promise.resolve(unclaimed.splice(i, 1)[0]);
    return new Promise((resolve) => waiting.push({ match, resolve }));
  };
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
