// Minimal PAM (P7, RGB_ALPHA, maxval 255) reader and writer.

import { readFileSync, writeFileSync } from "node:fs";

export function readPam(path) {
  const buf = readFileSync(path);
  const end = buf.indexOf("ENDHDR\n") + 7;
  const header = buf.subarray(0, end).toString();
  const field = (k) => Number(header.match(new RegExp(`^${k} (\\d+)`, "m"))?.[1]);
  if (field("DEPTH") !== 4) throw new Error(`${path}: need RGBA`);
  const width = field("WIDTH");
  const height = field("HEIGHT");
  return { width, height, data: new Uint8ClampedArray(buf.buffer, buf.byteOffset + end, width * height * 4) };
}

export function writePam(path, { width, height, data }) {
  const header = `P7\nWIDTH ${width}\nHEIGHT ${height}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n`;
  writeFileSync(path, Buffer.concat([Buffer.from(header), Buffer.from(data.buffer, data.byteOffset, data.length)]));
}
