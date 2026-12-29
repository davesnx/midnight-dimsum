package dev.sancho.midnightdimsum

import java.io.File
import java.util.Base64
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class CorpusTest {
    private class Pam(val width: Int, val height: Int, val data: ByteArray)

    private fun readPam(file: File): Pam {
        val bytes = file.readBytes()
        val marker = "ENDHDR\n".toByteArray()
        val end = (0..bytes.size - marker.size).first { i -> marker.indices.all { bytes[i + it] == marker[it] } } + marker.size
        val header = String(bytes, 0, end).lines()
        fun field(key: String) = header.first { it.startsWith("$key ") }.substringAfter(' ').trim().toInt()
        return Pam(field("WIDTH"), field("HEIGHT"), bytes.copyOfRange(end, bytes.size))
    }

    private fun dir(key: String) =
        File(System.getProperty(key) ?: error("set -P$key=DIR (make android-test does)"))

    @Test
    fun matchesTheRustCorpusRunnerByteForByte() {
        val images = dir("corpus").listFiles { f -> f.extension == "pam" }!!.sorted()
        assertTrue("no corpus images", images.isNotEmpty())
        for (file in images) {
            val img = readPam(file)
            val result = Dimsum.pixels(img.data, img.width, img.height, inPlace = true)
            check(result is Dimsum.Ok && result.value.data === img.data)
            val expected = readPam(File(dir("golden"), "${file.nameWithoutExtension}.textInvert.pam"))
            assertArrayEquals(file.name, expected.data, img.data)
        }
    }

    @Test
    fun findImagesReturnsXYWidthHeight() {
        val (w, h) = 400 to 400
        val px = ByteArray(w * h * 4) { if (it % 4 == 3) -1 else 0 }
        for (y in 60 until 210) for (x in 40 until 240) for (c in 0 until 4) px[(y * w + x) * 4 + c] = -1
        assertArrayEquals(intArrayOf(40, 60, 200, 152), Dimsum.findImages(w, h, px, 0x000000))
    }

    @Test(expected = IllegalArgumentException::class)
    fun findImagesRejectsANegativeSize() {
        Dimsum.findImages(-4, 4, ByteArray(0), 0)
    }

    @Test
    fun invalidPixelsReturnErrors() {
        val data = ByteArray(10)
        assertEquals(Dimsum.Error(Dimsum.Failure.InvalidBuffer), Dimsum.pixels(data, 8, 8))
        assertEquals(Dimsum.Error(Dimsum.Failure.InvalidDimensions), Dimsum.pixels(data, Int.MAX_VALUE, 8))
        val options = Dimsum.Options(brightness = Double.NaN)
        assertEquals(Dimsum.Error(Dimsum.Failure.InvalidBrightness), Dimsum.image(data, options))
    }

    @Test
    fun encodedInputsReturnTheSamePng() {
        val webp = Base64.getDecoder().decode("UklGRjgAAABXRUJQVlA4TCwAAAAvx8AdAA8w//M///MfeFDaSAqEo/+O6GwtP45E9F9AUGiCF6j4GBUd6BV9BA==")
        val result = Dimsum.image(webp)
        check(result is Dimsum.Ok)
        val png = result.value
        assertArrayEquals(byteArrayOf(-119, 80, 78, 71, 13, 10, 26, 10), png.copyOf(8))
        val stream = Dimsum.image(webp.inputStream())
        check(stream is Dimsum.Ok)
        assertArrayEquals(png, stream.value)
        val file = File.createTempFile("dimsum", ".webp")
        try {
            file.writeBytes(webp)
            val fromFile = Dimsum.image(file)
            check(fromFile is Dimsum.Ok)
            assertArrayEquals(png, fromFile.value)
        } finally {
            file.delete()
        }
        assertEquals(Dimsum.Error(Dimsum.Failure.ReadError), Dimsum.image(file))
        val invalid = Dimsum.Options(text = -1)
        assertEquals(Dimsum.Error(Dimsum.Failure.InvalidColor), Dimsum.image(file, invalid))
        assertEquals(Dimsum.Error(Dimsum.Failure.DecodeError), Dimsum.image(png.copyOf(12)))
        assertEquals(Dimsum.Error(Dimsum.Failure.UnsupportedFormat), Dimsum.image(byteArrayOf()))
    }

    @Test
    fun brightnessControlsInvertedInk() {
        val pixels = ByteArray(200 * 120 * 4) {
            if (it % 4 != 3 && it / 800 % 12 < 3 && it / 4 % 200 in 11..189) 0 else -1
        }
        val result = Dimsum.pixels(pixels, 200, 120, Dimsum.Options(brightness = 0.8))
        check(result is Dimsum.Ok)
        assertTrue((result.value.data[200].toInt() and 255) in 200..208)
        assertTrue(checkNotNull(result.value.info.textZone) > 0.9)
        assertEquals(0, pixels[200].toInt())
    }
}
