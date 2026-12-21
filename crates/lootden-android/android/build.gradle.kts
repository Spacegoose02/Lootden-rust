// The app module's build file, put in place of dx's by scripts/build-android.sh (dx's template
// has a fixed versionCode and keeps signing passwords in Dioxus.toml). Keep the android and
// dependencies blocks in step with dx 0.7's template (assets/android/gen/app/build.gradle.kts.hbs).
plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

// LootDen's version (the workspace Cargo.toml), passed in by the build script.
val lootdenVersion: String = System.getenv("LOOTDEN_VERSION")?.takeIf { it.isNotBlank() } ?: "0.0.0"
val versionParts = lootdenVersion.split(".").map { it.takeWhile(Char::isDigit).toIntOrNull() ?: 0 }

// Release signing from the environment (CI secrets). Without a key the release build is signed
// with the debug key, which can't update a copy signed with the real one.
fun env(name: String): String? = System.getenv(name)?.takeIf { it.isNotBlank() }
val storePath = env("LOOTDEN_ANDROID_KEYSTORE")

android {
    namespace = "app.lootden.next"
    compileSdk = 35
    defaultConfig {
        applicationId = "app.lootden.next"
        minSdk = 26
        targetSdk = 35
        versionName = lootdenVersion
        versionCode = versionParts.getOrElse(0) { 0 } * 1_000_000 + versionParts.getOrElse(1) { 0 } * 1_000 + versionParts.getOrElse(2) { 0 }
    }
    signingConfigs {
        if (storePath != null) {
            create("release") {
                storeFile = file(storePath)
                storePassword = env("LOOTDEN_ANDROID_KEYSTORE_PASSWORD")
                keyAlias = env("LOOTDEN_ANDROID_KEY_ALIAS")
                keyPassword = env("LOOTDEN_ANDROID_KEY_PASSWORD")
            }
        }
    }
    buildTypes {
        getByName("release") {
            // R8 would rename the methods Rust calls through JNI (MainActivity) and wry's glue.
            isMinifyEnabled = false
            signingConfig = if (storePath != null) signingConfigs.getByName("release") else signingConfigs.getByName("debug")
        }
    }
    kotlinOptions {
        jvmTarget = "17"
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    buildFeatures {
        buildConfig = true
    }
    sourceSets {
        getByName("main") {
            java.srcDirs("src/main/kotlin", "src/main/java")
        }
    }
}

dependencies {
    implementation("androidx.webkit:webkit:1.13.0")
    implementation("androidx.appcompat:appcompat:1.7.1")
    implementation("com.google.android.material:material:1.13.0")
}
