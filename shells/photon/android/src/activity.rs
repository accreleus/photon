//! What the host asks of the activity itself, through JNI. An exception is cleared here
//! and becomes a line in the log.

use std::path::PathBuf;

use gpui_android::android::jni as host;
use host::jni_crate as jni;
#[cfg(debug_assertions)]
use jni::objects::JObject;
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

/// The string extra `name` of the launch intent, as a debug test hook: only where
/// `platform::reads_test_hooks` says so. The intent and its extra are read together, since a link that
/// comes later replaces the activity's intent.
#[cfg(debug_assertions)]
pub fn test_hook(name: &str) -> Option<String> {
    use photon::platform::android::{reads_test_hooks, LaunchIntent};

    let found = host::with_env(|env| {
        let activity = host::activity(env)?;
        let intent = object(
            env,
            &activity,
            jni::jni_str!(jni = host::jni_crate, "getIntent"),
            jni::jni_sig!(jni = host::jni_crate, "()Landroid/content/Intent;"),
            &[],
        )?;
        if intent.is_null() {
            return Ok(None);
        }
        let key = env.new_string(name).map_err(|error| cleared(env, error))?;
        let extra = object(
            env,
            &intent,
            jni::jni_str!(jni = host::jni_crate, "getStringExtra"),
            jni::jni_sig!(
                jni = host::jni_crate,
                "(Ljava/lang/String;)Ljava/lang/String;"
            ),
            &[JValue::Object(&key)],
        )?;
        if extra.is_null() {
            return Ok(None);
        }
        let action = object(
            env,
            &intent,
            jni::jni_str!(jni = host::jni_crate, "getAction"),
            jni::jni_sig!(jni = host::jni_crate, "()Ljava/lang/String;"),
            &[],
        )?;
        let data = object(
            env,
            &intent,
            jni::jni_str!(jni = host::jni_crate, "getData"),
            jni::jni_sig!(jni = host::jni_crate, "()Landroid/net/Uri;"),
            &[],
        )?;
        let browsable = env
            .new_string("android.intent.category.BROWSABLE")
            .map_err(|error| cleared(env, error))?;
        let launch = LaunchIntent {
            action: (!action.is_null()).then(|| host::get_string(env, &action)),
            browsable: env
                .call_method(
                    &intent,
                    jni::jni_str!(jni = host::jni_crate, "hasCategory"),
                    jni::jni_sig!(jni = host::jni_crate, "(Ljava/lang/String;)Z"),
                    &[JValue::Object(&browsable)],
                )
                .and_then(|has| has.z())
                .map_err(|error| cleared(env, error))?,
            data: !data.is_null(),
            flags: env
                .call_method(
                    &intent,
                    jni::jni_str!(jni = host::jni_crate, "getFlags"),
                    jni::jni_sig!(jni = host::jni_crate, "()I"),
                    &[],
                )
                .and_then(|flags| flags.i())
                .map_err(|error| cleared(env, error))?,
        };
        if !reads_test_hooks(&launch) {
            photon::log_line!(
                "photon-android: {name} ignored: debug test hooks are read only from the launcher or \
                 the build script"
            );
            return Ok(None);
        }
        Ok(Some(host::get_string(env, &extra)))
    });
    found.unwrap_or_else(|error| {
        photon::log_line!("photon-android: {name} not read: {error}");
        None
    })
}

/// Call `method` on `on`, which answers with an object, or null.
#[cfg(debug_assertions)]
fn object<'local>(
    env: &mut Env<'local>,
    on: &JObject<'_>,
    method: &jni::strings::JNIStr,
    signature: jni::signature::MethodSignature<'_, '_>,
    arguments: &[JValue<'_>],
) -> Result<JObject<'local>, String> {
    env.call_method(on, method, signature, arguments)
        .and_then(|answer| answer.l())
        .map_err(|error| cleared(env, error))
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
