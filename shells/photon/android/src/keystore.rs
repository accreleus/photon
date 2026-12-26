//! The Android Keystore for `photon::platform::android`'s vault: the calls into `KeystoreVault`
//! (`gradle/app/src/main/java/`), which does the cryptography. Nothing is decided here.
//!
//! Core calls the vault from its storage threads, which Java does not know: each call attaches the
//! thread it is on (`host::with_env`) and has a local reference frame of its own. An exception is
//! always cleared here. Two of `KeystoreVault`'s own say that there is no key; any other becomes an
//! error that names its class alone: its message is the system's, and nothing here vouches for what
//! that says. Every array that held a secret is overwritten before it is let go.

use gpui_android::android::jni as host;
use host::jni_crate as jni;
use jni::objects::{JByteArray, JValue};
use jni::strings::JNIStr;
use jni::Env;
use photon::platform::android::{Keystore, Look, Zeroizing};

const CLASS: &str = "dev.accreleus.photon.KeystoreVault";
/// `KeystoreVault`'s exceptions, as `Class.getName()` gives them.
const NO_KEY: &str = "dev.accreleus.photon.KeystoreVault$NoKeyException";
const LOST_KEY: &str = "dev.accreleus.photon.KeystoreVault$LostKeyException";
const SEAL: &JNIStr = jni::jni_str!(jni = host::jni_crate, "seal");
const OPEN: &JNIStr = jni::jni_str!(jni = host::jni_crate, "open");

pub struct AndroidKeystore;

impl Keystore for AndroidKeystore {
    fn seal(&self, alias: &str, aad: &[u8], secret: &[u8]) -> Result<Look<Vec<u8>>, String> {
        match call(SEAL, alias, aad, secret)? {
            Look::Found(Some(sealed)) => Ok(Look::Found(sealed.to_vec())),
            Look::Found(None) => Err("the Keystore answered nothing".to_owned()),
            Look::Absent => Ok(Look::Absent),
            Look::Lost => Ok(Look::Lost),
        }
    }

    fn open(
        &self,
        alias: &str,
        aad: &[u8],
        sealed: &[u8],
    ) -> Result<Look<Option<Zeroizing<Vec<u8>>>>, String> {
        call(OPEN, alias, aad, sealed)
    }

    fn create(&self, alias: &str) -> Result<(), String> {
        host::with_env(|env| {
            let class = host::find_cached_app_class(env, CLASS)?;
            let alias = env.new_string(alias).map_err(|error| failed(env, error))?;
            env.call_static_method(
                &class,
                jni::jni_str!(jni = host::jni_crate, "create"),
                jni::jni_sig!(jni = host::jni_crate, "(Ljava/lang/String;)V"),
                &[JValue::Object(&alias)],
            )
            .map(|_| ())
            .map_err(|error| failed(env, error))
        })
    }

    /// A call that fails proves nothing.
    fn absence_is_proof(&self) -> bool {
        host::with_env(|env| {
            let class = host::find_cached_app_class(env, CLASS)?;
            env.call_static_method(
                &class,
                jni::jni_str!(jni = host::jni_crate, "absenceIsProof"),
                jni::jni_sig!(jni = host::jni_crate, "()Z"),
                &[],
            )
            .and_then(|answer| answer.z())
            .map_err(|error| failed(env, error))
        })
        .unwrap_or(false)
    }
}

/// `KeystoreVault.<method>(alias, aad, input)`: the key's answer, `None` for null.
fn call(
    method: &JNIStr,
    alias: &str,
    aad: &[u8],
    input: &[u8],
) -> Result<Look<Option<Zeroizing<Vec<u8>>>>, String> {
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
        let answer = match answer {
            Ok(answer) if answer.is_null() => return Ok(Look::Found(None)),
            Ok(answer) => answer,
            Err(name) if name == NO_KEY => return Ok(Look::Absent),
            Err(name) if name == LOST_KEY => return Ok(Look::Lost),
            Err(name) => return Err(name),
        };
        let answer = env
            .cast_local::<JByteArray>(answer)
            .map_err(|error| failed(env, error))?;
        let bytes = env
            .convert_byte_array(&answer)
            .map(Zeroizing::new)
            .map_err(|error| failed(env, error));
        overwrite(env, &answer);
        bytes.map(|bytes| Look::Found(Some(bytes)))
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
