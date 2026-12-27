//! Photon's player shell on GPUI (ADR-0004): macOS, and Linux.
//!
//! Add a server (address, certificate review, LAN acknowledgement), sign in, pick an app from the
//! library, and watch the live session in core's `CAMetalLayer`, which sits below GPUI's view
//! (`platform/macos/video_host.rs`). Policy is core's: the transport and certificate review are
//! `core::control_http`, the player assembly `core::server_player`; `runtime.rs` only threads it.
//! The app model (`photon::model`) is shared with iOS and tvOS; `app.rs` is the macOS view over
//! it. Debug builds add the `PHOTON_DEV_*` sign-in (`dev_login.rs`).
//!
//! This binary is the macOS host over the platform layer's macOS backend (`photon::platform`),
//! and on Linux the Linux host (`linux_app.rs`) over the Linux backend.
//!
//! - `--no-default-features` alone on macOS does not build: the library has no backend then and
//!   stops with a `compile_error!` (`platform/mod.rs`).
//! - With `--no-default-features --features platform-stub` (the portable check, the Linux CI
//!   job), it compiles to a refusal: it prints that the stub has no window host and exits with
//!   code 2. That build exists to prove the shared code compiles, not to run.

#[cfg(not(any(photon_macos, photon_linux)))]
#[allow(clippy::print_stderr)] // a one-line refusal at start-up, before any window exists
fn main() {
    eprintln!(
        "photon: the {} platform backend has no window host (this binary hosts macOS and Linux)",
        photon::platform::NAME
    );
    std::process::exit(2);
}

/// `photon --version`, and nothing else on the command line: say it and end. First in every build, so
/// it touches nothing and a debug build does not ask whose data to use.
#[cfg(any(photon_macos, photon_linux))]
fn answer_version() {
    use std::io::Write as _;
    if std::env::args_os().skip(1).eq(["--version"]) {
        let _ = writeln!(
            std::io::stdout(),
            "photon {}",
            quasar_client_core::CLIENT_BUILD_VERSION
        );
        std::process::exit(0);
    }
}

/// The command line (`photon::command_line`), or its error said and exit code 2, before any
/// window exists.
#[cfg(any(photon_macos, photon_linux))]
#[allow(clippy::print_stderr)] // the command line's own answer
fn command_line() -> photon::command_line::CommandLine {
    photon::command_line::CommandLine::parse(std::env::args_os().skip(1)).unwrap_or_else(|error| {
        eprintln!("photon: {error}");
        #[cfg(photon_macos)]
        say_in_the_systems_log(&format!("photon: {error}"));
        std::process::exit(2);
    })
}

/// Say it in macOS's own log too: nobody sees what an app prints that `open` started.
/// `log show --predicate 'process == "Photon"'` finds it. macOS's log service writes it, not this app.
#[cfg(photon_macos)]
fn say_in_the_systems_log(line: &str) {
    let Ok(line) = std::ffi::CString::new(line) else {
        return;
    };
    // SAFETY: the format is fixed and takes one string, and both outlive the call.
    unsafe { libc::syslog(libc::LOG_ERR, c"%s".as_ptr(), line.as_ptr()) };
}

/// Where the automation driver is served: `asked`, in a build that has one.
#[cfg(any(photon_macos, photon_linux))]
fn automation_socket(asked: Option<std::path::PathBuf>) -> Option<std::path::PathBuf> {
    if cfg!(feature = "automation") {
        return asked;
    }
    if asked.is_some() {
        photon::log_line!(
            "photon: --automation needs a debug build with the `automation` feature; ignored"
        );
    }
    None
}

#[cfg(photon_linux)]
mod linux_app;

/// The Linux host (`linux_app.rs`): GPUI's Linux platform (Wayland, or X11 when no Wayland
/// display is named), one window with the app's own title strip, the app model inside.
#[cfg(photon_linux)]
fn main() {
    use gpui::{
        px, size, AppContext as _, Application, Bounds, TitlebarOptions,
        WindowBackgroundAppearance, WindowBounds, WindowDecorations, WindowOptions,
    };

    answer_version();
    // An argument that nobody knows ends it here. Nothing is opened yet.
    let line = command_line();
    // Then, in a debug build: whose data it uses, or it ends here.
    #[cfg(debug_assertions)]
    photon::platform::whose_data::settle();
    // Where the automation driver's clock starts (`app_started`, README "Automation (pilot)").
    let started = quasar_client_core::timing::Instant::now();
    if line.launch.is_some() {
        // TODO(Linux): `docs/design/frontend-integration.md`, "Registration".
        photon::log_line!("photon: launching a game from the command line is macOS only; ignored");
    }

    // `--automation <unix-socket>`: also serve the automation driver there (debug builds with the
    // `automation` feature only).
    let automation = automation_socket(line.automation);

    Application::with_platform(gpui_linux::current_platform(false)).run(move |cx| {
        photon::theme::install(cx);
        photon::screens::bind_keys(cx);
        // The settings portal's Reduce Motion and contrast (read again whenever the window
        // becomes active: linux_app.rs).
        cx.set_reduce_motion(photon::platform::reduce_motion());
        cx.set_global(photon::theme::HighContrast(
            photon::platform::high_contrast(),
        ));
        // Ctrl-Q goes through the same `cx.quit()` as closing the window, so `on_app_quit`
        // (linux_app.rs) ends the session first. Hide and its kin are the Mac's: unbound here.
        cx.on_action(|_: &photon::screens::Quit, cx| cx.quit());
        photon::platform::install_menus(
            cx,
            photon::screens::menus(photon::screens::MenuState::blank(
                photon::device::Form::Desktop,
            )),
        );
        // Centred on the primary display at the Mac's first-run size (a Wayland client cannot
        // place its window; the compositor does, and keeps none of it between runs).
        let bounds = Bounds::centered(None, size(px(DEFAULT_WINDOW.0), px(DEFAULT_WINDOW.1)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Photon".into()),
                appears_transparent: true,
                traffic_light_position: None,
            }),
            // Transparent, as macOS's is: the session's picture is a subsurface below GPUI's
            // (`platform::linux::video_host`) and shows wherever the UI paints nothing, which is
            // the video region alone (every screen paints its own opaque surface).
            window_background: WindowBackgroundAppearance::Transparent,
            // The app draws its own title strip (`platform::desktop_window`), as on the Mac.
            window_decorations: Some(WindowDecorations::Client),
            app_id: Some(quasar_client_core::storage::PHOTON_APP_ID.to_owned()),
            window_min_size: Some(size(px(MIN_WINDOW.0), px(MIN_WINDOW.1))),
            ..Default::default()
        };
        cx.open_window(options, |window, cx| {
            cx.new(|cx| linux_app::PhotonView::new(window, cx, started, automation))
        })
        .expect("photon: could not open the window");
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}

/// The window's size the first time, and its minimum (the Mac's, `DEFAULT_WINDOW` below).
#[cfg(photon_linux)]
const DEFAULT_WINDOW: (f32, f32) = (1120.0, 700.0);
#[cfg(photon_linux)]
const MIN_WINDOW: (f32, f32) = (720.0, 480.0);

#[cfg(photon_macos)]
mod app;
#[cfg(all(photon_macos, feature = "automation"))]
mod scroll_synth;

#[cfg(photon_macos)]
fn main() {
    use std::rc::Rc;

    answer_version();
    // An argument that nobody knows ends it here. Nothing is opened yet, a launcher file neither.
    let line = command_line();
    // Then, in a debug build: whose data it uses, or it ends here, before a later statement makes a
    // cache folder in the home folder.
    #[cfg(debug_assertions)]
    photon::platform::whose_data::settle();
    // Before anything opens a file or starts a thread.
    photon::platform::macos::open_files::raise_limit();
    // Next (MED-13): inside Photon.app, point GStreamer at the bundled plugins and
    // scanner. It calls `setenv`, which races any concurrent `getenv`, so it runs before GPUI or
    // any Photon thread exists. A no-op outside a bundle.
    quasar_client_core::ffi_media::prepare_media_runtime();
    // Where the automation driver's clock starts (`app_started`, README "Automation (pilot)").
    let started = quasar_client_core::timing::Instant::now();

    // `--probe-media-runtime`: build every negotiated decode branch from the GStreamer this
    // process loads (the bundled one inside Photon.app), print `ok: …` or `error: …`, exit 0/1.
    // How `scripts/build/photon-macos-app.sh` proves a bundle, as the Swift shell's flag does.
    #[allow(clippy::print_stdout)] // the command-line report this flag exists to print
    if line.probe_media_runtime {
        let probe = quasar_client_core::ffi_media::media_runtime_probe();
        println!(
            "{}: {}",
            if probe.ok { "ok" } else { "error" },
            probe.detail
        );
        std::process::exit(if probe.ok { 0 } else { 1 });
    }

    // Debug builds only: clear this build's `.dev` Keychain items and exit (README, "What is kept
    // between runs"). Not compiled into a release build.
    #[cfg(debug_assertions)]
    #[allow(clippy::print_stdout)] // the command-line report this flag exists to print
    if line.forget_dev_keychain {
        if photon::platform::whose_data::folder().is_some() {
            println!("photon: a folder of its own has no Keychain items; nothing was deleted");
            std::process::exit(2);
        }
        let mut failed = false;
        let report = photon::storage::forget_dev_keychain();
        if report.is_empty() {
            println!("photon: no .dev Keychain items");
        }
        for entry in report {
            match entry {
                Ok(item) => match item.outcome {
                    Ok(()) => println!("photon: deleted {} / {}", item.service, item.account),
                    Err(error) => {
                        failed = true;
                        println!("photon: kept {} / {}: {error}", item.service, item.account);
                    }
                },
                Err((service, error)) => {
                    failed = true;
                    println!("photon: {service} could not be listed: {error}");
                }
            }
        }
        std::process::exit(i32::from(failed));
    }

    use gpui::{
        point, px, size, AppContext as _, Application, Bounds, TitlebarOptions,
        WindowBackgroundAppearance, WindowBounds, WindowOptions,
    };

    // `--automation <unix-socket>`: also serve the automation driver there (debug builds with the
    // `automation` feature only).
    let automation = automation_socket(line.automation);

    // A launch asked for on the command line (`launch_link`): given to a Photon that is running or
    // starting, else kept for this one's window.
    #[allow(clippy::print_stderr)] // the command line's own answer, before any window exists
    let (request, start_lock) = {
        use photon::platform::macos::instance::{start, Start};
        let request = match line.launch.map(|launch| launch.request()).transpose() {
            Ok(request) => request,
            Err(error) => {
                eprintln!("photon: {error}");
                std::process::exit(2);
            }
        };
        match start(request) {
            // Kept until this process exits, however it does.
            Start::Here(lock) => (request, lock.map(|lock| &*Box::leak(Box::new(lock)))),
            Start::HandedOver => std::process::exit(0),
            Start::Failed => {
                eprintln!("photon: the running Photon could not be asked to start the game");
                std::process::exit(1);
            }
        }
    };

    let platform = Rc::new(gpui_macos::MacPlatform::new(false));
    let application = Application::with_platform(platform);
    // Before `run`: a link that starts the app arrives while it is still launching.
    let links = Rc::new(photon::launch_link::Inbox::default());
    let inbox = Rc::clone(&links);
    application.on_open_urls(move |urls| inbox.deliver(urls));

    application.run(move |cx| {
        // The kit's theme and geometry from the repo's design tokens, and the form keys.
        photon::theme::install(cx);
        photon::screens::bind_keys(cx);
        // Secure text fields: the kit says when one has keyboard focus, and the macOS backend
        // then holds the system's secure event input (the kit's `input/secure.rs` has the rule).
        gpui_macos::set_secure_text_input_source(gpui_ui_kit::secure_text_input);
        // The art skeleton's pulse and any other repeating animation draw still when the person
        // asked macOS to reduce motion (read again whenever the window becomes key: app.rs).
        cx.set_reduce_motion(photon::platform::reduce_motion());
        cx.set_global(photon::theme::HighContrast(
            photon::platform::high_contrast(),
        ));
        // Cmd-Q and the app menu's Quit go through the same `cx.quit()` as closing the window, so
        // `on_app_quit` (app.rs) ends the session first. Menus after the bindings, so the item
        // shows its shortcut.
        cx.on_action(|_: &photon::screens::Quit, cx| cx.quit());
        cx.on_action(|_: &photon::screens::Hide, cx| cx.hide());
        cx.on_action(|_: &photon::screens::HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &photon::screens::ShowAll, cx| cx.unhide_other_apps());
        // The Stream menu follows the session (`app.rs` sets it again as one comes and goes).
        photon::platform::install_menus(
            cx,
            photon::screens::menus(photon::screens::MenuState::blank(photon::device::Form::Mac)),
        );
        // Before anything else quitting waits for: nothing is given to this Photon any more.
        if let Some(lock) = start_lock {
            cx.on_app_quit(move |_| {
                lock.closing();
                async {}
            })
            .detach();
        }
        // Where the window was when the app last quit (this Mac's preferences, U11): on its
        // display if that one is connected, else clamped onto the main one.
        let placement = placement(cx);
        let bounds = Bounds {
            origin: point(px(placement.x), px(placement.y)),
            size: size(px(placement.width), px(placement.height)),
        };
        let display_id = placement.display.and_then(|uuid| {
            cx.displays()
                .into_iter()
                .find(|display| display.uuid().is_ok_and(|id| id.as_u128() == uuid))
                .map(|display| display.id())
        });
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id,
            titlebar: Some(TitlebarOptions {
                title: Some("Photon".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(TRAFFIC_LIGHTS.0), px(TRAFFIC_LIGHTS.1))),
            }),
            // GPUI clears to alpha 0 so the video layer below shows through wherever the UI
            // paints nothing; every non-video pixel is covered by an opaque GPUI fill.
            window_background: WindowBackgroundAppearance::Transparent,
            window_min_size: Some(size(px(MIN_WINDOW.0), px(MIN_WINDOW.1))),
            ..Default::default()
        };
        cx.open_window(options, |window, cx| {
            cx.new(|cx| {
                let request = links.startup(request);
                let mut view =
                    app::PhotonView::new(window, cx, started, automation, placement, request)
                        .expect("photon: window setup failed");
                view.follow_links(links, window, cx);
                view
            })
        })
        .expect("photon: could not open the window");
        // Another Photon started for a game gives it to this one from here on.
        if let Some(lock) = start_lock {
            lock.ready();
        }
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}

/// The window's size the first time (nothing kept yet), its origin from the main display's
/// top-left, and its minimum.
#[cfg(photon_macos)]
const DEFAULT_WINDOW: (f32, f32, f32, f32) = (120.0, 120.0, 1120.0, 700.0);
#[cfg(photon_macos)]
const MIN_WINDOW: (f32, f32) = (720.0, 480.0);

/// Where AppKit draws the traffic lights: the first one's top-left in the title bar.
#[cfg(photon_macos)]
const TRAFFIC_LIGHTS: (f32, f32) = (14.0, 13.0);
/// The three standard window buttons' width together: three 14 pt buttons, 6 pt apart.
#[cfg(all(test, photon_macos))]
const TRAFFIC_LIGHTS_WIDTH: f32 = 3.0 * 14.0 + 2.0 * 6.0;

#[cfg(all(test, photon_macos))]
mod tests {
    use super::*;

    /// Design language §6: "the strip clears the traffic lights at every width". The strip (and
    /// the plain title bar) start their content at `title-inset` whatever the width, compact
    /// included (`screens::Chrome::macos`); the buttons end well before it, and the window's
    /// minimum is wider than the compact strip needs (`home-strip-w720`, the snapshot at the
    /// minimum width).
    #[test]
    fn the_title_bar_clears_the_traffic_lights_at_every_width() {
        let lights_end = TRAFFIC_LIGHTS.0 + TRAFFIC_LIGHTS_WIDTH;
        let inset = photon::theme::metrics::TITLE_INSET;
        assert!(
            lights_end + photon::design::tokens::S2 <= inset,
            "the traffic lights end at {lights_end} pt, the strip starts at {inset} pt"
        );
        assert_eq!(
            f32::from(photon::screens::Chrome::macos().title_inset),
            inset,
            "one inset at every width"
        );
        assert!(MIN_WINDOW.0 < photon::design::strip_compact_below());
    }
}

/// Where the window opens: the frame, full screen and display kept in this Mac's preferences
/// (`model::window::restore`), the main display first among the connected ones.
#[cfg(photon_macos)]
fn placement(cx: &gpui::App) -> photon::model::window::Placement {
    use photon::model::window::{restore, DisplayArea};
    let saved = photon::storage::preferences_store()
        .ok()
        .and_then(|store| {
            quasar_client_core::storage::ListStore::read(&store)
                .ok()
                .flatten()
        })
        .map(|bytes| photon::model::account::LocalPrefs::decode(&bytes))
        .and_then(|prefs| prefs.window);
    let primary = cx.primary_display().map(|display| display.id());
    let mut displays: Vec<(bool, DisplayArea)> = cx
        .displays()
        .into_iter()
        .filter_map(|display| {
            // The visible frame (no menu bar, no Dock), from the display's top-left.
            let visible = display.visible_bounds();
            Some((
                Some(display.id()) == primary,
                DisplayArea {
                    uuid: display.uuid().ok()?.as_u128(),
                    x: f32::from(visible.origin.x),
                    y: f32::from(visible.origin.y),
                    width: f32::from(visible.size.width),
                    height: f32::from(visible.size.height),
                },
            ))
        })
        .collect();
    // The main display first: where a window whose display is gone goes.
    displays.sort_by_key(|(main, _)| !main);
    let displays: Vec<DisplayArea> = displays.into_iter().map(|(_, area)| area).collect();
    restore(saved, &displays, DEFAULT_WINDOW, MIN_WINDOW)
}
