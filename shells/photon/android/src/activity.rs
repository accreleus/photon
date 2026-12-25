//! The two things the host asks of the activity itself, through JNI. An exception is cleared here
//! and becomes a line in the log.

use std::path::PathBuf;

use gpui_android::android::jni as host;
use host::jni_crate as jni;
use jni::objects::JValue;
use jni::Env;

/// Where the app keeps what no backup and no transfer to another device takes:
/// `Context.getNoBackupFilesDir()`, which makes it if it is not there.
pub fn no_backup_directory() -> Option<PathBuf> {
    let found = host::with_env(|env| {
        let activity = host::activity(env)?;
        let directory = env
            .call_method(
                &activity,
                jni::jni_str!(jni = host::jni_crate, "getNoBackupFilesDir"),
                jni::jni_sig!(jni = host::jni_crate, "()Ljava/io/File;"),
                &[],
            )
            .and_then(|directory| directory.l())
            .map_err(|error| cleared(env, error))?;
        if directory.is_null() {
            return Err("it has none".to_owned());
        }
        let path = env
            .call_method(
                &directory,
                jni::jni_str!(jni = host::jni_crate, "getAbsolutePath"),
                jni::jni_sig!(jni = host::jni_crate, "()Ljava/lang/String;"),
                &[],
            )
            .and_then(|path| path.l())
            .map_err(|error| cleared(env, error))?;
        Ok(PathBuf::from(host::get_string(env, &path)))
    });
    found
        .inspect_err(|error| {
            photon::log_line!("photon-android: the activity named no no-backup directory: {error}");
        })
        .ok()
        .filter(|path| path.is_absolute())
}

/// Leave the app as the system's Back does at an app's first screen: its task goes behind the home
/// screen, and the activity, the process and what they hold stay. (Unhandled, the system would
/// finish the activity on Android 11 and earlier, which ends the process.)
pub fn leave() {
    let moved = host::with_env(|env| {
        let activity = host::activity(env)?;
        env.call_method(
            &activity,
            jni::jni_str!(jni = host::jni_crate, "moveTaskToBack"),
            jni::jni_sig!(jni = host::jni_crate, "(Z)Z"),
            &[JValue::Bool(true)],
        )
        .and_then(|moved| moved.z())
        .map_err(|error| cleared(env, error))
    });
    if moved != Ok(true) {
        photon::log_line!("photon-android: Back could not leave the app: {moved:?}");
    }
}

fn cleared(env: &mut Env<'_>, error: jni::errors::Error) -> String {
    env.exception_clear();
    error.to_string()
}
