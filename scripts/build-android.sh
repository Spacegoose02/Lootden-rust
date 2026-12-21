#!/usr/bin/env bash
# Builds the LootDen Android app: target/android/LootDen-native-<version>-android.apk
#
#   scripts/build-android.sh            # release build (arm64)
#   scripts/build-android.sh --debug    # debug build, debuggable WebView
#
# Needs: dioxus-cli 0.7.10 (`cargo binstall dioxus-cli@0.7.10`), the Rust target
# aarch64-linux-android, the Android SDK (ANDROID_HOME) and NDK (ANDROID_NDK_HOME), and Java 17+.
# Release signing comes from LOOTDEN_ANDROID_KEYSTORE (a .jks path), LOOTDEN_ANDROID_KEYSTORE_PASSWORD,
# LOOTDEN_ANDROID_KEY_ALIAS and LOOTDEN_ANDROID_KEY_PASSWORD; without them the APK is signed
# with the debug key.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
crate="$root/crates/lootden-android"
mode=release
[[ "${1:-}" == "--debug" ]] && mode=debug

version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -n1)"
export LOOTDEN_VERSION="$version"

# 1. dx: the Rust library, the WebView glue (wry's Kotlin) and the Gradle project.
release_flag=()
[[ "$mode" == release ]] && release_flag=(--release)
(cd "$crate" && dx build --platform android --target aarch64-linux-android "${release_flag[@]}")

project="$root/target/dx/lootden-android/$mode/android/app"
[[ -f "$project/settings.gradle" ]] || { echo "dx didn't make $project" >&2; exit 1; }

# 2. Our app module build file (version code, signing), then Gradle.
cp "$crate/android/build.gradle.kts" "$project/app/build.gradle.kts"
task=assembleRelease
[[ "$mode" == debug ]] && task=assembleDebug
(cd "$project" && chmod +x gradlew && ./gradlew --no-daemon -q "$task")

apk="$(find "$project/app/build/outputs/apk/$mode" -name '*.apk' | head -n1)"
[[ -n "$apk" ]] || { echo "Gradle made no APK" >&2; exit 1; }
mkdir -p "$root/target/android"
suffix=""
[[ "$mode" == debug ]] && suffix="-debug"
out="$root/target/android/LootDen-native-$version-android$suffix.apk"
cp "$apk" "$out"
echo "$out"
