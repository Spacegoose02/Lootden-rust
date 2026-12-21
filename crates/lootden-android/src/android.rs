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
