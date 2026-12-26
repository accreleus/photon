//! An undefined symbol fails the link. The NDK links against the oldest Android the app runs on
//! (`ANDROID_API` in `photon-build.sh`), so a call to something newer is found here; a shared
//! library would otherwise link, and then not load on that Android.
//!
//! The 16 KB memory pages that Android 15 devices may have need nothing here: the NDK aligns every
//! load segment for them since r28.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        println!("cargo::rustc-link-arg-cdylib=-Wl,-z,defs");
    }
}
