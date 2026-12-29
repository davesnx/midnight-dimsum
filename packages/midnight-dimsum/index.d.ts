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
  redFilter?: boolean;
  /** Overwrite the input pixels instead of returning a copy. Default false. */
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

export type Result<A, E> =
  | { status: "ok"; value: A }
  | { status: "error"; error: E };

type SettingsError =
  | { _tag: "InvalidBrightness"; message: string; brightness: number }
  | { _tag: "InvalidColor"; message: string; color: string };

export type PixelError = SettingsError
  | { _tag: "InvalidDimensions"; message: string; width: number; height: number }
  | { _tag: "InvalidBuffer"; message: string; expected: number; actual: number };

export type ImageError = SettingsError
  | { _tag: "ImageTooLarge"; message: string; limit: number; unit: "bytes" | "pixels" }
  | { _tag: "UnsupportedFormat"; message: string }
  | { _tag: "ReadError"; message: string; cause: unknown }
  | { _tag: "DecodeError"; message: string; cause: unknown }
  | { _tag: "EncodeError"; message: string; cause: unknown };

export type DimsumError = PixelError | ImageError;
export interface ProcessedImage extends Image {
  data: Uint8Array;
  info: Info;
}

export declare function pixels(
  data: Image["data"],
  options: Options & Pick<Image, "width" | "height">,
): Result<ProcessedImage, PixelError>;

export declare function image(
  input: string | Uint8Array | AsyncIterable<Uint8Array>,
  options?: Omit<Options, "inPlace">,
): Promise<Result<import("node:buffer").Buffer, ImageError>>;
