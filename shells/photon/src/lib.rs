//! Photon's GPUI shell, as a library: the app model, the screens and the platform adapters the
//! macOS binary, the snapshot renderer and the iOS/tvOS staticlib (`apple-mobile/`) share.
//!
//! - `model`: the app model, everything that is neither GPUI nor a platform API, driven through
//!   the small traits in `model::platform`; `view`: what every GPUI view does with it.
//! - `runtime`: one `Player` per server on its own worker thread, behind the `Runtime` trait.
//! - `theme`: the repo's design tokens, and the kit theme built from them.
//! - `screens`: the screens as pure functions of props, out of `gpui-ui-kit` components.
//! - `storage`: the Keychain and server-list adapters for `core::storage`.
//! - `fixtures` (feature `fixtures`): fixed screen states; `snapshot` (feature `snapshots`, macOS):
//!   those rendered offscreen to PNG.
//!
//! - `epoch`: which runtime an event belongs to; events from a replaced runtime are dropped, and
//!   an alert about one runtime's sign-in is not shown for the next.
//! - `local_jobs`: the thread for vault writes that no runtime shutdown may drop (sign-out, remove),
//!   and what quitting waits for.
//! - `notes`: what the screens say about storage and sign-ins, and what the fields hold, as
//!   plain state (tested without a window).
//! - `retiring`: the rule for when a retired runtime and its layer may be dropped.
//! - `device`: the facts the capability report carries.
//! - `elements`: the stable id of every interactive element, and what is on a given screen.
//! - `automation` (feature `automation`, debug builds only): the driver behind `--automation`.
//! - feature `fake-engine` (debug builds only): `runtime` builds each player with core's fake media
//!   engine instead of GStreamer, for the offline stack.
//! - `entry`: what a C entry point runs its body in, so no panic crosses `extern "C"`.
//! - `frames`: when a host may draw (not in the background).
//! - `dev_login` (debug builds): the `PHOTON_DEV_*` sign-in.
//!
//! - `command_line`: the binary's arguments, read once.
//! - `launch_link`: a launch asked for by the command line, a `photon://` link or a launcher file.
//! - `launcher_files`: one such file per game, written for a frontend to list.
//! - `game_input`: core's input router plus the pointer lock and redraws (platform-free, so the
//!   headless tests drive it); `input_trace`: in debug builds only, `PHOTON_INPUT_TRACE=1` prints
//!   what game input routes and sends.
//!
//! - `platform`: everything a platform provides (video surface, display link, glass, input and
//!   pads, audio, secure storage, the wake assertion, menus, device facts, keyboard chords),
//!   behind one facade: the macOS backend, the iOS/tvOS backend (`platform::apple_mobile`), or,
//!   only when asked for with the `platform-stub` feature, the stub that compiles everywhere. A
//!   target with no backend and no stub does not compile. Nothing outside `platform` names an
//!   OS API, so the shared code builds for any target with the stub (README, "Platform layer").
//!   `snapshot` (macOS backend) renders offscreen through GPUI's Metal renderer. The window and
//!   its glue stay in the `photon` binary, the macOS host.

/// Every log line goes through core's `log_line!` (`quasar_client_core::logging`), which cannot
/// panic when stderr is unwritable as `eprintln!` does; `Cargo.toml` makes a direct `eprintln!` /
/// `println!` a clippy warning.
pub use quasar_client_core::log_line;

// The scripted WebTransport agent (self-signed certificates, scripted streams) is for
// fake-quasar and tests. A release build of the app that links it fails here: something turned
// on core's `webtransport-agent` for the app itself.
#[cfg(not(debug_assertions))]
const _: () = assert!(
    !quasar_client_core::webtransport::AGENT_COMPILED,
    "core's webtransport-agent feature is on in a release build of the app"
);

pub mod awake;
pub mod command_line;
pub mod design;
#[cfg(debug_assertions)]
pub mod dev_login;
pub mod device;
pub mod elements;
pub mod entry;
pub mod epoch;
pub mod frames;
pub mod game_input;
pub mod glass;
pub mod glyphs;
pub mod held_keys;
pub mod input_trace;
pub mod launch_link;
pub mod launcher_files;
pub mod local_jobs;
pub mod model;
pub mod notes;
pub mod platform;
pub mod retiring;
pub mod runtime;
pub mod screens;
pub mod storage;
pub mod theme;
pub mod view;
pub mod wake;

// The fixture capabilities (a control plane where any password signs in, a made-up certificate
// review, an in-memory vault) must not reach a release build of a mobile library, whichever
// feature asked for them (`apple-mobile`'s or `android`'s `seed`, or `photon/fixtures` named directly). On macOS
// they serve only the snapshot renderer and the tests.
#[cfg(all(
    feature = "fixtures",
    not(debug_assertions),
    any(photon_apple_mobile, photon_android)
))]
compile_error!("the `fixtures` feature is for debug builds only on iOS, tvOS and Android");

#[cfg(any(test, feature = "fixtures"))]
pub mod fixtures;

// The automation driver (`--automation <socket>`) drives the app from outside: it must never be
// in a release build, whatever asked for the feature (`scripts/build/photon-macos-app.sh
// --release` refuses features too). The dev-app profile keeps `debug_assertions` on.
#[cfg(all(feature = "automation", not(debug_assertions)))]
compile_error!("the `automation` feature is for debug builds only (debug_assertions on)");

#[cfg(feature = "automation")]
pub mod automation;

// The fake media engine (core's `media_fake`) in place of GStreamer: offline runs against
// `fake-quasar` (README, "Offline (fake) stack"). A build that cannot play a real stream must never
// ship, so like `automation` it is a debug-build feature only.
#[cfg(all(feature = "fake-engine", not(debug_assertions)))]
compile_error!("the `fake-engine` feature is for debug builds only (debug_assertions on)");
// TEST-ONLY: core's hold on the engine's own peer-connection rebuild (lab tests). Never shipped.
#[cfg(all(feature = "test-hold-rebuild", not(debug_assertions)))]
compile_error!("the `test-hold-rebuild` feature is for debug builds only (debug_assertions on)");
#[cfg(all(photon_macos, feature = "snapshots"))]
pub mod snapshot;
