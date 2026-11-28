export declare const version: string;
export declare const THEMES: Readonly<Record<string, { bg: string; text: string }>>;

export interface Image {
  width: number;
  height: number;
  /** RGBA8, rows top to bottom, straight alpha. A Buffer works too. */
  data: Uint8Array | Uint8ClampedArray;
}

export interface Options {
  /** Page background, "#rrggbb". Default "#000000". */
  bg?: string;
  /** Page text colour, "#rrggbb". Default "#e7e9ea". */
  text?: string;
  /** A built-in page instead of bg/text. */
  theme?: "x-lights-out" | "x-dim" | "reddit" | "hn-dark" | "shiori";
  /** Measure glare on the red channel (OS red filter on). Default false. */
  redFilter?: boolean;
  /** Overwrite image.data instead of returning a copy. Default false. */
  inPlace?: boolean;
}

/** What the algorithm saw. Unstable: mirrors its internals, for debugging. */
export interface Info {
  /** Share of the image inverted as text zone (absent when it is a photo). */
  textZone?: number;
  lightShare?: number;
  /** White level used, as CSS brightness(). */
  level?: number;
  /** Linear gain applied to the photo part. */
  gain?: number;
}

export declare function dim(image: Image, options?: Options):
  { width: number; height: number; data: Uint8Array; info: Info };
