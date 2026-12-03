import { launchChromium, launchFirefox } from "./browsers.js";
import { serve } from "./fixtures.js";

const pct = (xs, p) => xs.toSorted((a, b) => a - b)[Math.min(xs.length - 1, Math.floor((xs.length * p) / 100))];
const fmt = (xs) => `n=${xs.length} p50=${pct(xs, 50).toFixed(1)} p95=${pct(xs, 95).toFixed(1)} max=${Math.max(...xs).toFixed(1)}`;

for (const [name, launch] of [
  ["chromium", launchChromium],
  ["firefox", launchFirefox],
]) {
  for (const on of [false, true]) {
    const server = await serve();
    const browser = await launch();
    await browser.storage(on ? {} : { disabled: ["127.0.0.1"] });
    const page = await browser.context.newPage();
    await page.addInitScript(() => {
      window.__frames = [];
      window.__latency = [];
      const loadedAt = new WeakMap();
      document.addEventListener("load", (e) => loadedAt.has(e.target) || loadedAt.set(e.target, performance.now()), true);
      new MutationObserver((rs) => {
        for (const r of rs)
          if (r.target.getAttribute("data-md") === "done" && loadedAt.has(r.target))
            window.__latency.push(performance.now() - loadedAt.get(r.target));
      }).observe(document, { subtree: true, attributes: true, attributeFilter: ["data-md"] });
      let last = 0;
      const tick = (t) => {
        if (last && window.__scrolling) window.__frames.push(t - last);
        last = t;
        requestAnimationFrame(tick);
      };
      requestAnimationFrame(tick);
    });
    await page.goto(`${server.origin}/long.html`);
    await page.evaluate(async () => {
      window.__scrolling = true;
      const end = document.body.scrollHeight - innerHeight;
      for (let y = 0; y < end; y += 40) {
        scrollTo(0, y);
        await new Promise(requestAnimationFrame);
      }
      window.__scrolling = false;
    });
    if (on)
      await page
        .waitForFunction(() => [...document.images].every((i) => i.hasAttribute("data-md")), null, { timeout: 20000 })
        .catch(async () =>
          console.log(
            await page.evaluate(() =>
              [...document.images]
                .map((i, n) => [n, i.getAttribute("data-md"), i.complete, i.naturalWidth, i.getBoundingClientRect().top | 0])
                .filter((x) => x[1] !== "done"),
            ),
          ),
        );
    const { frames, latency, done } = await page.evaluate(() => ({
      frames: window.__frames,
      latency: window.__latency,
      done: document.querySelectorAll('[data-md="done"]').length,
    }));
    console.log(`${name} ${on ? "on " : "off"}: frames(ms) ${fmt(frames)} long(>50ms)=${frames.filter((f) => f > 50).length}`);
    if (on) console.log(`${name} on : load->swap(ms) ${fmt(latency)} done=${done}/60`);
    await browser.close();
    await server.close();
  }
}
