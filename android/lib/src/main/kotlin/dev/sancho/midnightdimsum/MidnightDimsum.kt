package dev.sancho.midnightdimsum

/** Midnight Dimsum on RGBA8 byte arrays. Colours are 0xRRGGBB. */
object MidnightDimsum {
    init {
        System.loadLibrary("midnight_dimsum_android")
    }

    /** The page colours of the Rust `Settings::default()`. */
    const val DEFAULT_BG = 0x000000
    const val DEFAULT_TEXT = 0xe7e9ea

    /** Darkens [rgba] (width * height * 4 bytes) in place for a page of colours [bg] and [text]. */
    @JvmStatic
    external fun process(width: Int, height: Int, rgba: ByteArray, bg: Int, text: Int, redFilter: Boolean)

    /** Image rectangles in a screenshot of a page of colour [bg], as x, y, w, h quadruples. */
    @JvmStatic
    external fun findImages(width: Int, height: Int, rgba: ByteArray, bg: Int): IntArray
}
