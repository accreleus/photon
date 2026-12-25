//! The Android Keystore for `photon::platform::android`'s vault: two calls into `KeystoreVault`
//! (`gradle/app/src/main/java/`), which does the cryptography.
//!
//! Core calls the vault from its storage threads, which Java does not know: each call attaches the
//! thread it is on (`host::with_env`) and has a local reference frame of its own. An exception is
//! always cleared here and becomes an error that names its class alone: its message is the
//! system's, and nothing here vouches for what that says. Every array that held a secret is
//! overwritten before it is let go, on both sides.

use gpui_android::android::jni as host;
use host::jni_crate as jni;
use jni::objects::{JByteArray, JValue};
use jni::strings::JNIStr;
use jni::Env;
use photon::platform::android::{Keystore, Zeroizing};

const CLASS: &str = "dev.accreleus.photon.KeystoreVault";
const SEAL: &JNIStr = jni::jni_str!(jni = host::jni_crate, "seal");
const OPEN: &JNIStr = jni::jni_str!(jni = host::jni_crate, "open");

pub struct AndroidKeystore;

impl Keystore for AndroidKeystore {
    fn seal(&self, alias: &str, aad: &[u8], secret: &[u8]) -> Result<Vec<u8>, String> {
        let sealed = call(SEAL, alias, aad, secret)?;
        sealed
            .map(|sealed| sealed.to_vec())
            .ok_or_else(|| "the Keystore answered nothing".to_owned())
    }

    fn open(
        &self,
        alias: &str,
        aad: &[u8],
        sealed: &[u8],
    ) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        call(OPEN, alias, aad, sealed)
    }
}

/// `KeystoreVault.<method>(alias, aad, input)`: its answer, `None` for null.
fn call(
    method: &JNIStr,
    alias: &str,
    aad: &[u8],
    input: &[u8],
) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    host::with_env(|env| {
        let class = host::find_cached_app_class(env, CLASS)?;
        let alias = env.new_string(alias).map_err(|error| failed(env, error))?;
        let aad = env
            .byte_array_from_slice(aad)
            .map_err(|error| failed(env, error))?;
        let input = env
            .byte_array_from_slice(input)
            .map_err(|error| failed(env, error))?;
        let answer = env
            .call_static_method(
                &class,
                method,
                jni::jni_sig!(jni = host::jni_crate, "(Ljava/lang/String;[B[B)[B"),
                &[
                    JValue::Object(&alias),
                    JValue::Object(&aad),
                    JValue::Object(&input),
                ],
            )
            .and_then(|answer| answer.l())
            .map_err(|error| failed(env, error));
        overwrite(env, &input);
        let answer = answer?;
        if answer.is_null() {
            return Ok(None);
        }
        let answer = env
            .cast_local::<JByteArray>(answer)
            .map_err(|error| failed(env, error))?;
        let bytes = env
            .convert_byte_array(&answer)
            .map(Zeroizing::new)
            .map_err(|error| failed(env, error));
        overwrite(env, &answer);
        bytes.map(Some)
    })
}

/// Zero a Java array this side is done with. The collector may have moved it and left a copy, which
/// nothing can reach to overwrite.
fn overwrite(env: &mut Env<'_>, array: &JByteArray<'_>) {
    const ZEROS: [i8; 1024] = [0; 1024];
    let length = array.len(env).unwrap_or(0);
    for start in (0..length).step_by(ZEROS.len()) {
        let count = ZEROS.len().min(length - start);
        if array
            .set_region(env, start as jni::sys::jsize, &ZEROS[..count])
            .is_err()
        {
            env.exception_clear();
            return;
        }
    }
}

/// What a failed call says: the pending exception's class when there is one, which is cleared. The
/// `jni` crate's own error is not repeated, since it can carry an exception's message.
fn failed(env: &mut Env<'_>, _: jni::errors::Error) -> String {
    let Some(thrown) = env.exception_occurred() else {
        return "the call into Java failed".to_owned();
    };
    env.exception_clear();
    let name = env
        .get_object_class(&thrown)
        .and_then(|class| class.get_name(env))
        .map(|name| name.to_string());
    env.exception_clear();
    name.unwrap_or_else(|_| "an exception without a name".to_owned())
}
