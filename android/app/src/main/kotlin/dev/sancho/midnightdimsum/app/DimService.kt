package dev.sancho.midnightdimsum.app

import android.accessibilityservice.AccessibilityService
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.ColorSpace
import android.graphics.PixelFormat
import android.graphics.Rect
import android.os.Handler
import android.os.Looper
import android.util.Log
import android.view.WindowManager
import android.view.WindowManager.LayoutParams
import android.view.accessibility.AccessibilityEvent
import android.view.accessibility.AccessibilityWindowInfo
import dev.sancho.midnightdimsum.Dimsum
import java.nio.ByteBuffer
import java.util.concurrent.Executors

class DimService : AccessibilityService() {
    private val main = Handler(Looper.getMainLooper())
    private val worker = Executors.newSingleThreadExecutor()
    private var overlay: Overlay? = null
    private var generation = 0
    private val secure = mutableSetOf<Int>()
    private val colours = mutableMapOf<String, Colours>()
    private val settle = Runnable { capture() }

    override fun onServiceConnected() {
        val view = Overlay(this)
        val params = LayoutParams(
            LayoutParams.MATCH_PARENT,
            LayoutParams.MATCH_PARENT,
            LayoutParams.TYPE_ACCESSIBILITY_OVERLAY,
            LayoutParams.FLAG_NOT_TOUCHABLE or LayoutParams.FLAG_NOT_FOCUSABLE or
                LayoutParams.FLAG_LAYOUT_IN_SCREEN or LayoutParams.FLAG_LAYOUT_NO_LIMITS,
            PixelFormat.TRANSLUCENT,
        ).apply {
            fitInsetsTypes = 0
            layoutInDisplayCutoutMode = LayoutParams.LAYOUT_IN_DISPLAY_CUTOUT_MODE_ALWAYS
        }
        getSystemService(WindowManager::class.java).addView(view, params)
        overlay = view
        main.post(settle)
    }

    override fun onAccessibilityEvent(event: AccessibilityEvent) {
        val view = overlay ?: return
        val window = appWindow()
        if (window == null || window.root?.packageName == packageName) {
            stop(view)
            return
        }
        if (event.packageName == packageName) return
        generation++
        main.removeCallbacks(settle)
        main.postDelayed(settle, SETTLE_MS)
        if (event.eventType == AccessibilityEvent.TYPE_WINDOW_CONTENT_CHANGED) return
        if (window.id in secure) view.clear() else view.moving(Rect().also(window::getBoundsInScreen), above(window))
    }

    override fun onInterrupt() {}

    override fun onDestroy() {
        main.removeCallbacks(settle)
        overlay?.let { getSystemService(WindowManager::class.java).removeView(it) }
        overlay = null
        worker.shutdown()
        super.onDestroy()
    }

    private fun stop(view: Overlay) {
        generation++
        main.removeCallbacks(settle)
        view.clear()
    }

    private fun appWindow(): AccessibilityWindowInfo? =
        windows.firstOrNull { it.type == AccessibilityWindowInfo.TYPE_APPLICATION && it.isActive }

    private fun above(app: AccessibilityWindowInfo): List<Rect> =
        windows.filter { it.layer > app.layer && it.type != AccessibilityWindowInfo.TYPE_ACCESSIBILITY_OVERLAY }
            .map { Rect().also(it::getBoundsInScreen) }

    private fun capture() {
        val view = overlay ?: return
        val window = appWindow()
        if (window == null || window.root?.packageName == packageName) return stop(view)
        val id = window.id
        val bounds = Rect().also(window::getBoundsInScreen)
        val covered = above(window)
        val gen = generation
        val page = window.root?.packageName?.toString()?.let { colours.getOrPut("$it:${resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK}") { coloursOf(it) } } ?: DEFAULT
        val red = SettingsActivity.prefs(this).getBoolean(SettingsActivity.RED_FILTER, false)
        takeScreenshotOfWindow(id, worker, object : TakeScreenshotCallback {
            override fun onSuccess(shot: ScreenshotResult) {
                val pieces = try {
                    dim(shot, bounds, page, red)
                } catch (e: Throwable) {
                    Log.w(TAG, "processing the screenshot failed", e)
                    null
                } finally {
                    shot.hardwareBuffer.close()
                }
                main.post {
                    secure.remove(id)
                    if (gen != generation) return@post
                    if (pieces == null) view.clear() else view.show(pieces, covered)
                }
            }

            override fun onFailure(code: Int) {
                main.post {
                    if (code == ERROR_TAKE_SCREENSHOT_SECURE_WINDOW) secure.add(id)
                    if (gen != generation) return@post
                    if (code == ERROR_TAKE_SCREENSHOT_INTERVAL_TIME_SHORT) {
                        main.removeCallbacks(settle)
                        main.postDelayed(settle, SETTLE_MS)
                    } else {
                        view.clear()
                    }
                }
            }
        })
    }

    private fun dim(shot: ScreenshotResult, bounds: Rect, page: Colours, red: Boolean): List<Pair<Rect, Bitmap>> {
        val hardware = Bitmap.wrapHardwareBuffer(shot.hardwareBuffer, shot.colorSpace) ?: return emptyList()
        if (hardware.width != bounds.width() || hardware.height != bounds.height()) {
            Log.w(TAG, "screenshot ${hardware.width}x${hardware.height} does not match window $bounds")
            return emptyList()
        }
        val screen = srgb(hardware.copy(Bitmap.Config.ARGB_8888, false))
        val (w, h) = screen.width to screen.height
        val px = ByteArray(w * h * 4)
        screen.copyPixelsToBuffer(ByteBuffer.wrap(px))
        val options = Dimsum.Options(page.bg, page.text, redFilter = red)
        return Dimsum.findImages(w, h, px, page.bg).toList().chunked(4).mapNotNull { (x, y, rw, rh) ->
            val crop = ByteArray(rw * rh * 4)
            for (row in 0 until rh) System.arraycopy(px, ((y + row) * w + x) * 4, crop, row * rw * 4, rw * 4)
            val result = Dimsum.pixels(crop, rw, rh, options, inPlace = true)
            if (result is Dimsum.Error) {
                Log.w(TAG, "Skipping crop: ${result.error}")
                return@mapNotNull null
            }
            val bitmap = Bitmap.createBitmap(rw, rh, Bitmap.Config.ARGB_8888)
            bitmap.copyPixelsFromBuffer(ByteBuffer.wrap(crop))
            Rect(bounds.left + x, bounds.top + y, bounds.left + x + rw, bounds.top + y + rh) to bitmap
        }
    }

    private fun coloursOf(pkg: String): Colours = try {
        val theme = packageManager.getApplicationInfo(pkg, 0).theme.takeIf { it != 0 }
            ?: packageManager.getLaunchIntentForPackage(pkg)?.resolveActivityInfo(packageManager, 0)?.themeResource
            ?: 0
        if (theme == 0) {
            DEFAULT
        } else {
            val attrs = createPackageContext(pkg, 0).apply { setTheme(theme) }
                .obtainStyledAttributes(intArrayOf(android.R.attr.colorBackground, android.R.attr.textColorPrimary))
            try {
                Colours(attrs.getColor(0, DEFAULT.bg) and 0xffffff, attrs.getColor(1, DEFAULT.text) and 0xffffff)
            } finally {
                attrs.recycle()
            }
        }
    } catch (e: Exception) {
        Log.w(TAG, "reading the theme of $pkg failed", e)
        DEFAULT
    }

    private fun srgb(bitmap: Bitmap): Bitmap {
        val sRGB = ColorSpace.get(ColorSpace.Named.SRGB)
        if (bitmap.colorSpace == null || bitmap.colorSpace == sRGB) return bitmap
        val out = Bitmap.createBitmap(bitmap.width, bitmap.height, Bitmap.Config.ARGB_8888, true, sRGB)
        Canvas(out).drawBitmap(bitmap, 0f, 0f, null)
        return out
    }

    private data class Colours(val bg: Int, val text: Int)

    private companion object {
        val DEFAULT = Dimsum.Options().let { Colours(it.background, it.text) }
        const val SETTLE_MS = 300L
        const val TAG = "MidnightDimsum"
    }
}
