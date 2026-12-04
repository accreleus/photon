//! Photon's GTK4 / libadwaita player shell for Linux (NCR-08).
//!
//! The shell is thin by construction. Every policy decision — authentication, library, launch
//! admission, session lifecycle, recovery, teardown, health reporting, held-input release —
//! belongs to `quasar_client_core::player`, which this binary drives through exactly three
//! calls: `dispatch`, `state`, and the input sink. Nothing here speaks the control-plane
//! protocol, decides a retry, or sees a decoded frame.
//!
//! What legitimately lives on this side is platform: the window, the widgets, the saved server
//! list and its transport-trust decisions, the evdev keycode conversion, the controller reader,
//! and the `GdkPaintable` the video sink publishes.
//!
//! Run `photon-linux --help` for the environment it reads.

mod app;
mod capability;
mod config;
mod dev;
mod engine;
mod frame_clock;
mod gamepad;
mod input;
mod pages;
mod runtime;
mod session_end;
mod smoke;
mod tls;
mod transport;

use adw::prelude::*;

const USAGE: &str = "\
photon-linux — the Photon player for Linux (Wayland).

Usage:
  photon-linux [--help]

Environment:
  PHOTON_DEV_API         Control-plane base URL for the dev auto-login.
  PHOTON_DEV_TOKEN       Pre-minted bearer token for it.
  PHOTON_DEV_TLS_SHA256  SHA-256 of the DER leaf certificate that control plane must present.
                         All three are required together; the certificate is pinned only on an
                         exact match, and no match means no login.

  PHOTON_SMOKE_SECONDS   Headless verification mode: narrate every policy state change to
                         stderr as `photon-smoke:` lines, then after N seconds print a verdict
                         and quit. Exits 0 only if the run reached the library with at least one
                         app. Observes only — it drives nothing and skips nothing.

  PHOTON_SMOKE_LAUNCH=1  With the above: launch the first library app on its first eligible
                         profile, so a frame is actually decoded. The bar becomes a stream that
                         reached Playing. The session is stopped and deleted at the deadline.

  PHOTON_SMOKE_PROFILE   With the above: launch this exact profile id (e.g. 720p60) instead of
                         the first eligible one, to pin the codec rung under test. No fallback -
                         a value matching no profile launches nothing and exits 11.

  XDG_CONFIG_HOME        Where the server list and saved sign-ins are kept
                         ($XDG_CONFIG_HOME/photon, else ~/.config/photon).
  GST_PLUGIN_PATH        Where GStreamer looks for elements, including gtk4paintablesink.
";

fn main() -> glib::ExitCode {
    if std::env::args().any(|argument| argument == "--help" || argument == "-h") {
        println!("{USAGE}");
        return glib::ExitCode::SUCCESS;
    }

    // Name the process-wide rustls provider explicitly rather than letting whichever dependency
    // gets there first decide. An `Err` means one is already installed, which is not a failure:
    // every config in `tls.rs` names its provider anyway, so nothing depends on this succeeding.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let application = adw::Application::builder()
        .application_id(app::APP_ID)
        .build();

    application.connect_startup(|_| load_stylesheet());

    // Read once, before the loop starts, so an unusable `PHOTON_SMOKE_SECONDS` is refused before
    // anything else happens rather than after a run that would have exited 0.
    let smoke = smoke::Smoke::from_env();

    // `Rc<App>` is kept alive by the widget callbacks it owns, which is what a GTK app's
    // lifetime is; the activation closure only needs to build it.
    let smoke_for_activate = smoke.clone();
    application.connect_activate(move |application| {
        let _app = app::App::build(application, smoke_for_activate.clone());
    });

    // Deliberately no CLI argument handling in GTK: `--help` is handled above, and every other
    // argument would be a GTK option this shell does not want to advertise.
    let exit = application.run_with_args::<&str>(&[]);

    match smoke {
        // The verdict is the point of a verification run, so it — not GTK's view of a clean
        // shutdown — is what the process reports. `process::exit` rather than a `glib::ExitCode`
        // conversion because this is the one value the harness branches on and it should not
        // depend on how a binding chooses to represent statuses.
        Some(smoke) => std::process::exit(smoke.exit_code()),
        None => exit,
    }
}

/// Install the v3 token stylesheet for the whole display.
fn load_stylesheet() {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(include_str!("style.css"));
    match gdk4::Display::default() {
        Some(display) => gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        ),
        None => eprintln!("photon: no display; the stylesheet was not installed"),
    }
}
