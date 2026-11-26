// Downloads a research corpus of real feed images into corpus/images and
// writes corpus/manifest.json. Reddit posts come from the Arctic Shift archive
// API (reddit.com blocks unauthenticated JSON); article hero images come from
// the og:image of Hacker News top stories, which is what a read-later app such
// as Shiori shows.
//
//   node scripts/fetch-corpus.mjs [--per-source 12]
//
// Images are for local research only; corpus/images is git-ignored.

import { mkdir, readFile, writeFile, rename, rm } from "node:fs/promises";
import { existsSync } from "node:fs";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");
const imagesDir = path.join(root, "corpus/images");
const manifestPath = path.join(root, "corpus/manifest.json");

const args = process.argv.slice(2);
const perSource = Number(args[args.indexOf("--per-source") + 1]) || 12;

// Subreddit -> what it mostly contains. The hint is only a note for whoever
// labels the image; the label itself is set in the bench.
const subreddits = {
  WhitePeopleTwitter: "tweet screenshots",
  BlackPeopleTwitter: "tweet screenshots",
  ProgrammerHumor: "memes, code screenshots",
  dataisbeautiful: "charts",
  coolguides: "infographics",
  MapPorn: "maps",
  memes: "captioned memes",
  me_irl: "memes",
  pics: "photos",
  EarthPorn: "landscape photos",
  softwaregore: "screenshots, photos of screens",
  assholedesign: "app screenshots",
  logodesign: "logos",
  comics: "comics",
};

const ua = "Mozilla/5.0 (X11; Linux x86_64) white-img-bench/0.1";
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const maxBytes = 6 * 1024 * 1024;

async function getJson(url, tries = 5) {
  for (let i = 0; i < tries; i++) {
    const res = await fetch(url, { headers: { "user-agent": ua } });
    const body = await res.json().catch(() => null);
    if (res.ok && body && body.data) return body.data;
    await sleep(3000 * (i + 1));
  }
  throw new Error(`failed: ${url}`);
}

async function download(url, file) {
  const res = await fetch(url, { headers: { "user-agent": ua } });
  if (!res.ok) throw new Error(`${res.status} ${url}`);
  const type = res.headers.get("content-type") || "";
  if (!type.startsWith("image/")) throw new Error(`not an image: ${type}`);
  const buf = Buffer.from(await res.arrayBuffer());
  if (buf.length > maxBytes) throw new Error(`too large: ${buf.length}`);
  await writeFile(file, buf);
  return type;
}

const extFromType = (type) =>
  ({ "image/jpeg": "jpg", "image/png": "png", "image/webp": "webp", "image/avif": "avif" })[
    type.split(";")[0].trim()
  ];

const extOf = (url) => {
  const m = /\.(jpe?g|png|webp|gif)(\?|$)/i.exec(url);
  return m ? m[1].toLowerCase().replace("jpeg", "jpg") : null;
};

async function redditSource(sub, hint) {
  const fields = "id,url,over_18,title,created_utc";
  const posts = await getJson(
    `https://arctic-shift.photon-reddit.com/api/posts/search?subreddit=${sub}&limit=100&fields=${fields}`,
  );
  const out = [];
  for (const p of posts) {
    if (out.length >= perSource) break;
    const ext = extOf(p.url || "");
    if (!ext || ext === "gif" || p.over_18) continue;
    const id = `reddit-${sub}-${p.id}`;
    const file = `${id}.${ext}`;
    try {
      if (!existsSync(path.join(imagesDir, file)))
        await download(p.url, path.join(imagesDir, file));
      out.push({
        id,
        file,
        source: `r/${sub}`,
        hint,
        title: p.title,
        url: p.url,
        page: `https://www.reddit.com/r/${sub}/comments/${p.id}/`,
      });
    } catch (e) {
      console.warn(`skip ${p.url}: ${e.message}`);
    }
  }
  return out;
}

async function hackerNewsSource() {
  const ids = await (
    await fetch("https://hacker-news.firebaseio.com/v0/topstories.json")
  ).json();
  const out = [];
  for (const hnId of ids.slice(0, 120)) {
    if (out.length >= perSource * 2) break;
    try {
      const item = await (
        await fetch(`https://hacker-news.firebaseio.com/v0/item/${hnId}.json`)
      ).json();
      if (!item?.url) continue;
      const ctl = AbortSignal.timeout(8000);
      const html = await (
        await fetch(item.url, { headers: { "user-agent": ua }, signal: ctl })
      ).text();
      const m =
        /<meta[^>]+property=["']og:image["'][^>]+content=["']([^"']+)["']/i.exec(
          html,
        ) ||
        /<meta[^>]+content=["']([^"']+)["'][^>]+property=["']og:image["']/i.exec(
          html,
        );
      if (!m) continue;
      const imgUrl = new URL(m[1].replace(/&amp;/g, "&"), item.url).href;
      const id = `hn-${hnId}`;
      let file = previousFiles.get(id);
      if (!file) {
        const tmp = path.join(imagesDir, `${id}.download`);
        const type = await download(imgUrl, tmp);
        const ext = extFromType(type);
        if (!ext) {
          await rm(tmp);
          continue;
        }
        file = `${id}.${ext}`;
        await rename(tmp, path.join(imagesDir, file));
      }
      out.push({
        id,
        file,
        source: "hn og:image",
        hint: "article hero image",
        title: item.title,
        url: imgUrl,
        page: item.url,
      });
    } catch (e) {
      console.warn(`skip hn ${hnId}: ${e.message}`);
    }
  }
  return out;
}

await mkdir(imagesDir, { recursive: true });
const previous = existsSync(manifestPath)
  ? JSON.parse(await readFile(manifestPath, "utf8"))
  : [];
const byId = new Map(previous.map((e) => [e.id, e]));
const previousFiles = new Map(previous.map((e) => [e.id, e.file]));

for (const [sub, hint] of Object.entries(subreddits)) {
  try {
    const got = await redditSource(sub, hint);
    got.forEach((e) => byId.set(e.id, e));
    console.log(`r/${sub}: ${got.length}`);
  } catch (e) {
    console.warn(`r/${sub}: ${e.message}`);
  }
  await sleep(2500);
}
const hn = await hackerNewsSource();
hn.forEach((e) => byId.set(e.id, e));
console.log(`hn: ${hn.length}`);

const manifest = [...byId.values()].sort((a, b) => a.id.localeCompare(b.id));
await writeFile(manifestPath, JSON.stringify(manifest, null, 2) + "\n");
console.log(`manifest: ${manifest.length} images`);
