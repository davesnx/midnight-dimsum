export declare const version: string;

export interface Image {
  width: number;
  height: number;
  /** RGBA8, rows top to bottom, straight alpha. A Buffer works too. */
  data: Uint8Array | Uint8ClampedArray;
}

export interface Options {
  /** Page background behind the image, "#rrggbb". Default "#000000" (X "Lights out"). */
  background?: string;
  /** Page body text colour, "#rrggbb". Default "#e7e9ea" (X "Lights out"). */
  text?: string;
  /** Photo highlight target and inverted text ceiling, 0 to 1. Default 0.6. */
  brightness?: number;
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
