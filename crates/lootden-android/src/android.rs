//! Calls into Android (Java) from Rust, through the activity `ndk-context` holds. Each call
//! attaches the current thread to the JVM for its length; a failed call is an error string the
//! UI can show, never a crash.

use jni::JNIEnv;
use jni::objects::{JObject, JString};

pub type Result<T> = std::result::Result<T, String>;

/// Runs `f` with the JNI environment and the activity (the app's `MainActivity`).
pub fn with_activity<R>(f: impl FnOnce(&mut JNIEnv<'_>, &JObject<'_>) -> jni::errors::Result<R>) -> Result<R> {
    let ctx = ndk_context::android_context();
    // SAFETY: ndk-context hands out the process's JavaVM and a global ref to the activity,
    // both set by the Android glue before `main` runs and valid for the life of the process.
    let vm = unsafe { jni::JavaVM::from_raw(ctx.vm().cast()) }.map_err(|e| e.to_string())?;
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
    // A JObject doesn't free its reference on drop, so this borrows ndk-context's global ref.
    let activity = unsafe { JObject::from_raw(ctx.context().cast()) };
    let out = f(&mut env, &activity);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
        return Err("Android refused the request".into());
    }
    out.map_err(|e| e.to_string())
}

fn string(env: &mut JNIEnv<'_>, obj: JObject<'_>) -> jni::errors::Result<String> {
    if obj.is_null() {
        return Ok(String::new());
    }
    let s = JString::from(obj);
    Ok(env.get_string(&s)?.into())
}

/// The app's private files folder (`/data/user/0/<package>/files`).
pub fn files_dir() -> Result<std::path::PathBuf> {
    with_activity(|env, act| {
        let dir = env.call_method(act, "getFilesDir", "()Ljava/io/File;", &[])?.l()?;
        let path = env
            .call_method(&dir, "getAbsolutePath", "()Ljava/lang/String;", &[])?
            .l()?;
        string(env, path)
    })
    .map(std::path::PathBuf::from)
}

/// The app's version name, from the package (build.gradle.kts sets it from Cargo.toml).
pub fn version_name() -> String {
    with_activity(|env, act| {
        let v = env.call_method(act, "appVersion", "()Ljava/lang/String;", &[])?.l()?;
        string(env, v)
    })
    .unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string())
}

/// A short message at the bottom of the screen.
pub fn toast(text: &str) {
    let _ = with_activity(|env, act| {
        let t = env.new_string(text)?;
        env.call_method(act, "toast", "(Ljava/lang/String;)V", &[(&t).into()])
            .map(|_| ())
    });
}

fn call_string(method: &str, arg: &str) -> Result<String> {
    with_activity(|env, act| {
        let a = env.new_string(arg)?;
        let v = env
            .call_method(act, method, "(Ljava/lang/String;)Ljava/lang/String;", &[(&a).into()])?
            .l()?;
        string(env, v)
    })
}

/// What the handheld has: the listed packages that are installed, shared storage, its name.
pub fn device(packages: &[&str]) -> Result<crate::emulators::Device> {
    let json = call_string("device", &serde_json::to_string(packages).unwrap_or_default())?;
    serde_json::from_str(&json).map_err(|e| e.to_string())
}

/// Starts a game as `launch` describes it.
pub fn launch(launch: &crate::emulators::Launch) -> Result<()> {
    let answer = call_string("launch", &serde_json::to_string(launch).map_err(|e| e.to_string())?)?;
    if answer.is_empty() { Ok(()) } else { Err(answer) }
}

/// How many times LootDen came back to the front (a game's session ends when it does).
pub fn resumes() -> i32 {
    with_activity(|env, act| env.call_method(act, "resumes", "()I", &[])?.i()).unwrap_or(0)
}

/// Whether LootDen may write to shared storage (All files access on Android 11 and later).
pub fn storage_allowed() -> bool {
    with_activity(|env, act| env.call_method(act, "storageAllowed", "()Z", &[])?.z()).unwrap_or(false)
}

/// Opens Android's page to allow it.
pub fn ask_storage() {
    let _ = with_activity(|env, act| env.call_method(act, "askStorage", "()V", &[]).map(|_| ()));
}

/// Opens Android's folder picker and waits for the answer: the folder's path, or None.
pub async fn pick_folder() -> Option<String> {
    with_activity(|env, act| env.call_method(act, "pickFolder", "()V", &[]).map(|_| ())).ok()?;
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let answer = with_activity(|env, act| {
            let v = env.call_method(act, "pickedFolder", "()Ljava/lang/String;", &[])?.l()?;
            string(env, v)
        })
        .ok()?;
        match answer.as_str() {
            "" => continue,
            "-" => return None,
            path => return Some(path.to_string()),
        }
    }
}

/// An app's Google Play page.
pub fn open_store(package: &str) {
    let _ = with_activity(|env, act| {
        let p = env.new_string(package)?;
        env.call_method(act, "openStore", "(Ljava/lang/String;)V", &[(&p).into()])
            .map(|_| ())
    });
}

/// Starts the app again from scratch, after the server changed: the UI takes its server once,
/// at start.
pub fn restart() {
    let _ = with_activity(|env, act| env.call_method(act, "restartApp", "()V", &[]).map(|_| ()));
}

fn call_void(method: &str, arg: &str) {
    let _ = with_activity(|env, act| {
        let a = env.new_string(arg)?;
        env.call_method(act, method, "(Ljava/lang/String;)V", &[(&a).into()])
            .map(|_| ())
    });
}

fn call_bool(method: &str, arg: Option<&str>) -> bool {
    with_activity(|env, act| match arg {
        Some(arg) => {
            let a = env.new_string(arg)?;
            env.call_method(act, method, "(Ljava/lang/String;)Z", &[(&a).into()])?
                .z()
        }
        None => env.call_method(act, method, "()Z", &[])?.z(),
    })
    .unwrap_or(false)
}

/// One app on this handheld, for On this handheld.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceApp {
    pub package: String,
    pub label: String,
    pub game: bool,
    pub detected_game: bool,
    pub system: bool,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub size_bytes: u64,
    /// A data: URL of the app's icon.
    #[serde(default)]
    pub icon: Option<String>,
}

/// Every app with a home screen icon, except LootDen.
pub fn device_apps() -> Result<Vec<DeviceApp>> {
    let json = with_activity(|env, act| {
        let v = env.call_method(act, "deviceApps", "()Ljava/lang/String;", &[])?.l()?;
        string(env, v)
    })?;
    serde_json::from_str(&json).map_err(|e| e.to_string())
}

/// Files an app under Games or Apps; "" goes back to what Android says.
pub fn set_app_kind(package: &str, kind: &str) {
    let _ = with_activity(|env, act| {
        let p = env.new_string(package)?;
        let k = env.new_string(kind)?;
        env.call_method(
            act,
            "setAppKind",
            "(Ljava/lang/String;Ljava/lang/String;)V",
            &[(&p).into(), (&k).into()],
        )
        .map(|_| ())
    });
}

pub fn is_installed(package: &str) -> bool {
    call_bool("isInstalled", Some(package))
}

pub fn launch_app(package: &str) -> Result<()> {
    let answer = call_string("launchApp", package)?;
    if answer.is_empty() { Ok(()) } else { Err(answer) }
}

pub fn app_details(package: &str) {
    call_void("appDetails", package);
}

pub fn uninstall_app(package: &str) {
    call_void("uninstallApp", package);
}

/// The package each APK installs, read by Android: the ones it can read.
pub fn apk_packages(apks: &[std::path::PathBuf]) -> Result<Vec<(std::path::PathBuf, String)>> {
    let paths: Vec<String> = apks.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let json = call_string("apkPackages", &serde_json::to_string(&paths).unwrap_or_default())?;
    let pkgs: Vec<String> = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    Ok(apks.iter().cloned().zip(pkgs).filter(|(_, p)| !p.is_empty()).collect())
}

/// Whether LootDen may install apps; when not, Android's page to allow it opens.
pub fn can_install_apks() -> bool {
    call_bool("canInstallApks", None)
}

/// Installs the APKs through Android's package installer and waits for it (the player confirms).
pub async fn install_apks(package: &str, apks: &[std::path::PathBuf]) -> Result<()> {
    let paths: Vec<String> = apks.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let (package, json) = (package.to_string(), serde_json::to_string(&paths).unwrap_or_default());
    // Writing the APKs into the session copies them: off the async threads.
    let id = tokio::task::spawn_blocking(move || {
        with_activity(|env, act| {
            let p = env.new_string(&package)?;
            let j = env.new_string(&json)?;
            env.call_method(
                act,
                "installApks",
                "(Ljava/lang/String;Ljava/lang/String;)I",
                &[(&p).into(), (&j).into()],
            )?
            .i()
        })
    })
    .await
    .map_err(|e| e.to_string())??;
    if id < 0 {
        return Err(with_activity(|env, act| {
            let v = env.call_method(act, "apkError", "()Ljava/lang/String;", &[])?.l()?;
            string(env, v)
        })?);
    }
    let started = std::time::Instant::now();
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        let answer = with_activity(|env, act| {
            let v = env
                .call_method(act, "apkStatus", "(I)Ljava/lang/String;", &[id.into()])?
                .l()?;
            string(env, v)
        })?;
        if let Some((status, message)) = answer.split_once('|') {
            let status: i32 = status.parse().unwrap_or(1);
            return if status == crate::apk::STATUS_SUCCESS {
                Ok(())
            } else {
                Err(crate::apk::installer_error(status, message))
            };
        }
        if started.elapsed() > std::time::Duration::from_secs(15 * 60) {
            return Err("Android's installer didn't answer. Press Install again.".into());
        }
    }
}
