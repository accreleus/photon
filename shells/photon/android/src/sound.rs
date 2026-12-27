//! Android's audio focus for `photon::platform::android`: the calls into `SoundFocus`
//! (`gradle/app/src/main/java/`), and its word back. Nothing is decided here.

use std::ffi::c_void;

use gpui_android::android::jni as host;
use host::jni_crate as jni;
use jni::objects::JValue;
use photon::platform::android::{audio_focus_changed, Answer, FocusApi};

const CLASS: &str = "dev.accreleus.photon.SoundFocus";

pub struct AndroidFocus;

impl FocusApi for AndroidFocus {
    fn ask(&self, request: i32) -> Answer {
        let answer = host::with_env(|env| {
            let class = host::find_cached_app_class(env, CLASS)?;
            let activity = host::activity(env)?;
            env.call_static_method(
                &class,
                jni::jni_str!(jni = host::jni_crate, "request"),
                jni::jni_sig!(jni = host::jni_crate, "(Landroid/content/Context;I)I"),
                &[JValue::Object(&activity), JValue::Int(request)],
            )
            .and_then(|answer| answer.i())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })
        });
        match answer {
            Ok(answer) => Answer::from_android(answer),
            Err(error) => {
                photon::log_line!("photon-android: the audio focus cannot be asked for: {error}");
                Answer::Failed
            }
        }
    }

    fn give_back(&self) {
        let given = host::with_env(|env| {
            let class = host::find_cached_app_class(env, CLASS)?;
            let activity = host::activity(env)?;
            env.call_static_method(
                &class,
                jni::jni_str!(jni = host::jni_crate, "giveBack"),
                jni::jni_sig!(jni = host::jni_crate, "(Landroid/content/Context;)V"),
                &[JValue::Object(&activity)],
            )
            .map(|_| ())
            .map_err(|error| {
                env.exception_clear();
                error.to_string()
            })
        });
        if let Err(error) = given {
            photon::log_line!("photon-android: the audio focus is not given back: {error}");
        }
    }
}

/// `SoundFocus.nativeChanged`, on Android's UI thread. It takes two numbers and nothing of Java's, so
/// neither pointer is used.
#[no_mangle]
pub extern "C" fn Java_dev_accreleus_photon_SoundFocus_nativeChanged(
    _env: *mut c_void,
    _class: *mut c_void,
    request: i32,
    change: i32,
) {
    audio_focus_changed(request, change);
}
