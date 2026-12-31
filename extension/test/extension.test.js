import assert from "node:assert/strict";
import { after, before, describe, test } from "node:test";
import { readFileSync } from "node:fs";
import { Engine, initSync } from "../../packages/midnight-dimsum/wasm/midnight_dimsum_js.js";
import { bounded, launchChromium } from "./browsers.js";
import { BLACK, DIM, IMAGES, OVERLAY, serve } from "./fixtures.js";

initSync({ module: readFileSync(new URL("../../packages/midnight-dimsum/wasm/midnight_dimsum_js_bg.wasm", import.meta.url)) });
const engine = new Engine();

for (const [name, launch] of [
  ["chromium", launchChromium],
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

    async function open(page, origin = server.origin) {
      const tab = await bounded(browser.context.newPage(), "opening a tab");
      tab.on("console", (m) => m.type() === "error" && browser.errors.push(`${page}: ${m.text()}`));
      tab.on("pageerror", (e) => browser.errors.push(`${page}: ${e.message}`));
      await tab.addInitScript(() => {
        window.__flashes = [];
        window.__removed = 0;
        const shown = (el) => (el.localName === "img" ? getComputedStyle(el).content : el.style.backgroundImage);
        const tick = () => {
          for (const el of document.querySelectorAll('[data-expect="dim"]')) {
            if (getComputedStyle(el).opacity === "0") continue;
            if (!/data:/.test(shown(el))) window.__flashes.push(shown(el).slice(0, 80) || el.currentSrc);
          }
          requestAnimationFrame(tick);
        };
        requestAnimationFrame(tick);
        new MutationObserver((list) => {
          for (const m of list) {
            if (m.oldValue !== null && !m.target.hasAttribute("data-md")) window.__removed++;
            if (m.target.getAttribute("data-expect") !== "dim") continue;
            if (m.target.getAttribute("data-md") === "done" && !/data:/.test(shown(m.target)))
              window.__flashes.push("done without the dimmed image");
          }
        }).observe(document, { subtree: true, attributes: true, attributeFilter: ["data-md"], attributeOldValue: true });
      });
      await tab.goto(`${origin}/${page}.html`, { waitUntil: "domcontentloaded" });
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

    async function state(tab, selector) {
      return tab.$eval(selector, (el) => el.getAttribute("data-md"));
    }

    async function shown(tab, selector) {
      return tab.$eval(selector, async (el) => {
        const css = el.localName === "img" ? getComputedStyle(el).content : el.style.backgroundImage;
        const url = /url\("(data:[^"]*)"\)/.exec(css)?.[1] ?? (/^data:/.test(el.currentSrc) ? el.currentSrc : undefined);
        if (!url) return { state: el.getAttribute("data-md"), url: css.slice(0, 80) };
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
        painted: el.localName === "img" ? getComputedStyle(el).content : el.style.backgroundImage.slice(0, 12),
        opacity: getComputedStyle(el).opacity,
      }));
    }

    const ORIGINAL_IMG = { state: "skip", painted: "normal", opacity: "1" };

    function expectDimmed(got, image, page) {
      const { width, height, data } = IMAGES[image];
      const want = new Uint8Array(data);
      engine.setPage(page.bg, page.text);
      engine.dim(width, height, want, "latest").free();
      assert.equal(got.state, "done", image);
      assert.match(got.url, /^data:/, image);
      assert.deepEqual([got.width, got.height], [width, height], image);
      const bytes = Buffer.from(got.b64, "base64");
      let differ = 0;
      for (let i = 0; i < bytes.length; i++) if (bytes[i] !== want[i]) differ++;
      assert.equal(differ, 0, `${image}: ${differ} bytes differ from the core's output`);
      assert.notDeepEqual(bytes, IMAGES[image].data, `${image} is unchanged`);
    }

    async function debugButton(tab, label) {
      const cdp = await browser.context.newCDPSession(tab);
      try {
        const { root } = await cdp.send("DOM.getDocument", { depth: -1, pierce: true });
        const find = (n) =>
          n.nodeName === "BUTTON" && (!label || n.children?.[0]?.nodeValue === label)
            ? n
            : [...(n.children ?? []), ...(n.shadowRoots ?? [])].reduce((f, c) => f ?? find(c), null);
        const html = root.children.find((n) => n.localName === "html");
        const host = html.children?.find((n) => n.localName === "midnight-dimsum");
        const node = host && find(host);
        if (!node) return null;
        const box = await cdp.send("DOM.getBoxModel", { nodeId: node.nodeId }).catch(() => null);
        if (!box) return null;
        const [left, top, right, , , bottom] = box.model.border;
        return { text: node.children?.[0]?.nodeValue, left, top, right, bottom, x: (left + right) / 2, y: (top + bottom) / 2 };
      } finally {
        await cdp.detach();
      }
    }

    async function waitButton(tab, ready, label) {
      for (let i = 0; i < 50; i++) {
        const got = await debugButton(tab, label);
        if (got && ready(got)) return got;
        await tab.waitForTimeout(100);
      }
      throw new Error(`debug button: ${JSON.stringify(await debugButton(tab))}`);
    }

    async function expectCorner(tab, button, selector) {
      const rect = await tab.$eval(selector, (el) => el.getBoundingClientRect().toJSON());
      assert.ok(button.right <= rect.right && button.right > rect.right - 20, `right ${button.right} vs ${rect.right}`);
      assert.ok(button.top >= rect.top && button.top < rect.top + 20, `top ${button.top} vs ${rect.top}`);
      assert.equal(await tab.evaluate(([x, y]) => document.elementFromPoint(x, y).localName, [button.x, button.y]), "midnight-dimsum");
    }

    async function scrollThrough(tab) {
      await tab.evaluate(async () => {
        for (let y = 0; y <= document.body.scrollHeight; y += 500) {
          window.scrollTo(0, y);
          await new Promise((r) => setTimeout(r, 50));
        }
      });
    }

    test("dark feed: every large image is the core's output, none shows first, icons stay", { timeout: 120000 }, async () => {
      await browser.storage({});
      const tab = await open("feed");
      await scrollThrough(tab);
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
      for (const selector of ['img[data-expect="skip"]', "#art", 'img[width="96"]', ".avatar img"])
        assert.deepEqual(await original(tab, selector), ORIGINAL_IMG, selector);
      assert.equal(await state(tab, "#badge"), "skip");
      const sources = await tab.$$eval("img", (els) => els.map((el) => el.src).filter((s) => s && !s.startsWith("http")));
      assert.deepEqual(sources, [], "the page's src attributes are untouched");
      const sizes = await tab.$$eval("[data-w]", (els) =>
        els.map((el) => [Number(el.dataset.w), el.getBoundingClientRect().width]),
      );
      for (const [want, got] of sizes) assert.equal(got, want);
      assert.deepEqual(await tab.evaluate(() => window.__flashes), []);
      assert.deepEqual(browser.errors, []);
      await bounded(tab.close(), "closing the tab");
    });

    test("switching themes restores and reprocesses the same image without reloading", async () => {
      await browser.storage({});
      const tab = await open("light");
      await settle(tab);
      await tab.evaluate(() => {
        document.body.style.cssText = "background:#15202b;color:#f7f9f9";
      });
      await tab.waitForFunction(() => document.querySelector("img").dataset.md === "done", null, { timeout: 20000 });
      expectDimmed(await shown(tab, "img"), "screenshot.png", DIM);
      await tab.evaluate(() => document.body.removeAttribute("style"));
      await tab.waitForFunction(() => document.querySelector("img").dataset.md === "skip", null, { timeout: 20000 });
      assert.deepEqual(await original(tab, "img"), ORIGINAL_IMG);
      await bounded(tab.close(), "closing the tab");
    });

    test("light page: images stay as they are", { timeout: 120000 }, async () => {
      await browser.storage({});
      const tab = await open("light");
      await settle(tab);
      assert.deepEqual(await original(tab, "img"), ORIGINAL_IMG);
      await bounded(tab.close(), "closing the tab");
    });

    test("a reused <img> gets its new image dimmed, with no frame of the original", { timeout: 120000 }, async () => {
      await browser.storage({});
      const tab = await open("reuse");
      await settle(tab);
      expectDimmed(await shown(tab, "#slot"), "screenshot.png", BLACK);
      await tab.evaluate((u) => window.swap(u), `${server.imageOrigin}/img/screenshot2.png?delay=600`);
      await tab.waitForFunction(() => document.getElementById("slot").getAttribute("data-md") === "done");
      expectDimmed(await shown(tab, "#slot"), "screenshot2.png", BLACK);
      assert.deepEqual(await tab.evaluate(() => window.__flashes), []);
      await bounded(tab.close(), "closing the tab");
    });

    test("data-md removed by the page: the image does not stay hidden", { timeout: 120000 }, async () => {
      await browser.storage({});
      const tab = await open("reuse");
      await settle(tab);
      await tab.evaluate(() => document.getElementById("slot").removeAttribute("data-md"));
      await tab.waitForFunction(() => document.getElementById("slot").getAttribute("data-md") === "done", null, {
        timeout: 3000,
      });
      expectDimmed(await shown(tab, "#slot"), "screenshot.png", BLACK);
      await bounded(tab.close(), "closing the tab");
    });

    test("style-only writes (an animation) neither restart nor hide the images", { timeout: 120000 }, async () => {
      await browser.storage({});
      const tab = await open("animate");
      await settle(tab, 10000);
      await tab.waitForTimeout(1000);
      expectDimmed(await shown(tab, "#moving"), "screenshot.png", BLACK);
      expectDimmed(await shown(tab, "#sliding"), "photo.png", BLACK);
      assert.deepEqual(await original(tab, "#icon"), ORIGINAL_IMG);
      assert.equal(await tab.evaluate(() => window.__removed), 0);
      assert.deepEqual(await tab.evaluate(() => window.__flashes), []);
      await bounded(tab.close(), "closing the tab");
    });

    test("a stalled image is shown after the load timeout", { timeout: 120000 }, async () => {
      await browser.storage({});
      const tab = await open("stall");
      await settle(tab, 15000);
      const got = await original(tab, "#stalled");
      assert.deepEqual([got.state, got.opacity], ["skip", "1"]);
      await bounded(tab.close(), "closing the tab");
    });

    test("a failed fetch is not cached: the same image is dimmed the next time", { timeout: 120000 }, async () => {
      await browser.storage({});
      const tab = await open("retry");
      await settle(tab);
      assert.equal(await state(tab, "#slot"), "skip");
      const done = () => document.getElementById("slot").getAttribute("data-md") === "done";
      await tab.evaluate((u) => window.swap(u), `${server.imageOrigin}/img/screenshot2.png`);
      await tab.waitForFunction(done);
      await tab.evaluate((u) => window.swap(u), `${server.imageOrigin}/img/screenshot.png?failfirst`);
      await tab.waitForFunction(done);
      expectDimmed(await shown(tab, "#slot"), "screenshot.png", BLACK);
      await bounded(tab.close(), "closing the tab");
    });

    test("an animated PNG is left as it is", { timeout: 120000 }, async () => {
      await browser.storage({});
      const tab = await open("animated");
      await settle(tab);
      assert.deepEqual(await original(tab, "#anim"), ORIGINAL_IMG);
      await bounded(tab.close(), "closing the tab");
    });

    test("settings tab manages the originating site, global dimming and developer settings", async () => {
      await browser.storage({});
      const tab = await open("colours");
      await settle(tab);
      await tab.bringToFront();
      const pending = browser.context.waitForEvent("page");
      await browser.context.serviceWorkers()[0].evaluate(async () => {
        const [source] = await chrome.tabs.query({ active: true, currentWindow: true });
        await openSettings(source);
      });
      const settings = await pending;
      await settings.waitForSelector("#host:not(:empty)");
      assert.equal(await settings.textContent("#host"), "127.0.0.1");
      assert.match(await settings.textContent("#counts"), /^[1-9]\d* dimmed/);
      await settings.selectOption("#selectedOnly", "selected");
      await settings.waitForSelector("#site:not(:checked)");
      await settings.check("#site");
      await settings.getByRole("radio", { name: "Strong" }).check();
      await settings.check("#devMode");
      await Promise.all([tab.waitForEvent("load"), settings.click("#reload")]);
      await settle(tab);
      assert.equal(await state(tab, "#body"), "done");
      await settings.uncheck("#enabled");
      await settings.waitForSelector("#site:disabled");
      await tab.reload();
      await tab.waitForSelector("html[data-md-off]");
      await settings.reload();
      await settings.waitForSelector("#host:not(:empty)");
      assert.equal(await settings.getByRole("radio", { name: "Strong" }).isChecked(), true);
      assert.equal(await settings.isChecked("#devMode"), true);
      await settings.check("#enabled");
      await settings.click("#sites button");
      await settings.waitForSelector("#site:not(:checked)");
      await tab.reload();
      await tab.waitForSelector("html[data-md-off]");
      await tab.close();
      await settings.waitForSelector("#site:disabled");
      await settings.close();
    });

    test("site switched off: originals, nothing hidden", { timeout: 120000 }, async () => {
      await browser.storage({ disabled: ["127.0.0.1"] });
      const tab = await open("feed");
      await tab.waitForFunction(() => document.documentElement.hasAttribute("data-md-off"));
      assert.equal(await tab.$eval(".post img", (el) => getComputedStyle(el).opacity), "1");
      assert.equal(await tab.$eval(".post img", (el) => el.hasAttribute("data-md")), false);
      await bounded(tab.close(), "closing the tab");
    });

    test("one image uses local backgrounds and text colours even inside links", { timeout: 120000 }, async () => {
      await browser.storage({ redFilter: true });
      const tab = await open("colours");
      await settle(tab);
      assert.deepEqual(await original(tab, "#light"), ORIGINAL_IMG);
      expectDimmed(await shown(tab, "#body"), "text.png", BLACK);
      expectDimmed(await shown(tab, "#linked"), "text.png", { bg: "#333333", text: "#c0d8ff" });
      expectDimmed(await shown(tab, "#local"), "text.png", { bg: "#000000", text: "#c0d8ff" });
      await bounded(tab.close(), "closing the tab");
    });

    test("strict page CSP (img-src 'self', as on HN): dimmed, or the originals when data: is blocked", { timeout: 120000 }, async () => {
      await browser.storage({});
      const tab = await open("strict");
      await settle(tab);
      if (name === "chromium") {
        await tab.waitForTimeout(500);
        assert.deepEqual(await original(tab, "img"), ORIGINAL_IMG);
        assert.ok(await tab.$eval("img", (el) => el.naturalWidth > 0));
        assert.deepEqual(await original(tab, "#strict-bg"), { state: "skip", painted: 'url("/same/p', opacity: "1" });
      } else {
        expectDimmed(await shown(tab, "img"), "screenshot.png", BLACK);
        expectDimmed(await shown(tab, "#strict-bg"), "photo.png", BLACK);
      }
      browser.errors.length = 0;
      await bounded(tab.close(), "closing the tab");
    });

    describe("release 0.0.1 blockers", () => {
      const extensionRequests = (match) =>
        server.requests.filter((r) => !r.fromPage && r.url.includes(match));

      test("the extension's request carries the cookies a fetch by the page would carry", { timeout: 120000 }, async () => {
        await browser.storage({});
        const imageHost = new URL(server.imageOrigin).hostname;
        await browser.context.addCookies([
          { name: "cross", value: "1", domain: imageHost, path: "/", sameSite: "Lax" },
          { name: "own", value: "1", domain: "127.0.0.1", path: "/", sameSite: "Lax" },
        ]);
        const tab = await open("nocors");
        await settle(tab);
        await tab.evaluate(async (u) => {
          for (const url of [`${u}/img/screenshot.png?nocors&page`, "/same/screenshot.png?page"])
            await fetch(url, { mode: "cors", credentials: "same-origin" }).catch(() => {});
        }, server.imageOrigin);
        const cookies = (match) => server.requests.filter((r) => !r.fromPage && r.url.includes(match)).map((r) => r.cookie);
        const sameOrigin = cookies("/same/screenshot.png?cookies");
        assert.ok(sameOrigin.length > 0, "the same-origin image was fetched");
        assert.deepEqual([...new Set(sameOrigin)], cookies("/same/screenshot.png?page"));
        assert.deepEqual([...new Set(cookies("?nocors&page"))], [null]);
        assert.deepEqual([...new Set(cookies("/img/screenshot.png?nocors").filter((c) => c !== null))], []);
        await browser.context.clearCookies();
        await bounded(tab.close(), "closing the tab");
      });

      test("an image without CORS stays as it is, and the page can read nothing new", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("nocors");
        await settle(tab);
        const read = await tab.$eval("#n", async (el) => {
          const out = [];
          const c = document.createElement("canvas").getContext("2d");
          for (const url of [el.currentSrc, /url\("([^"]*)"\)/.exec(getComputedStyle(el).content)?.[1]]) {
            if (!url) continue;
            try {
              const img = new Image();
              img.src = url;
              await img.decode();
              c.drawImage(img, 0, 0);
              out.push(Array.from(c.getImageData(0, 0, 1, 1).data));
            } catch (e) {
              out.push(e.name);
            }
          }
          return out;
        });
        assert.deepEqual(read, ["SecurityError"]);
        assert.deepEqual(await original(tab, "#n"), ORIGINAL_IMG);
        expectDimmed(await shown(tab, "#y"), "screenshot.png", BLACK);
        await bounded(tab.close(), "closing the tab");
      });

      test("a stalled re-fetch ends with the originals shown", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("stallext");
        await settle(tab, 30000);
        assert.deepEqual(await original(tab, "#si"), ORIGINAL_IMG);
        assert.equal(await tab.$eval("#sb", (el) => [el.getAttribute("data-md"), getComputedStyle(el).opacity].join()), "skip,1");
        await bounded(tab.close(), "closing the tab");
      });

      test("a background the page's CSP blocks is never fetched", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("cspbg");
        await settle(tab, 15000);
        assert.equal(await state(tab, "#secret"), "skip");
        assert.deepEqual(extensionRequests("?secret"), []);
        browser.errors.length = 0;
        await bounded(tab.close(), "closing the tab");
      });

      test("images in editable content are left alone", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("editable");
        await settle(tab);
        assert.deepEqual(await original(tab, "#e"), ORIGINAL_IMG);
        assert.doesNotMatch(await tab.$eval("#editor", (el) => el.innerHTML), /data:image|content:/);
        await bounded(tab.close(), "closing the tab");
      });

      test("a background rewritten with its original URL stays dimmed", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("animate");
        await settle(tab, 10000);
        await tab.evaluate((u) => {
          document.getElementById("sliding").setAttribute("style", `background-image: url("${u}"); transform: translateX(1px)`);
        }, `${server.imageOrigin}/img/photo.png?sliding`);
        await tab.waitForTimeout(300);
        expectDimmed(await shown(tab, "#sliding"), "photo.png", BLACK);
        await bounded(tab.close(), "closing the tab");
      });

      test("a <source> changed after done gets the new image dimmed", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("pictureswap");
        await settle(tab);
        expectDimmed(await shown(tab, "#p"), "screenshot.png", BLACK);
        await tab.evaluate((u) => {
          document.getElementById("s").srcset = u;
        }, `${server.imageOrigin}/img/screenshot2.png?pic`);
        await tab.waitForFunction(() => {
          const p = document.getElementById("p");
          return p.getAttribute("data-md") === "done" && p.currentSrc.includes("screenshot2");
        });
        expectDimmed(await shown(tab, "#p"), "screenshot2.png", BLACK);
        await bounded(tab.close(), "closing the tab");
      });

      test("a page's load handler that compares src runs once, no loop", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("progressive");
        await settle(tab);
        await tab.waitForTimeout(2000);
        assert.equal(await tab.evaluate(() => window.loads), 2);
        expectDimmed(await shown(tab, "#p"), "photo.png", BLACK);
        await bounded(tab.close(), "closing the tab");
      });

      test("a page that puts its src back never sees it change", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("guard");
        await settle(tab);
        await tab.waitForTimeout(1000);
        assert.equal(await tab.evaluate(() => window.rewrites), 0);
        expectDimmed(await shown(tab, "#g"), "screenshot.png", BLACK);
        await bounded(tab.close(), "closing the tab");
      });

      test("site switched off and the page clears <html> attributes: nothing hidden", { timeout: 120000 }, async () => {
        await browser.storage({ disabled: ["127.0.0.1"] });
        const tab = await open("offroot");
        await tab.waitForSelector("#late", { state: "attached" });
        await tab.waitForTimeout(500);
        for (const id of ["#o", "#late"])
          assert.equal(await tab.$eval(id, (el) => getComputedStyle(el).opacity), "1", id);
        await bounded(tab.close(), "closing the tab");
      });

      test("printing shows the images never reached", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("print");
        await settle(tab);
        await tab.emulateMedia({ media: "print" });
        assert.equal(await tab.$eval("#far", (el) => getComputedStyle(el).opacity), "1");
        await tab.emulateMedia({ media: "screen" });
        await bounded(tab.close(), "closing the tab");
      });

      test("the page's sizes keep driving the layout", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("sizes");
        await settle(tab);
        assert.equal(await state(tab, "#z"), "done");
        await tab.setViewportSize({ width: 600, height: 600 });
        await tab.waitForTimeout(300);
        assert.equal(await tab.$eval("#z", (el) => el.getBoundingClientRect().width), 300);
        await tab.setViewportSize({ width: 1280, height: 720 });
        await bounded(tab.close(), "closing the tab");
      });

      test("the text colour comes from where the image sits, not from the background's element", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("textcolour");
        await settle(tab);
        expectDimmed(await shown(tab, "#t"), "screenshot.png", BLACK);
        await bounded(tab.close(), "closing the tab");
      });

      test("hover tint on the post (as on X): the image stays visible during and after hover", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("xhover");
        await settle(tab);
        await tab.evaluate(() => {
          window.__hidden = 0;
          const tick = () => {
            if (getComputedStyle(document.getElementById("xbg")).opacity === "0") window.__hidden++;
            requestAnimationFrame(tick);
          };
          requestAnimationFrame(tick);
        });
        for (let i = 0; i < 3; i++) {
          await tab.hover("#xbg");
          await tab.waitForTimeout(800);
          await tab.mouse.move(1000, 700);
          await tab.waitForTimeout(800);
        }
        assert.equal(await tab.evaluate(() => window.__hidden), 0, "frames with the image hidden");
        assert.equal(await tab.evaluate(() => window.__removed), 0);
        assert.deepEqual(await tab.evaluate(() => window.__flashes), []);
        expectDimmed(await shown(tab, "#xbg"), "photo.png", BLACK);
        await bounded(tab.close(), "closing the tab");
      });

      test("a downscaled background drawn at its own size is left as it is", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("bigbg");
        await settle(tab);
        assert.equal(await tab.$eval("#big", (el) => [el.getAttribute("data-md"), el.style.backgroundImage.slice(5, 9)].join()), "skip,http");
        await bounded(tab.close(), "closing the tab");
      });

      test("a re-fetch that returns another picture is not used", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("hotlink");
        await settle(tab);
        assert.deepEqual(await original(tab, "#h"), ORIGINAL_IMG);
        await bounded(tab.close(), "closing the tab");
      });

      test("an APNG with a large chunk before acTL is left as it is", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("animatedlate");
        await settle(tab);
        assert.deepEqual(await original(tab, "#late"), ORIGINAL_IMG);
        await bounded(tab.close(), "closing the tab");
      });

      test("a background URL with $& and $' comes back unchanged", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("dollar");
        await settle(tab);
        assert.equal(await state(tab, "#dollar"), "done");
        await tab.hover("#dollar");
        const button = await waitButton(tab, (b) => b.text === "dimmed");
        await tab.mouse.click(button.x, button.y);
        await waitButton(tab, (b) => b.text === "original");
        const url = await tab.$eval("#dollar", (el) => el.style.backgroundImage);
        assert.ok(url.endsWith(`photo.png?d=$&$')`) || url.endsWith(`photo.png?d=$&$'")`), url);
        await bounded(tab.close(), "closing the tab");
      });

      test("a page that strips data-md every time: no loop, the image ends visible", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("strip");
        await tab.waitForTimeout(3000);
        const got = await tab.$eval("#x", (el) => getComputedStyle(el).opacity);
        assert.equal(got, "1");
        assert.ok(server.requests.filter((r) => !r.fromPage && r.url.includes("?strip")).length <= 6);
        await bounded(tab.close(), "closing the tab");
      });

      test("a page that keeps removing our style: no loop, the original stays", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("stylereset");
        await settle(tab);
        await tab.waitForTimeout(1000);
        assert.deepEqual(await original(tab, "#c"), ORIGINAL_IMG);
        await bounded(tab.close(), "closing the tab");
      });

      test("an XHTML page: images are not hidden", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("xhtml");
        await tab.waitForTimeout(1000);
        assert.equal(await tab.$eval("#xh", (el) => getComputedStyle(el).opacity), "1");
        await bounded(tab.close(), "closing the tab");
      });

      test("debug button (as on X): the original in place of the dimmed image, and back, without the page's link or handlers", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("xhover");
        await settle(tab);
        await tab.evaluate(() => {
          window.__events = [];
          const a = document.querySelector("a");
          for (const t of [window, document, document.body, document.getElementById("tweet"), a])
            for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click"])
              for (const capture of [true, false]) t.addEventListener(type, () => window.__events.push(type), capture);
        });
        assert.equal(await debugButton(tab), null);
        await tab.hover("#xbg");
        let button = await waitButton(tab, (b) => b.text === "dimmed");
        await expectCorner(tab, button, "#xbg");
        await tab.mouse.click(button.x, button.y);
        button = await waitButton(tab, (b) => b.text === "original");
        const got = await shown(tab, "#xbg");
        assert.equal(got.state, "done");
        assert.match(got.url, /^url\("http:\/\/[^"]*\/img\/photo\.png\?xhover"\)$/);
        assert.equal(await tab.evaluate(() => location.hash), "");
        assert.deepEqual(await tab.evaluate(() => window.__events), []);
        for (let i = 0; i < 15; i++) {
          await tab.mouse.click(button.x, button.y);
          await tab.waitForTimeout(100);
        }
        await waitButton(tab, (b) => b.text === "dimmed");
        expectDimmed(await shown(tab, "#xbg"), "photo.png", BLACK);
        assert.equal(await tab.evaluate(() => location.hash), "");
        assert.deepEqual(await tab.evaluate(() => window.__events), []);
        assert.equal(await tab.evaluate(() => window.__removed), 0);
        await bounded(tab.close(), "closing the tab");
      });

      test("developer reporting copies original pixels before opening a GitHub draft", async () => {
        await browser.storage({ devMode: true });
        const tab = await open("reuse");
        await settle(tab);
        await tab.hover("#slot");
        const button = await waitButton(tab, () => true, "Report");
        const cdp = await browser.context.newCDPSession(tab);
        let contextId;
        cdp.on("Runtime.executionContextCreated", ({ context }) => {
          if (context.origin.startsWith("chrome-extension://")) contextId = context.id;
        });
        await cdp.send("Runtime.enable");
        assert.ok(contextId);
        const { exceptionDetails } = await cdp.send("Runtime.evaluate", {
          contextId,
          expression: `navigator.clipboard.write = async ([item]) => {
            const bitmap = await createImageBitmap(await item.getType("image/png"));
            const ctx = new OffscreenCanvas(bitmap.width, bitmap.height).getContext("2d");
            ctx.drawImage(bitmap, 0, 0);
            document.body.dataset.copied = ctx.getImageData(10, 10, 1, 1).data.join();
          }`,
        });
        assert.equal(exceptionDetails, undefined);
        const worker = browser.context.serviceWorkers()[0];
        const create = await worker.evaluateHandle(() => chrome.tabs.create);
        await worker.evaluate(() => {
          chrome.tabs.create = async ({ url }) => chrome.storage.local.set({ draft: url });
        });
        try {
          await tab.mouse.click(button.x, button.y);
          await waitButton(tab, () => true, "Paste in GitHub");
          assert.equal(await tab.evaluate(() => document.body.dataset.copied), "255,255,255,255");
          const { draft } = await worker.evaluate(() => chrome.storage.local.get("draft"));
          assert.equal(draft, "https://github.com/davesnx/midnight-dimsum/issues/new?title=Image+report");
        } finally {
          await worker.evaluate((fn) => { chrome.tabs.create = fn; }, create);
          await create.dispose();
          await cdp.detach();
          await tab.close();
        }
      });

      test("debug button on an <img>: the original survives a resize, and toggles are not page changes", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("reuse");
        await settle(tab);
        await tab.hover("#slot");
        let button = await waitButton(tab, (b) => b.text === "dimmed");
        assert.equal(await debugButton(tab, "Report"), null);
        await expectCorner(tab, button, "#slot");
        await tab.mouse.click(button.x, button.y);
        button = await waitButton(tab, (b) => b.text === "original");
        assert.deepEqual(await original(tab, "#slot"), { ...ORIGINAL_IMG, state: "done" });
        await tab.setViewportSize({ width: 900, height: 700 });
        await tab.waitForTimeout(300);
        assert.deepEqual(await original(tab, "#slot"), { ...ORIGINAL_IMG, state: "done" });
        await tab.setViewportSize({ width: 1280, height: 720 });
        for (let i = 0; i < 15; i++) {
          await tab.mouse.click(button.x, button.y);
          await tab.waitForTimeout(100);
        }
        await waitButton(tab, (b) => b.text === "dimmed");
        expectDimmed(await shown(tab, "#slot"), "screenshot.png", BLACK);
        assert.equal(await tab.evaluate(() => window.__removed), 0);
        await bounded(tab.close(), "closing the tab");
      });

      test("debug button follows the image under the pointer while the page scrolls", { timeout: 120000 }, async () => {
        await browser.storage({});
        const tab = await open("feed");
        await scrollThrough(tab);
        await settle(tab);
        await tab.evaluate(() => window.scrollTo(0, 0));
        await tab.hover("#photo-bg");
        await expectCorner(tab, await waitButton(tab, () => true), "#photo-bg");
        const before = await tab.$eval("#photo-bg", (el) => el.getBoundingClientRect().top);
        await tab.mouse.wheel(0, 150);
        await tab.waitForFunction((y) => document.getElementById("photo-bg").getBoundingClientRect().top < y - 100, before);
        const top = await tab.$eval("#photo-bg", (el) => el.getBoundingClientRect().top);
        await expectCorner(tab, await waitButton(tab, (b) => b.top < top + 20), "#photo-bg");
        await bounded(tab.close(), "closing the tab");
      });

      if (name === "chromium")
        test("back/forward cache: an image waiting when the page was left is shown after Back", { timeout: 120000 }, async () => {
          await browser.storage({});
          const tab = await open("away");
          await tab.waitForFunction(() => document.getElementById("slow").complete);
          await tab.waitForTimeout(200);
          await tab.goto(`${server.origin}/light.html`);
          await tab.waitForTimeout(3000);
          await tab.goBack({ waitUntil: "commit" });
          await tab.waitForFunction(
            () => {
              const el = document.getElementById("slow");
              return el.hasAttribute("data-md") && getComputedStyle(el).opacity !== "0";
            },
            null,
            { timeout: 20000 },
          );
          await bounded(tab.close(), "closing the tab");
        });
    });
  });
}
