//! Links the library for 16 KB memory pages, which Android 15 devices may have (and Google Play
//! asks for): every load segment aligned to 16 KB, which a 4 KB device loads as well.
//!
//! An undefined symbol fails the link. The NDK links against the oldest Android the app runs on
//! (`ANDROID_API` in `photon-build.sh`), so a call to something newer is found here; a shared
//! library would otherwise link, and then not load on that Android.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("android") {
        println!("cargo::rustc-link-arg-cdylib=-Wl,-z,max-page-size=16384");
        println!("cargo::rustc-link-arg-cdylib=-Wl,-z,common-page-size=16384");
        println!("cargo::rustc-link-arg-cdylib=-Wl,-z,defs");
    }
}
