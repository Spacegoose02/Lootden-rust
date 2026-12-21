//! The LootDen Android app, for handhelds like the Retroid Pocket and for phones: the shared
//! Dioxus UI (`lootden-ui`) in Android's WebView, with `lootden-client`'s engine behind it. It
//! replaces the TS app's Kotlin app (packages/android), which showed the server's web pages.
//!
//! Built with `scripts/build-android.sh` (dioxus-cli for the Rust side, then Gradle with this
//! crate's `android/` project). Off Android only the plain logic (settings, addresses) builds,
//! so it is tested on every CI runner.

pub mod apk;
pub mod bios;
pub mod emulators;
pub mod install;
pub mod platforms;
pub mod presence;
pub mod ps3;
pub mod saves;
pub mod settings;
pub mod update;

#[cfg(target_os = "android")]
mod android;
#[cfg(target_os = "android")]
mod app;
#[cfg(target_os = "android")]
mod device_settings;
#[cfg(target_os = "android")]
mod handheld;
#[cfg(target_os = "android")]
mod worker;

/// Starts the app (Android), or says it only runs there.
pub fn run() {
    #[cfg(target_os = "android")]
    app::run();
    #[cfg(not(target_os = "android"))]
    eprintln!("lootden-android runs on Android only: build it with scripts/build-android.sh");
}
