package dev.sancho.midnightdimsum.app

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Rect
import android.view.View

class Overlay(context: Context) : View(context) {
    private var pieces: List<Pair<Rect, Bitmap>> = emptyList()
    private var dimmed: Rect? = null
    private var covered: List<Rect> = emptyList()
    private val dimPaint = Paint().apply { color = Color.argb(0.6f, 0f, 0f, 0f) }
    private val origin = IntArray(2)

    fun show(next: List<Pair<Rect, Bitmap>>, above: List<Rect>) {
        pieces = next
        dimmed = null
        covered = above
        invalidate()
    }

    fun moving(bounds: Rect?, above: List<Rect>) {
        pieces = emptyList()
        dimmed = bounds
        covered = above
        invalidate()
    }

    fun clear() = moving(null, emptyList())

    override fun onDraw(canvas: Canvas) {
        getLocationOnScreen(origin)
        canvas.translate(-origin[0].toFloat(), -origin[1].toFloat())
        for (rect in covered) canvas.clipOutRect(rect)
        dimmed?.let { canvas.drawRect(it, dimPaint) }
        for ((rect, bitmap) in pieces) canvas.drawBitmap(bitmap, null, rect, null)
    }
}
