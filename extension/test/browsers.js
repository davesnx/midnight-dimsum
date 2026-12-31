import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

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
  await page.goto(new URL("/settings.html", worker.url()).href);
  await page.evaluate((s) => chrome.storage.local.clear().then(() => chrome.storage.local.set(s)), s);
  await page.close();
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
