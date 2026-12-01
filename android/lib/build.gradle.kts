plugins {
    id("com.android.library")
}

val ndkVersion = "29.0.14206865"
val workspace = rootDir.parentFile
val jniOut = layout.buildDirectory.dir("jniLibs")

android {
    namespace = "dev.sancho.midnightdimsum"
    compileSdk = 36
    defaultConfig {
        minSdk = 34
    }
    sourceSets["main"].jniLibs.directories.add(jniOut.get().asFile.path)
}

val sdkDir = androidComponents.sdkComponents.sdkDirectory

val cargoNdk = tasks.register<Exec>("cargoNdk") {
    workingDir = workspace
    environment("ANDROID_NDK_HOME", sdkDir.get().dir("ndk/$ndkVersion").asFile.path)
    commandLine(
        "cargo", "ndk", "-t", "arm64-v8a", "-t", "x86_64", "-P", "34",
        "-o", jniOut.get().asFile.path,
        "build", "--release", "-p", "midnight-dimsum-android",
    )
}

val cargoHost = tasks.register<Exec>("cargoHost") {
    workingDir = workspace
    commandLine("cargo", "build", "--release", "-p", "midnight-dimsum-android")
}

tasks.named("preBuild") { dependsOn(cargoNdk) }

tasks.withType<Test>().configureEach {
    dependsOn(cargoHost)
    systemProperty("java.library.path", workspace.resolve("target/release").path)
    for (key in listOf("corpus", "golden")) {
        project.findProperty(key)?.let { systemProperty(key, it) }
    }
}

dependencies {
    testImplementation("junit:junit:4.13.2")
}
