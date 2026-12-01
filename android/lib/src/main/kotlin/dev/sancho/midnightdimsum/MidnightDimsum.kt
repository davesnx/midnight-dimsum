package dev.sancho.midnightdimsum

data class Theme(val name: String, val bg: Int, val text: Int)

/** Midnight Dimsum on RGBA8 byte arrays. Colours are 0xRRGGBB. */
object MidnightDimsum {
    init {
        System.loadLibrary("midnight_dimsum_android")
    }

    /** Darkens [rgba] (width * height * 4 bytes) in place for a page of colours [bg] and [text]. */
    @JvmStatic
    external fun process(width: Int, height: Int, rgba: ByteArray, bg: Int, text: Int, redFilter: Boolean)

    /** Image rectangles in a screenshot of a page of colour [bg], as x, y, w, h quadruples. */
    @JvmStatic
    external fun findImages(width: Int, height: Int, rgba: ByteArray, bg: Int): IntArray

    @JvmStatic
    private external fun themeTable(): String

    val themes: List<Theme> by lazy {
        themeTable().lines().map {
            val (name, bg, text) = it.split('\t')
            Theme(name, bg.toInt(), text.toInt())
        }
    }
}
