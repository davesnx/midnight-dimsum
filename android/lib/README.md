# midnight-dimsum

## Install

Build the Android library from source with JDK 21, rustup, Android SDK
Platform 36 and NDK
`29.0.14206865`. Set `JAVA_HOME` to the JDK and `ANDROID_HOME` to the SDK.
The library targets Android 14 (API 34) and later on `arm64-v8a` and `x86_64`.

```sh
git clone https://github.com/davesnx/midnight-dimsum.git
cd midnight-dimsum/android
cargo install cargo-ndk --locked
./gradlew :lib:assembleRelease
```

Skip `cargo install` if you already have `cargo-ndk`. The Gradle build
packages the native Rust library in `lib/build/outputs/aar/lib-release.aar`.
Copy that file into your application's `app/libs/` directory. In
`app/build.gradle.kts`, add this dependency and sync Gradle:

```kotlin
dependencies {
    implementation(files("libs/lib-release.aar"))
}
```

## How to use

Save a small screenshot as `app/src/main/assets/input.png`. Add the following
function to a Kotlin file in your app. Call it on the main thread with an
attached `ImageView`, for example `showDimmed(findViewById(R.id.preview))`
in an activity whose layout contains `preview`.

```kotlin
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.widget.ImageView
import dev.sancho.midnightdimsum.MidnightDimsum
import kotlin.concurrent.thread

fun showDimmed(view: ImageView) {
    val assets = view.context.assets
    thread {
        val source = assets.open("input.png").use {
            requireNotNull(BitmapFactory.decodeStream(it))
        }
        val w = source.width
        val h = source.height
        val pixels = IntArray(w * h)
        source.getPixels(pixels, 0, w, 0, 0, w, h)

        val rgba = ByteArray(pixels.size * 4)
        pixels.forEachIndexed { i, color ->
            val offset = 4 * i
            rgba[offset] = Color.red(color).toByte()
            rgba[offset + 1] = Color.green(color).toByte()
            rgba[offset + 2] = Color.blue(color).toByte()
            rgba[offset + 3] = Color.alpha(color).toByte()
        }

        MidnightDimsum.dim(w, h, rgba, background = 0x141414, text = 0xb1b0b0, brightness = 0.8)

        fun channel(i: Int) = rgba[i].toInt() and 0xff
        for (i in pixels.indices) {
            val offset = 4 * i
            pixels[i] = Color.argb(
                channel(offset + 3), channel(offset),
                channel(offset + 1), channel(offset + 2)
            )
        }
        val result = Bitmap.createBitmap(pixels, w, h, Bitmap.Config.ARGB_8888)
        view.post { view.setImageBitmap(result) }
    }
}
```

Run the app. The preview should show the screenshot with a darker
background and readable text. The original asset stays unchanged.

`getPixels` returns packed ARGB integers. `dim` overwrites a `ByteArray`
of RGBA8 pixels: red, green, blue and straight alpha, top row first, with
no padding. If your decoder already produces this layout, pass those
`width * height * 4` bytes directly. Copy them first if you need the original.

Use `0xRRGGBB` for the page background and body text colours.
`brightness` ranges from `0` to `1` and defaults to `0.6`. If the device
uses a red screen filter, set `redFilter = true` to measure glare on the red channel.
For a scrolling feed, use your image loader's worker and cancellation
support to avoid updating a recycled view.
