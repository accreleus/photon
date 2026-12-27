//! The platform layer: everything a platform must provide for the shared model and views to run
//! on it, behind one compile-time facade.
//!
//! **How it is chosen.** `build.rs` sets one backend `cfg` from the target and the features:
//!
//! - `photon_macos` ([`macos`]): macOS with the default `platform-macos` feature;
//! - `photon_apple_mobile` ([`apple_mobile`]): iOS and tvOS, whose hosts are `apple-mobile/`'s;
//! - `photon_android` ([`android`]): Android, whose host is `android/`'s `NativeActivity`;
//! - `photon_linux` ([`linux`]): Linux, whose host is the `photon` binary's `linux_app.rs` (GPUI's
//!   Wayland and X11 platform), unless the stub is asked for;
//! - `photon_stub` ([`stub`]): only on request, with the `platform-stub` feature (the portable
//!   check on a Mac, the Linux CI job). macOS's backend wins over it; on Linux it wins.
//!
//! A target with no backend and no `platform-stub` is a `compile_error!` below: a new platform
//! never gets the stub silently. `cfg(photon_keychain)` (both Apple backends) adds the Keychain
//! as secure storage ([`keychain`]). Where the app keeps its files is [`app_dirs`]: the XDG base
//! directories on Linux, the activity's own on Android, `~/Library` everywhere else.
//!
//! **The contract.** A backend is a module exporting every name below; the facade re-exports
//! them by name and [`contract`] checks their types, so a backend that leaves one out, or gets
//! its type wrong, does not compile. A new platform is a module beside `macos`, `apple_mobile`,
//! `android`, `linux` and `stub` (start from `stub`), a `cfg` in `build.rs` and a line in the
//! selection below. A piece the platform does not have yet is an explicit, documented "not yet" in its own
//! backend (as `apple_mobile`'s menus and `linux`'s video are), never the stub's.
//!
//! | Role | Names | macOS | iOS / tvOS | Android | Linux | stub |
//! |---|---|---|---|---|---|---|
//! | video presentation surface | `Video: model::VideoSurface` | `CAMetalLayer` in an `NSView` below GPUI's | the host's `CAMetalLayer` view | the host's `SurfaceView` behind the window; no engine produces into it yet | a `wl_subsurface` below GPUI's surface, core presenting dmabufs into it (Wayland; X11 not yet) | none |
//! | frame pacing / display link | `VideoSurface::display_link` | `CADisplayLink` on the video view | the host's `CADisplayLink` | `AChoreographer`, thinned to the stream's rate; none while the app is off screen | a timer on GPUI's executors (core presents on arrival; the compositor paces the picture) | a timer on GPUI's executors |
//! | drop shadows | `draws_shadows` | yes (Metal) | no: the pinned `gpui_wgpu` draws them wrong | no: the same `gpui_wgpu` | no: the same `gpui_wgpu` | yes |
//! | backdrop glass | `blur_available`, `paint_glass` | Metal blur, tint and edge | not yet: the `glass-fallback` tint | not yet: the `glass-fallback` tint | not yet: the `glass-fallback` tint | no blur: the `glass-fallback` tint |
//! | pointer capture and raw input | `Input: model::GameInput` | `NSEvent` monitor, cursor lock, core's router | core's router for pads only; touch, keyboard and pointer not yet | core's router for touch, pads, and a hardware keyboard and mouse, with Android's pointer capture (`android_input`) | our own `wl_pointer`/`wl_keyboard` from the seat, pointer constraints and relative pointer, core's router (Wayland; X11 not yet) | none (`NoGameInput`) |
//! | gamepad backend | `Gamepads::poll`, `connected_gamepads` | GameController (`apple_gamepad`) | GameController (`apple_gamepad`, shared); tvOS's UIKit navigation left to UIKit | the activity's `InputDevice`s, key and joystick events (`android_pads`) | gilrs over evdev (`linux::gamepad`) | none |
//! | audio and mic devices | `audio()` | AVFoundation permission, core's device provider | no choice (`NoAudio`); the host's `AVAudioSession` (`.playback`); iOS mic not yet | the audio focus (`FocusAudio`), no choice; mic not yet | core's device provider (PipeWire or PulseAudio); no mic permission exists to ask | none (`NoAudio`) |
//! | secure storage | `SecureVault: SecretVault`, `secure_vault` | login keychain | the app's Keychain | one file per item, sealed by an Android Keystore key (`android_vault`); refused without a Keystore | the Secret Service (oo7), or a warned 0600 file under `$XDG_DATA_HOME` | in memory (`memory_vault`) |
//! | list file I/O | `fs::{open_list, open_named, create_private_dir, create_new_private, rename_exclusive, open_lock, Folder}` | `unix_fs` | `unix_fs` | `unix_fs`, in the app's private files directory | `unix_fs` | `portable_fs` (`std::fs`) |
//! | wake/sleep assertion | `WakeAssertion: awake::AssertionApi` | IOKit display-sleep assertion | `UIApplication.isIdleTimerDisabled` through the host's `PhotonSystem` (counted holds) | `FLAG_KEEP_SCREEN_ON` through the host's switch (counted holds); given back off screen | `org.freedesktop.ScreenSaver.Inhibit`, else the portal's idle `Inhibit` (each take a hold) | refused |
//! | app menus | `install_menus` | the menu bar | not yet: none | none: reached in the window | none, by design: the command palette covers them | none: reach them in the window |
//! | device facts, accessibility | `DeviceInfo: model::Device`, `reduce_motion`, `high_contrast`, `system_text_scale` | `NSProcessInfo`, `NSScreen`, `NSWorkspace`, `NSFont`; `Form::Mac` | the host's `UIDevice`/`UIScreen`; phone, pad or TV; `UIAccessibility` and (iOS) Dynamic Type, pushed by the host | the host's reading of the OS version and display; `Form::Phone` or `Form::Pad` by smallest width (`sw600dp`), named "this phone" and "this tablet"; the font scale, "Remove animations" and "High contrast text", pushed by the host | `Form::Desktop`; `/etc/os-release` and GPUI's display; the settings portal (`org.freedesktop.appearance`, GNOME's interface keys) | unknown, `Form::Desktop`, defaults |
//! | PyroWave decoder | `pyrowave_decoder` | core's Metal decoder on the WebTransport path (`macos::pyrowave`) | not yet | not yet | not yet | none |
//! | keyboard shortcuts | [`keys`] (every backend) | ⌘ as the primary modifier | ⌘, without the Mac's app chords; none shown on a TV, phone or pad (`keys::show_chords`) | Ctrl as the primary modifier (`keys::Os::Linux`); none shown (`keys::show_chords`) | Ctrl as the primary modifier (`keys::Os::Linux`) | the target's (`keys::Os::current`) |
//!
//! Host glue that only a macOS window host uses (the video host itself, the glass backdrops'
//! per-paint hooks, the window frame and refresh rate, the event monitor's install) stays
//! reachable as `platform::macos::*` for the macOS binary (`app.rs`); likewise
//! `platform::apple_mobile::{PhotonHost, PhotonSystem, run_display_link, set_accessibility,
//! set_controllers_to_system}` for the iOS/tvOS host. Neither is
//! part of the contract, since a port's host is its own. The Linux host (`linux_app.rs`) makes the
//! window's `platform::linux::{WaylandClient, VideoHost}` and hands them to the contract's `Video`,
//! and the Android host (`android/`) calls `platform::android::{set_directories, set_keystore,
//! set_keep_screen_on, set_accessibility, form_for, system_bars}`, feeds its `Input` the activity's events (`Raw`), tells
//! `foreground()` what becomes of the activity and hands the contract's `Video` a
//! `platform::android::VideoView` over its Java views.
//!
//! [`keys`] is pure and compiles for every backend: the model may read chord labels from it and
//! stay platform-free.

pub mod keys;

/// The process's own resource readings, for the automation driver's `resources` command only.
#[cfg(feature = "automation")]
pub mod resources;

#[cfg(not(any(
    photon_macos,
    photon_apple_mobile,
    photon_android,
    photon_linux,
    photon_stub
)))]
compile_error!(
    "photon has no platform backend for this target. macOS takes the default `platform-macos` \
     feature; iOS and tvOS have `platform::apple_mobile`, Android `platform::android`, Linux \
     `platform::linux`. For a compile check of the shared code anywhere else, ask for the stub explicitly with \
     `--features platform-stub` \
     (scripts/check/check-photon-portable.sh); a real port adds its backend (src/platform/mod.rs)."
);

#[cfg(photon_keychain)]
pub mod keychain;

pub mod app_dirs;

pub mod start_lock;

#[cfg(any(photon_macos, photon_apple_mobile, photon_android, photon_linux))]
pub mod unix_fs;

/// GameController pads, read the same way on macOS, iOS and tvOS.
#[cfg(any(photon_macos, photon_apple_mobile))]
pub mod apple_gamepad;

#[cfg(photon_stub)]
pub mod portable_fs;

/// The in-memory vault: the stub's secure storage, and a debug build's that was given a folder of its
/// own ([`whose_data`]).
#[cfg(any(photon_stub, all(debug_assertions, any(photon_macos, photon_linux))))]
pub mod memory_vault;

/// Whose data a debug build of the macOS and Linux app uses. Not in a release build.
#[cfg(all(debug_assertions, any(photon_macos, photon_linux)))]
pub mod whose_data;

#[cfg(any(photon_apple_mobile, photon_android, photon_linux, photon_stub))]
mod tint;

#[cfg(photon_macos)]
pub mod macos;
#[cfg(photon_macos)]
use macos as backend;

#[cfg(photon_apple_mobile)]
pub mod apple_mobile;
#[cfg(photon_apple_mobile)]
use apple_mobile as backend;

/// What the Android backend decides without Android, tested on every target.
#[cfg(any(photon_android, test))]
mod android_rules;

/// What Android's activity life means for the app, tested on every target against the real model.
#[cfg(any(photon_android, test))]
mod android_lifecycle;

/// Android's audio focus, less the calls themselves, tested on every target.
#[cfg(any(photon_android, test))]
mod android_audio_focus;

/// Who a debug run on the fake engine claims decoders to, tested on every target.
#[cfg(any(photon_android, test))]
mod android_claims;

/// Android's secure storage, less the Keystore calls themselves, tested on every target.
#[cfg(any(photon_android, test))]
mod android_vault;

/// Android's game input: its controllers, its key codes, and core's router behind them. Without
/// Android too, so also tested on every target.
#[cfg(any(photon_android, test))]
mod android_input;
#[cfg(any(photon_android, test))]
mod android_keys;
#[cfg(any(photon_android, test))]
mod android_pads;

/// Where Android's video view goes, without Android, tested on every target. The target an engine
/// gets the surface from is core's (`media_candidate::android_target`).
#[cfg(any(photon_android, test))]
mod android_video;

/// What Android's debug-only video probe feeds and paints, tested on every target.
#[cfg(any(all(photon_android, feature = "fake-engine", debug_assertions), test))]
pub mod android_probe;

#[cfg(photon_android)]
pub mod android;
#[cfg(photon_android)]
use android as backend;

#[cfg(photon_linux)]
pub mod linux;
#[cfg(photon_linux)]
use linux as backend;

#[cfg(photon_stub)]
pub mod stub;
#[cfg(photon_stub)]
use stub as backend;

/// `name`, if it is one entry of a directory: never empty, a path, `.` or `..`.
fn entry_name(name: &str) -> std::io::Result<&str> {
    use std::path::{Component, Path};
    let mut parts = Path::new(name).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(only)), None) if only == name => Ok(name),
        _ => Err(std::io::ErrorKind::InvalidFilename.into()),
    }
}

/// The app runs in a desktop window whose title bar is its own strip (a press there drags the
/// window, a double-click zooms): macOS, and the Linux and Windows desktops. Not iOS, tvOS or
/// Android.
/// Decided by the target, not the backend, so the stub keeps the Mac's layout on a Mac.
pub const fn desktop_window() -> bool {
    cfg!(any(
        target_os = "macos",
        target_os = "linux",
        target_os = "windows"
    ))
}

/// This build is Android's: where the shared code says or does something that is neither a
/// backend's piece nor a `Form`'s alone (a phone here is "this phone", not "this iPhone").
pub const fn android() -> bool {
    cfg!(photon_android)
}

/// A dead key's keystroke is named by the mark it would put on the next letter ("´"), and
/// carries no character of its own: the Mac. Elsewhere the name is the key's place on a US
/// keyboard, or the platform joins mark and letter itself, so a name there is never text.
/// Decided by the target, as [`desktop_window`] is.
pub const fn dead_key_named_by_its_mark() -> bool {
    cfg!(target_os = "macos")
}

pub use backend::{
    // audio and mic devices
    audio,
    // backdrop glass
    blur_available,
    // gamepad backend
    connected_gamepads,
    // drop shadows
    draws_shadows,
    // list file I/O
    fs,
    // device facts and accessibility settings
    high_contrast,
    // app menus
    install_menus,
    paint_glass,
    // PyroWave decoder (WebTransport, OF2-P)
    pyrowave_decoder,
    reduce_motion,
    // secure storage
    secure_vault,
    system_text_scale,
    DeviceInfo,
    Gamepads,
    // pointer capture and raw input
    Input,
    SecureVault,
    // video presentation surface and its display link
    Video,
    // wake/sleep assertion
    WakeAssertion,
    NAME,
};

/// The contract's types, checked at compile time: never called.
#[allow(dead_code)]
fn contract() {
    use quasar_client_core::input::GamepadSnapshot;
    use quasar_client_core::storage::{SecretVault, VaultNaming};

    fn video<T: crate::model::VideoSurface + 'static>() {}
    fn input<T: crate::model::GameInput + 'static>() {}
    fn device<T: crate::model::Device + 'static>() {}
    fn vault<T: SecretVault + 'static>() {}
    fn wake<T: crate::awake::AssertionApi + Default>() {}
    fn gamepads<T: Default>() {}

    video::<Video>();
    input::<Input>();
    device::<DeviceInfo>();
    vault::<SecureVault>();
    wake::<WakeAssertion>();
    gamepads::<Gamepads>();
    let _: fn(&mut Gamepads) -> Vec<GamepadSnapshot> = Gamepads::poll;
    let _: fn() -> usize = connected_gamepads;
    let _: fn(VaultNaming) -> SecureVault = secure_vault;
    let _: fn() -> std::sync::Arc<dyn crate::model::audio::Audio> = audio;
    let _: fn() -> bool = blur_available;
    let _: fn() -> bool = draws_shadows;
    let _: fn(crate::glass::Style, gpui::Bounds<gpui::Pixels>, &mut gpui::Window) = paint_glass;
    let _: fn(&mut gpui::App, Vec<gpui::Menu>) = install_menus;
    let _: fn() -> crate::device::PyroWaveDecoder = pyrowave_decoder;
    let _: fn() -> bool = reduce_motion;
    let _: fn() -> crate::design::Contrast = high_contrast;
    let _: fn() -> f32 = system_text_scale;
    let _: fn(&std::path::Path) -> std::io::Result<std::fs::File> = fs::open_list;
    let _: fn(&std::path::Path) -> std::io::Result<std::fs::File> = fs::open_named;
    let _: fn(&std::path::Path) -> std::io::Result<()> = fs::create_private_dir;
    let _: fn(&std::path::Path) -> std::io::Result<std::fs::File> = fs::create_new_private;
    let _: fn(&std::path::Path, &std::path::Path) -> std::io::Result<()> = fs::rename_exclusive;
    let _: fn(&std::path::Path) -> std::io::Result<std::fs::File> = fs::open_lock;
    let _: fn(&std::path::Path) -> std::io::Result<fs::Folder> = fs::Folder::open;
    let _: fn(&fs::Folder, &str) -> std::io::Result<std::fs::File> = fs::Folder::open_file;
    let _: fn(&fs::Folder, &str) -> std::io::Result<std::fs::File> = fs::Folder::create_new;
    let _: fn(&fs::Folder, &str) -> std::io::Result<()> = fs::Folder::remove;
    let _: &str = NAME;
}
