package dev.sancho.midnightdimsum

import java.io.File
import org.junit.Assert.assertArrayEquals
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
            MidnightDimsum.dim(img.width, img.height, img.data)
            val expected = readPam(File(dir("golden"), "${file.nameWithoutExtension}.textInvert.pam"))
            assertArrayEquals(file.name, expected.data, img.data)
        }
    }

    @Test
    fun findImagesReturnsXYWidthHeight() {
        val (w, h) = 400 to 400
        val px = ByteArray(w * h * 4) { if (it % 4 == 3) -1 else 0 }
        for (y in 60 until 210) for (x in 40 until 240) for (c in 0 until 4) px[(y * w + x) * 4 + c] = -1
        assertArrayEquals(intArrayOf(40, 60, 200, 152), MidnightDimsum.findImages(w, h, px, 0x000000))
    }

    @Test(expected = IllegalArgumentException::class)
    fun findImagesRejectsANegativeSize() {
        MidnightDimsum.findImages(-4, 4, ByteArray(0), 0)
    }

    @Test(expected = IllegalArgumentException::class)
    fun rejectsAShortBuffer() {
        MidnightDimsum.dim(8, 8, ByteArray(10))
    }

    @Test
    fun brightnessControlsInvertedInk() {
        val pixels = ByteArray(200 * 120 * 4) {
            if (it % 4 != 3 && it / 800 % 12 < 3 && it / 4 % 200 in 11..189) 0 else -1
        }
        MidnightDimsum.dim(200, 120, pixels, brightness = 0.8)
        assertTrue((pixels[200].toInt() and 255) in 200..208)
    }
}
