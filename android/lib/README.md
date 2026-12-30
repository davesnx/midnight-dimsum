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
import android.graphics.BitmapFactory
import android.util.Log
import android.widget.ImageView
import dev.sancho.midnightdimsum.Dimsum
import java.io.IOException
import kotlin.concurrent.thread

fun showDimmed(view: ImageView) {
    val assets = view.context.assets
    val options = Dimsum.Options(background = 0x141414, text = 0xb1b0b0, brightness = 0.8)
    thread {
        val result = try {
            assets.open("input.png").use { Dimsum.image(it, options) }
        } catch (e: IOException) {
            Log.w("Preview", "Cannot open input.png", e)
            return@thread
        }
        when (result) {
            is Dimsum.Ok -> {
                val png = result.value
                val bitmap = BitmapFactory.decodeByteArray(png, 0, png.size)
                view.post { view.setImageBitmap(bitmap) }
            }
            is Dimsum.Error -> Log.w("Preview", result.error.name)
        }
    }
}
```

Run the app. The preview should show the screenshot with a darker
background and readable text. The original asset stays unchanged.

`Dimsum.image` accepts a `File`, `ByteArray` or `InputStream` containing PNG,
JPEG or WebP. Close streams you open. It buffers up to 16 MiB of input,
limits decoding to 4,194,304 pixels, applies EXIF orientation and returns
PNG bytes. Run both APIs off the UI thread.

## Dim raw pixels

Pass a `ByteArray` of `width * height * 4` bytes in red, green, blue,
straight alpha order, top row first, without padding.

```kotlin
val result = Dimsum.pixels(data, width, height, Dimsum.Options(brightness = 0.8))
val pixels = when (result) {
    is Dimsum.Ok -> result.value.data
    is Dimsum.Error -> data
}
```

On success, `result.value` contains `data`, `width`, `height` and diagnostic
`info`. Set `inPlace = true` to overwrite the input array. The default is a copy.

## Options and errors

Use `0xRRGGBB` for the page background and body text colours.
`brightness` ranges from `0` to `1` and defaults to `0.6`. If the device
uses a red screen filter, set `redFilter = true` to measure glare on the red channel.
For a scrolling feed, use your image loader's worker and cancellation
support to avoid updating a recycled view.

`Dimsum.Error.error` is a `Dimsum.Failure`. Both APIs can report `InvalidColor`
or `InvalidBrightness`. `pixels` checks for `InvalidDimensions` and `InvalidBuffer`.
`image` can report `ReadError`, `UnsupportedFormat`, `ImageTooLarge`, `DecodeError`
or `EncodeError`.
