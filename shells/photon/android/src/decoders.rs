//! The device's video decoders, as `DecoderList` (`gradle/app/src/main/java/`) reads them from
//! `MediaCodecList`, for core's rules to choose from. Nothing is decided here.

use gpui_android::android::jni as host;
use host::jni_crate as jni;
use quasar_client_core::capability::AndroidDecoderInfo;

const CLASS: &str = "dev.accreleus.photon.DecoderList";

/// The list, in the system's order; empty if it cannot be had. On any thread but the UI thread.
pub fn listed() -> Vec<AndroidDecoderInfo> {
    let lines = host::with_env(|env| {
        let class = host::find_cached_app_class(env, CLASS)?;
        let list = env
            .call_static_method(
                &class,
                jni::jni_str!(jni = host::jni_crate, "list"),
                jni::jni_sig!(jni = host::jni_crate, "()Ljava/lang/String;"),
                &[],
            )
            .and_then(|list| list.l());
        match list {
            Ok(list) => Ok(host::get_string(env, &list)),
            Err(error) => {
                env.exception_clear();
                Err(error.to_string())
            }
        }
    });
    let lines = lines.unwrap_or_else(|error| {
        photon::log_line!("photon-android: the decoders cannot be listed: {error}");
        String::new()
    });
    lines
        .lines()
        .filter_map(|line| {
            let decoder = AndroidDecoderInfo::from_line(line);
            if decoder.is_none() {
                photon::log_line!("photon-android: a decoder is left out: {line:?}");
            }
            decoder
        })
        .collect()
}
