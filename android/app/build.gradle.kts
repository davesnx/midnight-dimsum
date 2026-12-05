plugins {
    id("com.android.application")
}

android {
    namespace = "dev.sancho.midnightdimsum.app"
    compileSdk = 36
    defaultConfig {
        applicationId = "dev.sancho.midnightdimsum"
        minSdk = 34
        targetSdk = 36
        versionCode = 1
        versionName = "0.0.4"
    }
}

dependencies {
    implementation(project(":lib"))
}
