package dev.sancho.midnightdimsum

/** Midnight Dimsum on RGBA8 byte arrays. Colours are 0xRRGGBB. */
object MidnightDimsum {
    init {
        System.loadLibrary("midnight_dimsum_android")
    }

    /** The page colours of the Rust `Settings::default()`. */
    const val DEFAULT_BACKGROUND = 0x000000
    const val DEFAULT_TEXT = 0xe7e9ea
    const val DEFAULT_BRIGHTNESS = 0.6

    /** Darkens [rgba] in place. [brightness] sets the photo highlight target and inverted text ceiling (0 to 1). */
    @JvmStatic
    external fun dim(
        width: Int,
        height: Int,
        rgba: ByteArray,
        background: Int = DEFAULT_BACKGROUND,
        text: Int = DEFAULT_TEXT,
        brightness: Double = DEFAULT_BRIGHTNESS,
        redFilter: Boolean = false,
    )

    /** Image rectangles in a screenshot of a page of colour [background], as x, y, w, h quadruples. */
    @JvmStatic
    external fun findImages(width: Int, height: Int, rgba: ByteArray, background: Int): IntArray
}
