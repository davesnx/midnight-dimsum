export declare const version: string;

export type Transform =
  | "textInvert" | "textInvertNoCap" | "whites" | "night" | "auto" | "matte" | "rolloff"
  | "invertRange" | "chromiumHsl" | "cssInvertHue" | "cssBrightness" | "none";

export declare const TRANSFORMS: readonly Transform[];
export declare const THEMES: Readonly<Record<string, { bg: string; text: string }>>;

export interface Options {
  /** Built-in page theme; default "x-lights-out". */
  theme?: "x-lights-out" | "x-dim" | "reddit" | "hn-dark" | "shiori";
  /** Page background, "#rrggbb" (overrides theme). */
  bg?: string;
  /** Page text colour, "#rrggbb" (overrides theme). */
  text?: string;
  /** Where a photo's highlights land, as CSS brightness() of white. Default 0.6. */
  white?: number;
  /** White level for an image that is mostly light. Default 0.4. */
  whiteMostly?: number;
  /** The least a dark photo is dimmed, as CSS brightness(). Default 0.8. */
  darkMax?: number;
  /** Measure glare on the red channel (OS red filter on). Default false. */
  redFilter?: boolean;
  /** Default "textInvert". */
  transform?: Transform;
}

export interface Image {
  width: number;
  height: number;
  /** RGBA8, rows top to bottom, straight alpha. */
  data: Uint8Array | Uint8ClampedArray;
}

export interface Info {
  /** Transform actually applied (differs only for "auto"). */
  applied: Transform;
  gain?: number;
  /** Share of the image inverted as a text zone. */
  textZone?: number;
  lightShare?: number;
  /** White level used, as CSS brightness(). */
  level?: number;
}

/** Load the wasm. Node reads it from disk; browsers fetch it next to the module. */
export declare function init(wasm?: BufferSource | Response | URL | WebAssembly.Module): Promise<void>;

export declare class Dimmer {
  constructor(options?: Options);
  processInPlace(image: Image): Info;
  process(image: Image): { width: number; height: number; data: Uint8ClampedArray; info: Info };
  free(): void;
}

export declare function dim(image: Image, options?: Options):
  { width: number; height: number; data: Uint8ClampedArray; info: Info };
