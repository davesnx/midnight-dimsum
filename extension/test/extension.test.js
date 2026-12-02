import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";
import { dim } from "../../packages/midnight-dimsum/index.js";
import { launchChromium, launchFirefox } from "./browsers.js";
import { BLACK, DIM, IMAGES, OVERLAY, serve } from "./fixtures.js";

for (const [name, launch] of [
  ["chromium", launchChromium],
  ["firefox", launchFirefox],
]) {
  describe(name, () => {
    let server;
    let browser;

    before(async () => {
      server = await serve();
      browser = await launch();
    });

    after(async () => {
      await browser?.close();
      await server?.close();
    });

    async function open(page) {
      const tab = await browser.context.newPage();
      tab.on("console", (m) => m.type() === "error" && browser.errors.push(`${page}: ${m.text()}`));
      tab.on("pageerror", (e) => browser.errors.push(`${page}: ${e.message}`));
      await tab.addInitScript(() => {
        window.__flashes = [];
        window.__removed = 0;
        const shown = (el) => {
          if (el.tagName !== "IMG") return el.style.backgroundImage;
          return el.complete && el.naturalWidth ? el.currentSrc : "(not loaded)";
        };
        const tick = () => {
          for (const el of document.querySelectorAll('[data-expect="dim"]')) {
            if (getComputedStyle(el).opacity === "0") continue;
            const src = shown(el);
            if (!/^(url\(")?(blob|data):|data:/.test(src)) window.__flashes.push(src);
          }
          requestAnimationFrame(tick);
        };
        requestAnimationFrame(tick);
        new MutationObserver((list) => {
          for (const m of list) {
            if (m.oldValue !== null && !m.target.hasAttribute("data-md")) window.__removed++;
            if (m.target.getAttribute("data-expect") !== "dim") continue;
            if (m.target.getAttribute("data-md") === "done" && shown(m.target) === "(not loaded)")
              window.__flashes.push("done before the image loaded");
          }
        }).observe(document, { subtree: true, attributes: true, attributeFilter: ["data-md"], attributeOldValue: true });
      });
      await tab.goto(`${server.origin}/${page}.html`, { waitUntil: "domcontentloaded" });
      return tab;
    }

    async function settle(tab, timeout = 20000) {
      await tab
        .waitForFunction(
          () => [...document.querySelectorAll("[data-expect]")].every((el) => el.hasAttribute("data-md")),
          null,
          { timeout },
        )
        .catch(async (e) => {
          const pending = await tab.$$eval("[data-expect]:not([data-md])", (els) =>
            els.map((el) => el.outerHTML.slice(0, 200)),
          );
          throw new Error(`${e.message}; not marked: ${JSON.stringify(pending)}`);
        });
    }

    async function shown(tab, selector) {
      return tab.$eval(selector, async (el) => {
        const isImg = el.tagName === "IMG";
        const url = isImg ? el.currentSrc : /url\("((?:blob|data):.*)"\)/.exec(el.style.backgroundImage)[1];
        const bitmap = await createImageBitmap(await (await fetch(url)).blob());
        const c = new OffscreenCanvas(bitmap.width, bitmap.height).getContext("2d");
        c.drawImage(bitmap, 0, 0);
        const d = c.getImageData(0, 0, bitmap.width, bitmap.height).data;
        let s = "";
        for (let i = 0; i < d.length; i += 0x8000) s += String.fromCharCode(...d.subarray(i, i + 0x8000));
        return { url, state: el.getAttribute("data-md"), width: bitmap.width, height: bitmap.height, b64: btoa(s) };
      });
    }

    async function original(tab, selector) {
      return tab.$eval(selector, (el) => ({
        state: el.getAttribute("data-md"),
        src: el.currentSrc.slice(0, 5),
        opacity: getComputedStyle(el).opacity,
      }));
    }

    function expectDimmed(got, image, page, redFilter = false) {
      const want = dim(IMAGES[image], { ...page, redFilter });
      assert.equal(got.state, "done", image);
      assert.match(got.url, /^(blob|data):/, image);
      assert.deepEqual([got.width, got.height], [want.width, want.height], image);
      const bytes = Buffer.from(got.b64, "base64");
      let differ = 0;
      for (let i = 0; i < bytes.length; i++) if (bytes[i] !== want.data[i]) differ++;
      assert.equal(differ, 0, `${image}: ${differ} bytes differ from the core's output`);
      assert.notDeepEqual(bytes, IMAGES[image].data, `${image} is unchanged`);
    }

    test("dark feed: every large image is the core's output, none shows first, icons stay", async () => {
      await browser.storage({});
      const tab = await open("feed");
      await tab.evaluate(async () => {
        for (let y = 0; y <= document.body.scrollHeight; y += 500) {
          window.scrollTo(0, y);
          await new Promise((r) => setTimeout(r, 50));
        }
      });
      await settle(tab);
      expectDimmed(await shown(tab, ".post:nth-of-type(1) img"), "screenshot.png", BLACK);
      expectDimmed(await shown(tab, "#photo-bg"), "photo.png", BLACK);
      expectDimmed(await shown(tab, "#dense"), "chart.png", BLACK);
      expectDimmed(await shown(tab, ".card img"), "screenshot2.png", DIM);
      expectDimmed(await shown(tab, "#layers"), "chart.png", BLACK);
      assert.match(await tab.$eval("#layers", (el) => el.style.backgroundImage), /^linear-gradient\(.*\), url\("data:/);
      expectDimmed(await shown(tab, "#overlay"), "screenshot.png", OVERLAY);
      expectDimmed(await shown(tab, "#typed"), "photo.png", BLACK);
      expectDimmed(await shown(tab, "img[loading=lazy]"), "photo.png", BLACK);
      assert.equal(await tab.$eval("#bad-url", (el) => [el.getAttribute("data-md"), getComputedStyle(el).opacity].join()), "skip,1");
      for (const selector of ['img[data-expect="skip"]', "#art"])
        assert.deepEqual(await original(tab, selector), { state: "skip", src: "http:", opacity: "1" }, selector);
      const sizes = await tab.$$eval("[data-w]", (els) =>
        els.map((el) => [Number(el.dataset.w), el.getBoundingClientRect().width]),
      );
      for (const [want, got] of sizes) assert.equal(got, want);
      assert.deepEqual(await tab.evaluate(() => window.__flashes), []);
      assert.deepEqual(browser.errors, []);
      await tab.close();
    });

    test("light page: images stay as they are", async () => {
      await browser.storage({});
      const tab = await open("light");
      await settle(tab);
      assert.deepEqual(await original(tab, "img"), { state: "skip", src: "http:", opacity: "1" });
      await tab.close();
    });

    test("a reused <img> gets its new image dimmed, with no frame of the original", async () => {
      await browser.storage({});
      const tab = await open("reuse");
      await settle(tab);
      expectDimmed(await shown(tab, "#slot"), "screenshot.png", BLACK);
      await tab.evaluate((u) => window.swap(u), `${server.imageOrigin}/img/screenshot2.png?delay=600`);
      await tab.waitForFunction(() => document.getElementById("slot").getAttribute("data-md") === "done");
      expectDimmed(await shown(tab, "#slot"), "screenshot2.png", BLACK);
      assert.deepEqual(await tab.evaluate(() => window.__flashes), []);
      await tab.close();
    });

    test("data-md removed by the page: the image does not stay hidden", async () => {
      await browser.storage({});
      const tab = await open("reuse");
      await settle(tab);
      await tab.evaluate(() => document.getElementById("slot").removeAttribute("data-md"));
      await tab.waitForFunction(() => document.getElementById("slot").getAttribute("data-md") === "done", null, {
        timeout: 3000,
      });
      expectDimmed(await shown(tab, "#slot"), "screenshot.png", BLACK);
      await tab.close();
    });

    test("style-only writes (an animation) neither restart nor hide the images", async () => {
      await browser.storage({});
      const tab = await open("animate");
      await settle(tab, 10000);
      await tab.waitForTimeout(1000);
      expectDimmed(await shown(tab, "#moving"), "screenshot.png", BLACK);
      expectDimmed(await shown(tab, "#sliding"), "photo.png", BLACK);
      assert.deepEqual(await original(tab, "#icon"), { state: "skip", src: "http:", opacity: "1" });
      assert.equal(await tab.evaluate(() => window.__removed), 0);
      assert.deepEqual(await tab.evaluate(() => window.__flashes), []);
      await tab.close();
    });

    test("a stalled image is shown after the load timeout", async () => {
      await browser.storage({});
      const tab = await open("stall");
      await settle(tab, 15000);
      const got = await original(tab, "#stalled");
      assert.deepEqual([got.state, got.opacity], ["skip", "1"]);
      await tab.close();
    });

    test("a failed fetch is not cached: the same image is dimmed the next time", async () => {
      await browser.storage({});
      const tab = await open("retry");
      await settle(tab);
      assert.equal(await tab.$eval("#slot", (el) => el.getAttribute("data-md")), "skip");
      const done = () => document.getElementById("slot").getAttribute("data-md") === "done";
      await tab.evaluate((u) => window.swap(u), `${server.imageOrigin}/img/screenshot2.png`);
      await tab.waitForFunction(done);
      await tab.evaluate((u) => window.swap(u), `${server.imageOrigin}/img/screenshot.png?failfirst`);
      await tab.waitForFunction(done);
      expectDimmed(await shown(tab, "#slot"), "screenshot.png", BLACK);
      await tab.close();
    });

    test("an animated PNG is left as it is", async () => {
      await browser.storage({});
      const tab = await open("animated");
      await settle(tab);
      assert.deepEqual(await original(tab, "#anim"), { state: "skip", src: "http:", opacity: "1" });
      await tab.close();
    });

    test("site switched off: originals, nothing hidden", async () => {
      await browser.storage({ disabled: ["127.0.0.1"] });
      const tab = await open("feed");
      await tab.waitForFunction(() => document.documentElement.hasAttribute("data-md-off"));
      assert.equal(await tab.$eval(".post img", (el) => getComputedStyle(el).opacity), "1");
      assert.equal(await tab.$eval(".post img", (el) => el.hasAttribute("data-md")), false);
      await tab.close();
    });

    test("red filter: the core runs with red-channel glare", async () => {
      await browser.storage({ redFilter: true });
      const tab = await open("reuse");
      await settle(tab);
      expectDimmed(await shown(tab, "#slot"), "screenshot.png", BLACK, true);
      await tab.close();
    });

    test("strict page CSP (img-src 'self', as on HN): the content script's image still loads", async () => {
      await browser.storage({});
      const tab = await open("strict");
      await settle(tab);
      expectDimmed(await shown(tab, "img"), "screenshot.png", BLACK);
      assert.deepEqual(browser.errors, []);
      await tab.close();
    });
  });
}
