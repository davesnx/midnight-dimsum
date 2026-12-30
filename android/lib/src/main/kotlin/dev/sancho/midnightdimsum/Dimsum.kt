package dev.sancho.midnightdimsum

import java.io.File
import java.io.IOException
import java.io.InputStream

object Dimsum {
    init {
        System.loadLibrary("midnight_dimsum_android")
    }

    sealed interface Result<out T>
    data class Ok<T>(val value: T) : Result<T>
    data class Error(val error: Failure) : Result<Nothing>
    enum class Failure {
        InvalidColor, InvalidBrightness, InvalidDimensions, InvalidBuffer,
        ReadError, ImageTooLarge, UnsupportedFormat, DecodeError, EncodeError
    }

    data class Options(
        val background: Int = 0x000000,
        val text: Int = 0xe7e9ea,
        val brightness: Double = 0.6,
        val redFilter: Boolean = false,
    ) {
        internal fun validate(): Error? = when {
            background !in 0..0xffffff || text !in 0..0xffffff -> Error(Failure.InvalidColor)
            brightness !in 0.0..1.0 -> Error(Failure.InvalidBrightness)
            else -> null
        }
    }

    private const val MAX_BYTES = 16 * 1024 * 1024

    fun image(input: ByteArray, options: Options = Options()): Result<ByteArray> {
        options.validate()?.let { return it }
        if (input.size > MAX_BYTES) return Error(Failure.ImageTooLarge)
        return with(options) {
            when (val output = nativeImage(input, background, text, brightness, redFilter)) {
                is ByteArray -> Ok(output)
                is String -> Error(Failure.valueOf(output))
                else -> error("Unexpected native image result")
            }
        }
    }

    fun image(input: InputStream, options: Options = Options()): Result<ByteArray> {
        options.validate()?.let { return it }
        return try {
            image(input.readNBytes(MAX_BYTES + 1), options)
        } catch (_: IOException) {
            Error(Failure.ReadError)
        }
    }

    fun image(input: File, options: Options = Options()): Result<ByteArray> {
        options.validate()?.let { return it }
        return try {
            input.inputStream().use { image(it, options) }
        } catch (_: IOException) {
            Error(Failure.ReadError)
        }
    }

    data class Info(val gain: Double?, val textZone: Double?, val lightShare: Double?, val level: Double?)
    data class ProcessedImage(val data: ByteArray, val width: Int, val height: Int, val info: Info)

    fun pixels(
        data: ByteArray,
        width: Int,
        height: Int,
        options: Options = Options(),
        inPlace: Boolean = false,
    ): Result<ProcessedImage> {
        options.validate()?.let { return it }
        if (width <= 0 || height <= 0 || width.toLong() * height > Int.MAX_VALUE / 4) {
            return Error(Failure.InvalidDimensions)
        }
        if (data.size != width * height * 4) return Error(Failure.InvalidBuffer)
        val output = if (inPlace) data else data.copyOf()
        val values = with(options) {
            nativePixels(width, height, output, background, text, brightness, redFilter)
        }
        fun value(index: Int) = values[index].takeUnless { it.isNaN() }
        val info = Info(value(0), value(1), value(2), value(3))
        return Ok(ProcessedImage(output, width, height, info))
    }

    @JvmStatic
    private external fun nativeImage(
        input: ByteArray, background: Int, text: Int, brightness: Double, redFilter: Boolean,
    ): Any

    @JvmStatic
    private external fun nativePixels(
        width: Int, height: Int, rgba: ByteArray,
        background: Int, text: Int, brightness: Double, redFilter: Boolean,
    ): DoubleArray

    /** Image rectangles in a screenshot of a page of colour [background], as x, y, w, h quadruples. */
    @JvmStatic
    external fun findImages(width: Int, height: Int, rgba: ByteArray, background: Int): IntArray
}
