// The page an image sits on. Every target is relative to the page, not to
// absolute luminance: the eye is adapted to the page, so the page decides
// what counts as glare.

import {
  DECODE,
  glareLuminance,
  linearToOklab,
  parseHex,
  toe,
  srgbToLinear,
} from "./color.js";

/** Dark themes of the apps we care about (background, primary text). */
export const THEMES = {
  "x-lights-out": { name: "X lights out", bg: "#000000", text: "#e7e9ea" },
  "x-dim": { name: "X dim", bg: "#15202b", text: "#f7f9f9" },
  reddit: { name: "Reddit dark", bg: "#0e1113", text: "#d7dadc" },
  "hn-dark": { name: "HN (Dark Reader-ish)", bg: "#181a1b", text: "#d8d4cf" },
  shiori: { name: "Shiori dark", bg: "#0a0a0a", text: "#ededed" },
};

/**
 * @typedef {object} Settings
 * @property {string} bg          page background, "#rrggbb"
 * @property {string} text        page primary text, "#rrggbb"
 * @property {number} k           T2: image mean may be at most k x viewport mean
 * @property {"y"|"red"} lumMode  luminance used for glare targets and metrics
 * @property {number} textShare   share of the viewport covered by text (for the viewport mean)
 * @property {number} viewportFloor lower bound for the viewport mean (pure black themes)
 * @property {number} knee        roll-off knee as a fraction of the cap
 * @property {number} white       where a photo's highlights land, as a CSS brightness()
 *                                factor applied to white (0.6: white shows as brightness(.6))
 * @property {number} darkMax     the most a dark photo is kept, as a brightness() factor
 * @property {number} whiteShare  v2: share of near-white pixels that makes a "white peak"
 * @property {number} whiteKnee   v2: encoded lightness below which colours are left alone
 * @property {number} whiteMostly v2: brightness() applied to an image that is (almost) all white
 */

export const DEFAULT_SETTINGS = {
  ...THEMES["x-lights-out"],
  k: 3,
  lumMode: "y",
  textShare: 0.1,
  viewportFloor: 0.02,
  knee: 0.5,
  white: 0.6,
  darkMax: 0.8,
  whiteShare: 0.1,
  whiteKnee: 0.4,
  whiteMostly: 0.4,
};

const linearOf = (hex) => parseHex(hex).map((c) => DECODE[c]);

/** Derive everything the transforms need from the user-facing settings. */
export function makeContext(settings = DEFAULT_SETTINGS) {
  const s = { ...DEFAULT_SETTINGS, ...settings };
  const lum = glareLuminance(s.lumMode);
  const bgLin = linearOf(s.bg);
  const textLin = linearOf(s.text);
  const yBg = lum(...bgLin);
  const yText = lum(...textLin);
  const yViewport = Math.max(
    s.viewportFloor,
    yBg * (1 - s.textShare) + yText * s.textShare,
  );
  const bgLab = linearToOklab(...bgLin);
  const textLab = linearToOklab(...textLin);
  return {
    settings: s,
    lum,
    bgLin,
    textLin,
    yBg,
    yText,
    yViewport,
    // T1: no pixel brighter than the text the eye is already adapted to.
    maxY: yText,
    // T2: bounded adaptation load.
    maxMean: s.k * yViewport,
    // Linear luminance a photo's highlights are mapped to, and the largest
    // linear gain a photo gets (brightness(f) on encoded sRGB ~ f^2.2 linear).
    whiteY: srgbToLinear(s.white),
    maxGain: srgbToLinear(s.darkMax),
    bgLab: [toe(bgLab[0]), bgLab[1], bgLab[2]],
    textLab: [toe(textLab[0]), textLab[1], textLab[2]],
  };
}
