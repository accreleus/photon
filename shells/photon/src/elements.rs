//! The stable ids of every interactive element the screens draw, in one place, and the list of
//! what is on a given [`Screen`].
//!
//! `screens.rs` gives each button, field, checkbox and alert close control the id named here as
//! its GPUI element id (`Button::new(id, …)`, `Input::new(id)`, …), so the ids this module lists
//! are the ids that are drawn. The automation driver (`photon::automation`, feature
//! `automation`) addresses elements by these ids and dispatches each to the same `AppModel`
//! method the element's action calls. No GPUI here: [`elements`] reads the screen's props only.

use std::sync::Arc;

use quasar_client_core::ui::ActionId;
use uuid::Uuid;

use crate::model::account::Account;
use crate::model::game::SettingsAction;
use crate::model::grid::{Block, Layout};
use crate::model::library::{KindFilter, SortMode};
use crate::model::nav::Destination;
use crate::model::spatial::{FocusMap, Spot};
use crate::screens::{
    AddStep, Frame, Game, GameStatus, HeroPanel, Home, LaunchPanel, Library, Page, Palette,
    RailKind, Screen, SignIn,
};

// --- add a server ------------------------------------------------------------------------------

/// The address field.
pub const ADD_SERVER_ADDRESS: &str = "add-server.address";
/// "Continue".
pub const ADD_SERVER_SUBMIT: &str = "add-server.submit";
/// "Details" / "Hide details" under a refusal: the raw socket or TLS error.
pub const ADD_SERVER_DETAILS: &str = "add-server.details";
/// "Checking the server": cancels the launch asked for from outside that waits for it.
pub const ADD_SERVER_CANCEL_LAUNCH: &str = "add-server.cancel-launch";
/// The answer to a launch for a server other than the one used last: open that one.
pub const ADD_SERVER_SWITCH: &str = "add-server.switch-server";
/// "Saved servers" (only when servers are saved).
pub const ADD_SERVER_SAVED_SERVERS: &str = "add-server.saved-servers";
/// The certificate dialog's "Trust this certificate".
pub const CERTIFICATE_TRUST: &str = "certificate.trust";
/// The certificate dialog's "Back".
pub const CERTIFICATE_BACK: &str = "certificate.back";
/// The plain-HTTP acknowledgement's "Continue over HTTP".
pub const LAN_ACCEPT: &str = "lan.accept";
/// The plain-HTTP acknowledgement's "Back".
pub const LAN_BACK: &str = "lan.back";

// --- sign in -----------------------------------------------------------------------------------

pub const SIGN_IN_EMAIL: &str = "sign-in.email";
pub const SIGN_IN_PASSWORD: &str = "sign-in.password";
/// "Remember password on this Mac".
pub const SIGN_IN_REMEMBER: &str = "sign-in.remember";
pub const SIGN_IN_SUBMIT: &str = "sign-in.submit";
pub const SIGN_IN_CHANGE_SERVER: &str = "sign-in.change-server";

// --- saved servers -----------------------------------------------------------------------------

/// "Add a server".
pub const SERVERS_ADD: &str = "servers.add";
/// The remove dialog's "Remove".
pub const REMOVE_CONFIRM: &str = "remove.confirm";
/// The remove dialog's "Cancel".
pub const REMOVE_CANCEL: &str = "remove.cancel";

// --- the signed-in frame -----------------------------------------------------------------------

/// The bar's back button (also ⌘[ and Escape).
pub const NAV_BACK: &str = "nav.back";
/// The nav items, in the bar's order (⌘1, ⌘2). Search has none: the strip's search field
/// ([`FRAME_SEARCH`]) is its entry (⌘3 and ⌘K). Nor has Account: the avatar's menu does
/// ([`FRAME_ACCOUNT_SETTINGS`]; ⌘4).
pub const NAV_HOME: &str = "nav.home";
pub const NAV_LIBRARY: &str = "nav.library";
/// "Account settings", first in the account menu (open only while the menu is).
pub const FRAME_ACCOUNT_SETTINGS: &str = "frame.account-settings";
/// "Sign out", in the account menu (open only while the menu is).
pub const FRAME_SIGN_OUT: &str = "frame.sign-out";
/// "Change server", in the account menu (open only while the menu is).
pub const FRAME_CHANGE_SERVER: &str = "frame.change-server";
/// The strip's search field, the Search entry: opens the palette (as ⌘K and ⌘3).
pub const FRAME_SEARCH: &str = "frame.search";
/// The strip's account avatar: opens and closes the account menu.
pub const FRAME_ACCOUNT: &str = "frame.account";
/// Couch mode's prompt over Home (Back at Home's root): Leave Couch mode, and Stay.
pub const COUCH_LEAVE: &str = "couch.leave";
pub const COUCH_STAY: &str = "couch.stay";
/// Couch mode's on-screen keyboard: the key under its cursor (where the ring is; the keys are not
/// kit controls and take no GPUI focus, so they are not listed).
pub const OSK_KEY: &str = "osk.key";
/// Home's "Browse the library", at the page's foot.
pub const HOME_OPEN_LIBRARY: &str = "home.open-library";
/// The hero's Play (Continue playing for a live session, U9): launches the featured app's default profile, as a
/// tile's Play does. Ends in `.launch`, as every launch control's id does.
pub const HOME_HERO_LAUNCH: &str = "home.hero.launch";
/// The hero's "Details": the featured app's game page.
pub const HOME_HERO_OPEN: &str = "home.hero.open";
/// Home's Retry, over a library that could not be loaded.
pub const HOME_RETRY: &str = "home.retry";
/// The game page's Play: what the settings line names (no profile where the server's own pick
/// streams here, as a tile's Play; else the selection).
pub const GAME_LAUNCH: &str = "game.launch";
/// The game page's heart.
pub const GAME_FAVOURITE: &str = "game.favourite";
/// The settings line's Change: opens the launch options (U6).
pub const GAME_SETTINGS_CHANGE: &str = "game.settings.change";
/// The settings line's Retry, in Change's place when the app's menu or the preferences did not
/// load.
pub const GAME_SETTINGS_RETRY: &str = "game.settings.retry";
/// "Use recommended (…)" beside Change, while this game's own settings hold the selection.
pub const GAME_SETTINGS_RECOMMENDED: &str = "game.settings.recommended";
/// The launch options panel's Close (its ×).
pub const GAME_OPTIONS_CLOSE: &str = "game.options.close";
/// The launch options panel's Cancel.
pub const GAME_OPTIONS_CANCEL: &str = "game.options.cancel";
/// The launch options panel's Play now.
pub const GAME_OPTIONS_LAUNCH: &str = "game.options.launch";
/// The launch options panel's Set as default.
pub const GAME_OPTIONS_DEFAULT: &str = "game.options.default";
/// "Try again", over a library that did not load.
pub const GAME_RETRY: &str = "game.retry";
/// "Back to library", for an app the library does not hold.
pub const GAME_MISSING: &str = "game.missing";

// --- the library -------------------------------------------------------------------------------

/// The library's (and the search page's) search field.
pub const LIBRARY_SEARCH: &str = "library.search";
/// The Library page's region (its landmark, labelled "Library": the page draws no heading).
pub const LIBRARY_PAGE: &str = "library.page";
/// The button of an empty state that undoes the filter, the genre or the search.
pub const LIBRARY_EMPTY_ACTION: &str = "library.empty.action";
/// The genre filter's "All genres".
pub const LIBRARY_GENRE_ALL: &str = "library.genre.all";
/// The ⌘K palette's field.
pub const PALETTE_SEARCH: &str = "palette.search";

/// A tile: `library.app.<app-id>.open` (Return opens the game's page).
pub fn app_open(id: Uuid) -> String {
    format!("library.app.{id}.open")
}

/// A tile's heart: `library.app.<app-id>.favourite`.
pub fn app_favourite(id: Uuid) -> String {
    format!("library.app.{id}.favourite")
}

/// Reserved `home.<part>` prefixes owned by non-rail Home controls or the game page's rail.
const RESERVED_HOME_RAIL_IDS: &[&str] = &["hero", "open-library", "retry", "related"];

/// Whether `part` is a valid rail id segment for `home.<part>.<app-id>.<open|launch>`:
/// non-empty ASCII `[a-z0-9][a-z0-9_-]*` (matching the contract's section `id` alphabet, never
/// containing `.`), and not one of the reserved `home.*` names.
pub fn is_valid_home_rail_id(part: &str) -> bool {
    let bytes = part.as_bytes();
    !bytes.is_empty()
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
        && !RESERVED_HOME_RAIL_IDS.contains(&part)
}

/// Sanitise a server section `id` into a valid Home rail id segment. Contract-valid non-reserved
/// ids pass through unchanged; odd characters fold to `-`, reserved names get a `section-`
/// prefix, and empty/punctuation-only ids fall back to `section`.
pub fn sanitize_home_rail_id(raw: &str) -> String {
    if is_valid_home_rail_id(raw) {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len().min(48));
    let mut last_dash = false;
    for ch in raw.chars() {
        if out.len() >= 48 {
            break;
        }
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            last_dash = false;
        } else if ch == '_' {
            if !out.is_empty() {
                out.push('_');
                last_dash = false;
            }
        } else if !out.is_empty() && !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    while out.ends_with('-') || out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() {
        return "section".to_owned();
    }
    if RESERVED_HOME_RAIL_IDS.contains(&out.as_str()) {
        return format!("section-{out}");
    }
    debug_assert!(is_valid_home_rail_id(&out));
    out
}

/// A Home rail's tile for a given rail id: `home.<rail-id>.<app-id>.open`.
pub fn home_section_tile(rail_id: &str, id: Uuid) -> String {
    format!("home.{rail_id}.{id}.open")
}

/// A Home rail tile's Play for a given rail id: `home.<rail-id>.<app-id>.launch`.
pub fn home_section_tile_launch(rail_id: &str, id: Uuid) -> String {
    format!("home.{rail_id}.{id}.launch")
}

/// A rail's tile: `home.<rail.id>.<app-id>.open` on Home, `game.related.<app-id>.open` on a game
/// page's More like this rail.
pub fn rail_tile(rail: &crate::screens::Rail, id: Uuid) -> String {
    match rail.kind {
        RailKind::Related => format!("game.related.{id}.open"),
        _ => home_section_tile(&rail.id, id),
    }
}

/// A rail tile's Play: `home.<rail.id>.<app-id>.launch` on Home, `game.related.<app-id>.launch` on
/// a game page's More like this rail.
pub fn rail_tile_launch(rail: &crate::screens::Rail, id: Uuid) -> String {
    match rail.kind {
        RailKind::Related => format!("game.related.{id}.launch"),
        _ => home_section_tile_launch(&rail.id, id),
    }
}

/// A built-in Home rail's tile: `home.<highlights|recent|favourites>.<app-id>.open` (opens the
/// game's page). One id per rail, as one app can sit on several. A game page's More like this tile
/// is `game.related.<app-id>.open`.
pub fn home_tile(kind: RailKind, id: Uuid) -> String {
    match kind {
        RailKind::Related => format!("game.related.{id}.open"),
        _ => home_section_tile(kind.id_part(), id),
    }
}

/// A built-in rail tile's Play (shown on hover or focus): `home.<rail>.<app-id>.launch`,
/// `game.related.<app-id>.launch` on a game page's More like this.
pub fn home_tile_launch(kind: RailKind, id: Uuid) -> String {
    match kind {
        RailKind::Related => format!("game.related.{id}.launch"),
        _ => home_section_tile_launch(kind.id_part(), id),
    }
}

/// A kind filter segment: `library.kind.<all|favourites|games|desktops|launchers>`.
pub fn kind_choice(kind: KindFilter) -> String {
    format!("library.kind.{}", kind.value())
}

/// A sort segment: `library.sort.<az|recent|most|added>`.
pub fn sort_choice(sort: SortMode) -> String {
    format!("library.sort.{}", sort.value())
}

/// A genre's id part: lower case, every run of other characters one `-` (`Role-playing` →
/// `role-playing`).
pub fn genre_slug(genre: &str) -> String {
    let mut slug = String::new();
    for c in genre.to_lowercase().chars() {
        if c.is_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_matches('-').to_owned()
}

/// A genre chip: `library.genre.<slug>`.
pub fn genre_choice(genre: &str) -> String {
    format!("library.genre.{}", genre_slug(genre))
}

/// A letter of the A–Z index: `library.index.<A…Z>`, `library.index.num` for `#`.
pub fn index_letter(letter: char) -> String {
    if letter == '#' {
        "library.index.num".to_owned()
    } else {
        format!("library.index.{letter}")
    }
}

/// The palette's n-th result row: `palette.item.<n>`.
pub fn palette_item(index: usize) -> String {
    format!("palette.item.{index}")
}

/// Whether the ring on `ring` stands for focus on `focused` though GPUI focus is elsewhere: the
/// palette's active row while focus stays in its field (an active descendant, as ARIA's
/// `aria-activedescendant`).
pub fn rings_for(ring: &str, focused: &str) -> bool {
    ring == focused || (focused == PALETTE_SEARCH && ring.starts_with("palette.item."))
}

/// The strip item of `destination`: its nav item, or for Search the strip's search field.
pub const fn nav_item(destination: Destination) -> &'static str {
    match destination {
        Destination::Home => NAV_HOME,
        Destination::Library => NAV_LIBRARY,
        Destination::Search => FRAME_SEARCH,
        Destination::Account => FRAME_ACCOUNT,
    }
}

/// The destination whose nav item `id` is (the search field opens the palette, not a route).
pub fn nav_destination(id: &str) -> Option<Destination> {
    Destination::STRIP
        .into_iter()
        .find(|destination| nav_item(*destination) == id)
}

// --- session -----------------------------------------------------------------------------------
/// "End session".
pub const SESSION_END: &str = "session.end";
/// The picture: a primary click on it captures input.
pub const SESSION_VIDEO: &str = "session.video";
/// Where the focus stands in the picture, in a desktop window. Not a control: nothing presses it.
pub const SESSION_PLACE: &str = "session.place";

// --- the HUD (U8) -----------------------------------------------------------------------------
/// The HUD itself (a plain div: carries the accessibility id).
pub const HUD: &str = "hud";
/// Capture or release the mouse and keyboard (the bar's button).
pub const HUD_CAPTURE: &str = "hud.capture";
/// The microphone (U12): toggles, asks macOS first, or (denied) opens System Settings; disabled
/// with its reason when it cannot.
pub const HUD_MIC: &str = "hud.mic";
/// Controller & input's Open System Settings, while macOS has the microphone denied (U12).
pub const HUD_MIC_SETTINGS: &str = "hud.mic.settings";
/// Controller & input's Play the sound here, while another app has the sound (Android).
pub const HUD_SOUND_HERE: &str = "hud.sound.here";

/// A sound output in the HUD's Controller & input section (U12): `hud.output.<slug>`
/// (`default` is System default; `model::audio::output_slug`).
pub fn hud_output(uid: Option<&str>) -> String {
    format!(
        "hud.output.{}",
        uid.map_or_else(|| "default".to_owned(), crate::model::audio::output_slug)
    )
}
/// Full screen (⌃⌘F).
pub const HUD_FULLSCREEN: &str = "hud.fullscreen";
/// End session: the HUD's, under the id the session overlay had.
pub const HUD_EXIT: &str = SESSION_END;
/// Close the HUD to its rest state (the summoned bar's chevron).
pub const HUD_CLOSE: &str = "hud.close";
/// The label beside the bar (the focused control's name, or a notice): where it was laid out
/// (`theme::placed`), not a control.
pub const HUD_LABEL: &str = "hud.label";
/// Open the bar (the pill's chevron).
pub const HUD_MENU: &str = "hud.menu";
/// The device-health banner over the picture: a tap puts it away for its episode
/// (`model::hud::HealthBanner`).
pub const HUD_ALERT_DISMISS: &str = "hud.alert.dismiss";
/// Not drawn: what the chords and the menu ask of the HUD through `AppModel::activate` (summon or
/// close, step back, open Stats). Accepted whenever a session is on screen.
pub const HUD_SUMMON: &str = "hud.summon";
pub const HUD_ESCAPE: &str = "hud.escape";
pub const HUD_SHOW_STATS: &str = "hud.show-stats";
/// The Stats section's Simple / Detailed segments.
pub const HUD_STATS_SIMPLE: &str = "hud.stats.simple";
pub const HUD_STATS_DETAILED: &str = "hud.stats.detailed";
/// Detailed stats' Details disclosure: the server's own lines.
pub const HUD_STATS_DETAILS: &str = "hud.stats.details";
/// The Controller & input section's capture toggle and A/B swap.
pub const HUD_INPUT_CAPTURE: &str = "hud.input.capture";
pub const HUD_INPUT_SWAP_AB: &str = "hud.input.swap-ab";

/// What the ids of the sections' buttons begin with ([`hud_tab`]).
pub const HUD_TAB_PREFIX: &str = "hud.tab.";

/// A section's button: `hud.tab.<games|input|stats|display>`.
pub fn hud_tab(tab: crate::model::hud::HudTab) -> String {
    format!("{HUD_TAB_PREFIX}{}", tab.name())
}

/// A game of the Switch game section: `hud.games.<app-id>`.
pub fn hud_game(id: Uuid) -> String {
    format!("hud.games.{id}")
}

/// Whether `id` is one of the HUD's per-row ids, as the functions below spell them.
fn hud_row(id: &str) -> bool {
    use crate::model::hud::{AutoHide, Dock, HudTab, Preset};
    let size = |rest: &str| {
        rest.split_once('x')
            .is_some_and(|(w, h)| match (w.parse::<u32>(), h.parse::<u32>()) {
                (Ok(w), Ok(h)) => w > 0 && h > 0 && format!("{w}x{h}") == rest,
                _ => false,
            })
    };
    if let Some(name) = id.strip_prefix(HUD_TAB_PREFIX) {
        return HudTab::parse(name).is_some();
    }
    if let Some(uuid) = id.strip_prefix("hud.games.") {
        return Uuid::parse_str(uuid).is_ok_and(|uuid| hud_game(uuid) == id);
    }
    if let Some(rest) = id
        .strip_prefix("hud.display.stream.")
        .or_else(|| id.strip_prefix("hud.display.render."))
    {
        return size(rest);
    }
    if let Some(percent) = id.strip_prefix("hud.display.scale.") {
        return percent
            .parse::<u32>()
            .is_ok_and(|n| hud_scale(n) == id && (100..=300).contains(&n));
    }
    if let Some(slug) = id.strip_prefix("hud.output.") {
        return !slug.is_empty()
            && slug
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    }
    Preset::NAMED.iter().any(|preset| hud_preset(*preset) == id)
        || Dock::ALL.iter().any(|dock| hud_dock(*dock) == id)
        || AutoHide::ALL.iter().any(|mode| hud_auto_hide(*mode) == id)
}

/// A stream size: `hud.display.stream.<w>x<h>`.
pub fn hud_stream(w: u32, h: u32) -> String {
    format!("hud.display.stream.{w}x{h}")
}

/// A render size: `hud.display.render.<w>x<h>`.
pub fn hud_render(w: u32, h: u32) -> String {
    format!("hud.display.render.{w}x{h}")
}

/// An interface scale: `hud.display.scale.<percent>`.
pub fn hud_scale(percent: u32) -> String {
    format!("hud.display.scale.{percent}")
}

/// A connection line of the detailed statistics, by its words: where it was laid out
/// (`theme::placed`), not a control.
pub fn hud_connection(line: &str) -> String {
    format!("hud.stats.connection.{line}")
}

/// A column of the launch options, by its title: where it was laid out, as far down as the line
/// before it goes (`theme::placed`), not a control.
pub fn options_column(title: &str) -> String {
    format!("game.options.column.{title}")
}

/// The title of a column, and the last thing in it (a hint, or a row), likewise.
pub fn options_title(title: &str) -> String {
    format!("game.options.title.{title}")
}

pub fn options_end(title: &str) -> String {
    format!("game.options.end.{title}")
}

/// A preset: `hud.prefs.preset.<full|minimal|metrics>`.
pub fn hud_preset(preset: crate::model::hud::Preset) -> String {
    format!("hud.prefs.preset.{}", preset.name())
}

/// A dock: `hud.prefs.dock.<top|bottom|left|right>`.
pub fn hud_dock(dock: crate::model::hud::Dock) -> String {
    format!("hud.prefs.dock.{}", dock.name())
}

/// An auto-hide rule: `hud.prefs.autohide.<on-capture|always|never>`.
pub fn hud_auto_hide(mode: crate::model::hud::AutoHide) -> String {
    format!("hud.prefs.autohide.{}", mode.name())
}

// --- the loader (U7) ---------------------------------------------------------------------------
/// The loader itself (a plain div: not interactive, carries the accessibility id).
pub const LOADER: &str = "loader";
/// Cancel the launch ("Cancel", or "Cancel and go back" with a stall).
pub const LOADER_CANCEL: &str = "loader.cancel";
/// The stall's "Keep waiting".
pub const LOADER_KEEP_WAITING: &str = "loader.keep-waiting";
/// The stall's "Details" / "Hide details": its explanation under the one sentence.
pub const LOADER_DETAILS: &str = "loader.details";
/// The failure card's "Back to game".
pub const LOADER_FAILURE_BACK: &str = "loader.failure.back";
/// The failure card's "Try again".
pub const LOADER_FAILURE_RETRY: &str = "loader.failure.retry";
/// The failure card's "Copy details".
pub const LOADER_FAILURE_COPY: &str = "loader.failure.copy";
/// The failure card's "Details" / "Hide details": the error code, the server's detail, the app
/// log tail and Copy details, collapsed at first.
pub const LOADER_FAILURE_DETAILS: &str = "loader.failure.details";
/// A taken-over session's card: "Take back" (resume the session here, U9).
pub const LOADER_FAILURE_TAKE_BACK: &str = "loader.failure.take-back";

// --- the session's end (U9) --------------------------------------------------------------------

/// The end summary over the frame (a plain div with its accessibility id).
pub const SUMMARY: &str = "summary";
/// The end summary's "Dismiss".
pub const SUMMARY_DISMISS: &str = "summary.dismiss";

// --- toasts --------------------------------------------------------------------------------------

/// A toast's action ("Try again"), when it has one.
pub const TOAST_ACTION: &str = "toast.action";
/// A toast's "Details" / "Hide details" (the server's own words).
pub const TOAST_DETAILS: &str = "toast.details";
/// A toast's close `x` (Escape too).
pub const TOAST_DISMISS: &str = "toast.dismiss";

// --- alerts ------------------------------------------------------------------------------------

/// The "not remembered" alert (sign-in panel and library). Not interactive itself.
pub const ALERT_NOT_REMEMBERED: &str = "alert.not-remembered";
/// Its close `x`.
pub const ALERT_NOT_REMEMBERED_DISMISS: &str = "alert.not-remembered.dismiss";

/// Every fixed id, for tests and for the README's list.
pub const ALL_FIXED: &[&str] = &[
    ADD_SERVER_ADDRESS,
    ADD_SERVER_SUBMIT,
    ADD_SERVER_DETAILS,
    ADD_SERVER_CANCEL_LAUNCH,
    ADD_SERVER_SWITCH,
    ADD_SERVER_SAVED_SERVERS,
    CERTIFICATE_TRUST,
    CERTIFICATE_BACK,
    LAN_ACCEPT,
    LAN_BACK,
    SIGN_IN_EMAIL,
    SIGN_IN_PASSWORD,
    SIGN_IN_REMEMBER,
    SIGN_IN_SUBMIT,
    SIGN_IN_CHANGE_SERVER,
    SERVERS_ADD,
    REMOVE_CONFIRM,
    REMOVE_CANCEL,
    NAV_BACK,
    NAV_HOME,
    NAV_LIBRARY,
    FRAME_ACCOUNT_SETTINGS,
    FRAME_SIGN_OUT,
    FRAME_CHANGE_SERVER,
    FRAME_SEARCH,
    FRAME_ACCOUNT,
    COUCH_LEAVE,
    COUCH_STAY,
    HOME_OPEN_LIBRARY,
    HOME_HERO_LAUNCH,
    HOME_HERO_OPEN,
    HOME_RETRY,
    GAME_LAUNCH,
    GAME_FAVOURITE,
    GAME_SETTINGS_CHANGE,
    GAME_SETTINGS_RETRY,
    GAME_SETTINGS_RECOMMENDED,
    GAME_OPTIONS_CLOSE,
    GAME_OPTIONS_CANCEL,
    GAME_OPTIONS_LAUNCH,
    GAME_OPTIONS_DEFAULT,
    GAME_RETRY,
    GAME_MISSING,
    LIBRARY_SEARCH,
    LIBRARY_PAGE,
    LIBRARY_EMPTY_ACTION,
    LIBRARY_GENRE_ALL,
    PALETTE_SEARCH,
    SESSION_END,
    SESSION_VIDEO,
    HUD_CAPTURE,
    HUD_MIC,
    HUD_MIC_SETTINGS,
    HUD_SOUND_HERE,
    HUD_FULLSCREEN,
    HUD_CLOSE,
    HUD_MENU,
    HUD_ALERT_DISMISS,
    HUD_STATS_SIMPLE,
    HUD_STATS_DETAILED,
    HUD_STATS_DETAILS,
    HUD_INPUT_CAPTURE,
    HUD_INPUT_SWAP_AB,
    LOADER_CANCEL,
    LOADER_KEEP_WAITING,
    LOADER_DETAILS,
    LOADER_FAILURE_BACK,
    LOADER_FAILURE_RETRY,
    LOADER_FAILURE_COPY,
    LOADER_FAILURE_DETAILS,
    LOADER_FAILURE_TAKE_BACK,
    SUMMARY_DISMISS,
    TOAST_ACTION,
    TOAST_DETAILS,
    TOAST_DISMISS,
    ALERT_NOT_REMEMBERED_DISMISS,
];

/// A saved server's "Open": `servers.<server-id>.open`.
pub fn server_open(id: Uuid) -> String {
    format!("servers.{id}.open")
}

/// A saved (or set-aside) server's "Remove": `servers.<server-id>.remove`.
pub fn server_remove(id: Uuid) -> String {
    format!("servers.{id}.remove")
}

/// A library app's "Launch": `library.app.<app-id>.launch`.
pub fn app_launch(id: Uuid) -> String {
    format!("library.app.{id}.launch")
}

/// What an element is, as far as driving it goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementKind {
    Button,
    TextField,
    /// A text field whose content is masked (the password).
    SecureField,
    Checkbox,
    /// The session's picture: a click captures input.
    Surface,
}

impl ElementKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            ElementKind::Button => "button",
            ElementKind::TextField => "text_field",
            ElementKind::SecureField => "secure_field",
            ElementKind::Checkbox => "checkbox",
            ElementKind::Surface => "surface",
        }
    }
}

/// One interactive element on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    pub id: String,
    pub kind: ElementKind,
    pub label: String,
    pub enabled: bool,
}

/// Whether "Sign in" takes a click: not while a sign-in is already out. `screens.rs` draws the
/// button disabled from the same rule, and the driver's `act` refuses it the same way.
pub fn sign_in_submit_enabled(sign_in: &SignIn) -> bool {
    !sign_in.signing_in
}

fn element(id: impl Into<String>, kind: ElementKind, label: impl Into<String>) -> Element {
    Element {
        id: id.into(),
        kind,
        label: label.into(),
        enabled: true,
    }
}

/// Every interactive element `screen` draws, in the screen's own order (the Tab order where it
/// has one). A modal dialog hides what is behind it: only its buttons are listed.
pub fn elements(screen: &Screen) -> Vec<Element> {
    elements_in(screen, Scope::All)
}

/// The text fields (plain and secure) `screen` draws, as [`elements`] lists them, without
/// building the per-row elements (a library's tiles and letters, Home's rails, the palette's
/// results, the server rows): none of those is a field. The view asks every frame (the Edit
/// menu is live only while a field has focus), so this must not grow with the library: listing
/// every tile of a 500-title library each frame cost a scroll about half a millisecond a frame.
pub fn text_fields(screen: &Screen) -> Vec<Element> {
    elements_in(screen, Scope::Fields)
        .into_iter()
        .filter(|element| {
            matches!(
                element.kind,
                ElementKind::TextField | ElementKind::SecureField
            )
        })
        .collect()
}

/// The software keyboard a text field asks for (iOS: the app names it to gpui-ios with the field).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Keyboard {
    /// A server address: the URL keyboard, nothing capitalised or corrected.
    Url,
    /// An e-mail address: the e-mail keyboard, nothing capitalised or corrected.
    Email,
    /// Any secure field (sign-in's password, the Account page's password fields): secure entry.
    Secure,
    /// Any other field (library search, the palette, a rename): the default keyboard.
    Text,
}

/// The keyboard for the text field `id` on `screen`, or `None` when `screen` draws no such field.
pub fn keyboard_for(screen: &Screen, id: &str) -> Option<Keyboard> {
    let field = text_fields(screen)
        .into_iter()
        .find(|element| element.id == id)?;
    Some(match (id, field.kind) {
        (ADD_SERVER_ADDRESS, _) => Keyboard::Url,
        (SIGN_IN_EMAIL, _) => Keyboard::Email,
        (_, ElementKind::SecureField) => Keyboard::Secure,
        _ => Keyboard::Text,
    })
}

/// What [`elements_in`] lists: everything, or what may hold a text field (it leaves out the
/// per-row lists, which hold only buttons).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    All,
    Fields,
}

impl Scope {
    /// Whether the per-row lists (tiles, letters, rail tiles, results, server rows) are built.
    fn rows(self) -> bool {
        self == Scope::All
    }
}

fn elements_in(screen: &Screen, scope: Scope) -> Vec<Element> {
    use ElementKind::*;
    let mut out = Vec::new();
    match screen {
        Screen::Servers(servers) => {
            if servers.confirm_remove.is_some() {
                out.push(element(
                    REMOVE_CONFIRM,
                    Button,
                    ActionId::ServerRemove.spec().label(),
                ));
                out.push(element(REMOVE_CANCEL, Button, "Cancel"));
                return out;
            }
            for row in servers.rows.iter().filter(|_| scope.rows()) {
                out.push(element(
                    server_open(row.id),
                    Button,
                    format!("Open {}", row.name),
                ));
                out.push(element(
                    server_remove(row.id),
                    Button,
                    format!("Remove {}", row.name),
                ));
            }
            for row in servers.set_aside.iter().filter(|_| scope.rows()) {
                out.push(element(
                    server_remove(row.id),
                    Button,
                    format!("Remove {}", row.name),
                ));
            }
            out.push(element(
                SERVERS_ADD,
                Button,
                crate::screens::ADD_SERVER_TITLE,
            ));
        }
        Screen::AddServer(add) => match &add.step {
            AddStep::Entry {
                error,
                detail,
                details_open,
            } => {
                out.push(element(ADD_SERVER_ADDRESS, TextField, "Server address"));
                if error.is_some() && detail.is_some() {
                    out.push(element(
                        ADD_SERVER_DETAILS,
                        Button,
                        if *details_open {
                            "Hide details"
                        } else {
                            "Details"
                        },
                    ));
                }
                out.push(element(ADD_SERVER_SUBMIT, Button, "Continue"));
                if add.has_saved_servers {
                    out.push(element(ADD_SERVER_SAVED_SERVERS, Button, "Saved servers"));
                }
            }
            AddStep::Checking { held_launch, .. } => {
                if *held_launch {
                    out.push(element(
                        ADD_SERVER_CANCEL_LAUNCH,
                        Button,
                        ActionId::LaunchCancel.spec().label(),
                    ));
                }
            }
            AddStep::OtherServer { .. } => {
                out.push(element(
                    ADD_SERVER_SWITCH,
                    Button,
                    crate::screens::SWITCH_SERVER,
                ));
                out.push(element(
                    ADD_SERVER_CANCEL_LAUNCH,
                    Button,
                    ActionId::LaunchCancel.spec().label(),
                ));
            }
            AddStep::Review(_) => {
                out.push(element(CERTIFICATE_TRUST, Button, "Trust this certificate"));
                out.push(element(CERTIFICATE_BACK, Button, "Back"));
            }
            AddStep::LanWarning { .. } => {
                out.push(element(LAN_ACCEPT, Button, "Continue over HTTP"));
                out.push(element(LAN_BACK, Button, "Back"));
            }
        },
        Screen::SignIn(sign_in) => {
            if sign_in.not_remembered {
                out.push(element(
                    ALERT_NOT_REMEMBERED_DISMISS,
                    Button,
                    "Close the alert",
                ));
            }
            out.push(element(SIGN_IN_EMAIL, TextField, "Email"));
            out.push(element(SIGN_IN_PASSWORD, SecureField, "Password"));
            out.push(element(SIGN_IN_REMEMBER, Checkbox, "Remember password"));
            out.push(Element {
                enabled: sign_in_submit_enabled(sign_in),
                ..element(
                    SIGN_IN_SUBMIT,
                    Button,
                    if sign_in.signing_in {
                        "Signing in…"
                    } else {
                        "Sign in"
                    },
                )
            });
            out.push(element(SIGN_IN_CHANGE_SERVER, Button, "Change server"));
        }
        Screen::Frame(frame) => {
            // Couch mode's prompt is modal: only its two buttons.
            if frame.couch_leave {
                out.extend(couch_elements());
                return out;
            }
            // The palette is modal: only its own elements.
            if let Some(palette) = &frame.palette {
                out.extend(palette_elements_in(palette, scope));
                return out;
            }
            // So is the launch options panel over a game page.
            if let Page::Game(Game {
                options: Some(panel),
                ..
            }) = &frame.page
            {
                out.extend(launch_panel_elements(panel));
                return out;
            }
            // And a dialog over the Account page.
            if let Page::Account(Account {
                dialog: Some(dialog),
                ..
            }) = &frame.page
            {
                out.extend(account_controls(dialog.controls()));
                return out;
            }
            out.extend(bar_elements(frame));
            if frame.not_remembered.is_some() {
                out.push(element(
                    ALERT_NOT_REMEMBERED_DISMISS,
                    Button,
                    "Close the alert",
                ));
            }
            out.extend(page_elements(&frame.page, scope));
            out.extend(toast_elements(frame));
            out.extend(summary_elements(frame));
        }
        Screen::Session(session) => {
            if session.failure.is_some() || session.loader.is_some() {
                out.extend(loader_elements(session));
                return out;
            }
            out.push(element(SESSION_VIDEO, Surface, "The picture"));
            // While captured the HUD is hidden: no click can reach it.
            if let Some(hud) = &session.hud {
                out.extend(hud_elements(hud));
            }
        }
    }
    out
}

/// The HUD's controls, in their order: the bar's line, then the shelf's rows (U8). A swap in
/// flight holds the loader's scene and lists none.
fn hud_elements(hud: &crate::model::hud::HudView) -> Vec<Element> {
    use crate::model::hud::HudTab;
    use ElementKind::Button;
    if hud.swap.is_some() {
        return Vec::new();
    }
    let label = |id: &str| -> (String, bool) {
        if let Some(tab) = HudTab::ALL.iter().find(|tab| hud_tab(**tab) == id) {
            return (tab.label().to_owned(), true);
        }
        if let Some(game) = hud.games.iter().find(|game| game.id() == id) {
            return (game.name.clone(), !game.current);
        }
        if let Some(output) = hud.outputs.iter().find(|choice| choice.id == id) {
            return (output.label.clone(), output.enabled);
        }
        if let Some(enabled) = hud.choice_enabled(id) {
            return (id.rsplit('.').next().unwrap_or(id).to_owned(), enabled);
        }
        match id {
            HUD_CAPTURE | HUD_INPUT_CAPTURE if hud.captured => ("Release".to_owned(), true),
            HUD_CAPTURE | HUD_INPUT_CAPTURE => ("Capture".to_owned(), true),
            HUD_MIC => ("Microphone".to_owned(), hud.mic.state.pressable()),
            HUD_MIC_SETTINGS => (crate::model::audio::OPEN_SETTINGS.to_owned(), true),
            HUD_SOUND_HERE => (crate::model::audio::SOUND_HERE.to_owned(), true),
            HUD_FULLSCREEN => ("Full screen".to_owned(), true),
            SESSION_END => (ActionId::SessionEnd.spec().label().to_owned(), true),
            HUD_CLOSE => ("Close the menu".to_owned(), true),
            HUD_MENU => ("Open the menu".to_owned(), true),
            HUD_ALERT_DISMISS => ("Dismiss the alert".to_owned(), true),
            HUD_STATS_SIMPLE => ("Simple".to_owned(), true),
            HUD_STATS_DETAILED => ("Detailed".to_owned(), true),
            HUD_STATS_DETAILS => (
                if hud.stats_details_open {
                    "Hide details"
                } else {
                    "Details"
                }
                .to_owned(),
                true,
            ),
            HUD_INPUT_SWAP_AB => ("Swap A and B in menus".to_owned(), true),
            other => (other.rsplit('.').next().unwrap_or(other).to_owned(), true),
        }
    };
    // The banner is pressable while input is captured too: it is drawn over the picture then.
    let banner = hud
        .alerts
        .iter()
        .any(|alert| alert.dismissable)
        .then(|| HUD_ALERT_DISMISS.to_owned());
    hud.bar_ids()
        .into_iter()
        .chain(hud.shelf_rows().into_iter().flatten())
        .chain(banner)
        .map(|id| {
            let (text, enabled) = label(&id);
            Element {
                enabled,
                ..element(id, Button, text)
            }
        })
        .collect()
}

/// The HUD's focus map: the bar's line is the bar row (or column on a side dock), each shelf row
/// a row of the page under it.
fn hud_spots(hud: &crate::model::hud::HudView) -> Vec<Spot> {
    if hud.swap.is_some() {
        return Vec::new();
    }
    let enabled = |id: &String| {
        hud_elements(hud)
            .iter()
            .any(|element| element.id == *id && element.enabled)
    };
    let mut spots = Vec::new();
    for (col, id) in hud.bar_ids().into_iter().filter(enabled).enumerate() {
        spots.push(Spot::bar(id, col as u16));
    }
    for (row, ids) in hud.shelf_rows().into_iter().enumerate() {
        for (col, id) in ids.into_iter().filter(enabled).enumerate() {
            spots.push(Spot::content(id, row as u16, col as u16));
        }
    }
    spots
}

/// A toast's buttons, in their order: its action, its Details, its close.
fn toast_elements(frame: &Frame) -> Vec<Element> {
    use ElementKind::Button;
    let Some(toast) = &frame.toast else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if toast.held_launch {
        out.push(element(
            TOAST_ACTION,
            Button,
            ActionId::LaunchCancel.spec().label(),
        ));
    } else if let Some(action) = toast.toast.action {
        out.push(element(TOAST_ACTION, Button, action.label()));
    }
    if toast.toast.detail.is_some() {
        out.push(element(TOAST_DETAILS, Button, toast.details_label()));
    }
    out.push(element(TOAST_DISMISS, Button, "Dismiss"));
    out
}

/// The end summary's Dismiss (U9), while it shows.
fn summary_elements(frame: &Frame) -> Vec<Element> {
    frame
        .summary
        .as_ref()
        .map(|_| element(SUMMARY_DISMISS, ElementKind::Button, "Dismiss summary"))
        .into_iter()
        .collect()
}

/// The loader's and the failure card's buttons, in their order: the card's actions (the primary
/// first), its Details, and Copy details while they are open; the stall's Details, the loader's
/// Cancel, then the stall's Keep waiting.
fn loader_elements(session: &crate::screens::Session) -> Vec<Element> {
    use ElementKind::Button;
    let mut out = Vec::new();
    if let Some(card) = &session.failure {
        for (id, label) in card.actions() {
            out.push(element(id, Button, label));
        }
        out.push(element(
            LOADER_FAILURE_DETAILS,
            Button,
            card.details_label(),
        ));
        if card.details_open {
            out.push(element(LOADER_FAILURE_COPY, Button, card.copy_label()));
        }
    } else if let Some(loader) = &session.loader {
        if loader.stall.is_some() {
            out.push(element(LOADER_DETAILS, Button, loader.details_label()));
        }
        out.push(element(LOADER_CANCEL, Button, loader.cancel_label()));
        if loader.can_keep_waiting {
            out.push(element(LOADER_KEEP_WAITING, Button, "Keep waiting"));
        }
    }
    out
}

/// The bar's elements, in its order (also the Tab order).
fn bar_elements(frame: &Frame) -> Vec<Element> {
    use ElementKind::Button;
    // Back is drawn only where it means something (`Frame::shows_back`).
    let mut out = Vec::new();
    if frame.shows_back() {
        out.push(element(NAV_BACK, Button, "Back"));
    }
    for destination in Destination::STRIP {
        out.push(element(nav_item(destination), Button, destination.label()));
    }
    out.push(element(FRAME_SEARCH, Button, Destination::Search.label()));
    out.push(element(
        FRAME_ACCOUNT,
        Button,
        format!(
            "{}: {} on {}",
            Destination::Account.label(),
            frame.account,
            frame.server
        ),
    ));
    if frame.account_menu {
        out.push(element(FRAME_ACCOUNT_SETTINGS, Button, "Account settings"));
        out.push(element(FRAME_CHANGE_SERVER, Button, "Change server"));
        out.push(element(
            FRAME_SIGN_OUT,
            Button,
            ActionId::AccountSignOut.spec().label(),
        ));
    }
    out
}

/// The page's elements, in its order.
fn page_elements(page: &Page, scope: Scope) -> Vec<Element> {
    match page {
        Page::Home(home) => home_elements(home, scope),
        Page::Library(library) | Page::Search(library) => library_elements(library, scope),
        Page::Game(game) => game_elements(game),
        Page::Account(account) => account_elements(account),
    }
}

/// The Account page's elements: the section rows, then the card's controls in drawing order.
/// While a dialog is open, only its own (listed by `elements` above).
pub fn account_elements(account: &Account) -> Vec<Element> {
    let layout = account.layout;
    let mut out: Vec<Element> = Vec::new();
    if layout.shows_sections() {
        out.extend(
            account
                .sections
                .iter()
                .map(|row| element(row.id.clone(), ElementKind::Button, row.label.clone())),
        );
    } else {
        out.push(element(
            crate::model::account::ACCOUNT_BACK,
            ElementKind::Button,
            Destination::Account.label(),
        ));
    }
    if !layout.shows_card() {
        return out;
    }
    out.extend(account_controls(
        account
            .card
            .blocks
            .iter()
            .flat_map(|b| b.controls())
            .collect(),
    ));
    out
}

fn account_controls(controls: Vec<crate::model::account::Control>) -> Vec<Element> {
    use crate::model::account::ControlKind;
    controls
        .into_iter()
        .map(|control| Element {
            enabled: control.enabled,
            ..element(
                control.id,
                match control.kind {
                    ControlKind::Button => ElementKind::Button,
                    ControlKind::TextField => ElementKind::TextField,
                    ControlKind::SecureField => ElementKind::SecureField,
                },
                control.label,
            )
        })
        .collect()
}

/// The Account page's focus map: the section list as a leading side column (Up and Down walk
/// it, Right enters the card), the card's blocks as content rows (each block's controls its
/// columns; Left from a row's start returns to the selected section). A dialog is modal: its
/// controls are one column.
fn account_spots(
    account: &Account,
    mut row: u16,
    spots: &mut Vec<Spot>,
) -> (Option<String>, Vec<(String, String)>) {
    use crate::model::account::{AccountLayout, ACCOUNT_BACK};
    match account.layout {
        // The list alone: one column of rows.
        AccountLayout::List => {
            for (index, section) in account.sections.iter().enumerate() {
                spots.push(Spot::content(section.id.clone(), row + index as u16, 0));
            }
            return (None, Vec::new());
        }
        // The card alone: its way back first, then its rows.
        AccountLayout::Card => {
            spots.push(Spot::content(ACCOUNT_BACK.to_owned(), row, 0));
            row += 1;
        }
        _ => {
            for (index, section) in account.sections.iter().enumerate() {
                spots.push(Spot::side(section.id.clone(), index as u16));
            }
        }
    }
    if account.layout == AccountLayout::Card {
        for block in &account.card.blocks {
            let controls: Vec<_> = block.controls().into_iter().filter(|c| c.enabled).collect();
            if controls.is_empty() {
                continue;
            }
            for (col, control) in controls.into_iter().enumerate() {
                spots.push(Spot::content(control.id, row, col as u16));
            }
            row += 1;
        }
        return (None, Vec::new());
    }
    for block in &account.card.blocks {
        let controls: Vec<_> = block.controls().into_iter().filter(|c| c.enabled).collect();
        if controls.is_empty() {
            continue;
        }
        for (col, control) in controls.into_iter().enumerate() {
            spots.push(Spot::content(control.id, row, col as u16));
        }
        row += 1;
    }
    let entry = account
        .sections
        .iter()
        .find(|s| s.selected)
        .map(|s| s.id.clone());
    let exits = match account.first_control() {
        Some(first) => account
            .sections
            .iter()
            .map(|s| (s.id.clone(), first.clone()))
            .collect(),
        None => Vec::new(),
    };
    (entry, exits)
}

/// A game page's elements, in its order: Back, Play (when the build can play; off while a launch
/// is out or nothing can stream), the heart, Change or Retry (and Use recommended), and More like
/// this's tiles. While the launch options panel is open it is modal, as the palette is: only its
/// own elements are listed ([`launch_panel_elements`]). Over a library that is loading (Back),
/// failed or without the app: what stands for the page.
fn game_elements(game: &Game) -> Vec<Element> {
    use ElementKind::Button;
    match game.status {
        GameStatus::Loading => return Vec::new(),
        GameStatus::Failed => return vec![element(GAME_RETRY, Button, "Try again")],
        GameStatus::Missing => return vec![element(GAME_MISSING, Button, "Back to library")],
        GameStatus::Ready => {}
    }
    if let Some(panel) = &game.options {
        return launch_panel_elements(panel);
    }
    let mut out = Vec::new();
    if game.can_launch {
        out.push(Element {
            enabled: game.play_enabled,
            ..element(
                GAME_LAUNCH,
                Button,
                format!("{} {}", game.play_label, game.name),
            )
        });
    }
    out.push(element(
        GAME_FAVOURITE,
        Button,
        if game.favourite {
            format!("Remove {} from favourites", game.name)
        } else {
            format!("Add {} to favourites", game.name)
        },
    ));
    out.push(match game.settings.action {
        SettingsAction::Change { enabled } => Element {
            enabled,
            ..element(GAME_SETTINGS_CHANGE, Button, "Change stream settings")
        },
        SettingsAction::RetryProfiles | SettingsAction::RetryPreferences => {
            element(GAME_SETTINGS_RETRY, Button, "Retry")
        }
    });
    if let Some(label) = &game.settings.use_recommended {
        out.push(element(GAME_SETTINGS_RECOMMENDED, Button, label.clone()));
    }
    if let Some(rail) = &game.related {
        rail_elements(rail, game.can_launch, &mut out);
    }
    out
}

/// The launch options panel's elements, in its order (also its Tab order, which stays inside it):
/// Close, the codec column, the frame rate column, the resolution column, Set as default, Cancel,
/// Play now. A row that cannot be picked is listed disabled.
pub fn launch_panel_elements(panel: &LaunchPanel) -> Vec<Element> {
    use ElementKind::Button;
    let mut out = vec![element(GAME_OPTIONS_CLOSE, Button, "Close options")];
    let columns = &panel.columns;
    for row in columns
        .codec
        .iter()
        .chain(&columns.fps)
        .chain(&columns.resolution)
    {
        out.push(Element {
            enabled: row.enabled,
            ..element(row.id.clone(), Button, row.label.clone())
        });
    }
    out.push(Element {
        enabled: panel.default_enabled,
        ..element(GAME_OPTIONS_DEFAULT, Button, panel.default_label.clone())
    });
    out.push(element(GAME_OPTIONS_CANCEL, Button, "Cancel"));
    out.push(Element {
        enabled: panel.play_enabled,
        ..element(GAME_OPTIONS_LAUNCH, Button, panel.play_label.clone())
    });
    out
}

/// The panel's focus spots: Close on the first row, then the three columns side by side (Up and
/// Down walk a column, Left and Right move between them at the nearest row), then the foot's
/// buttons on the last row. Disabled rows take no focus.
fn launch_panel_spots(panel: &LaunchPanel) -> FocusMap {
    let mut spots = vec![Spot::content(GAME_OPTIONS_CLOSE, 0, 0)];
    let columns = &panel.columns;
    let mut depth = 0u16;
    for (col, rows) in [&columns.codec, &columns.fps, &columns.resolution]
        .into_iter()
        .enumerate()
    {
        let mut row = 1u16;
        for option in rows.iter().filter(|option| option.enabled) {
            spots.push(Spot::content(option.id.clone(), row, col as u16));
            row += 1;
        }
        depth = depth.max(row);
    }
    let mut col = 0u16;
    for (id, enabled) in [
        (GAME_OPTIONS_DEFAULT, panel.default_enabled),
        (GAME_OPTIONS_CANCEL, true),
        (GAME_OPTIONS_LAUNCH, panel.play_enabled),
    ] {
        if enabled {
            spots.push(Spot::content(id, depth, col));
            col += 1;
        }
    }
    FocusMap {
        spots,
        ..FocusMap::default()
    }
}

/// Home's hero buttons (Play only when the build can play), every rail tile, and the foot's
/// "Browse the library"; or Retry over a library that failed. A rail draws only the tiles near
/// its viewport; every tile is listed, as the library's are.
fn home_elements(home: &Home, scope: Scope) -> Vec<Element> {
    use ElementKind::Button;
    let mut out = Vec::new();
    if home.retry {
        out.push(element(HOME_RETRY, Button, "Retry"));
    }
    if let HeroPanel::Featured(featured) = &home.hero {
        if home.can_launch {
            out.push(element(
                HOME_HERO_LAUNCH,
                Button,
                format!(
                    "{} {}",
                    if featured.resume {
                        crate::model::lifecycle::CONTINUE_PLAYING
                    } else {
                        "Play"
                    },
                    featured.name
                ),
            ));
        }
        out.push(element(
            HOME_HERO_OPEN,
            Button,
            format!("Details for {}", featured.name),
        ));
    }
    for rail in home.rails.iter().filter(|_| scope.rows()) {
        rail_elements(rail, home.can_launch, &mut out);
    }
    if home.has_foot() {
        out.push(element(HOME_OPEN_LIBRARY, Button, "Browse the library"));
    }
    out
}

/// A rail's tiles, each with its Play when the build can play.
fn rail_elements(rail: &crate::screens::Rail, can_launch: bool, out: &mut Vec<Element>) {
    for tile in &rail.tiles {
        out.push(element(
            rail_tile(rail, tile.app_id),
            ElementKind::Button,
            tile.name.clone(),
        ));
        if can_launch {
            out.push(element(
                rail_tile_launch(rail, tile.app_id),
                ElementKind::Button,
                format!("Play {}", tile.name),
            ));
        }
    }
}

/// The library's head (the search field, the kind segments, the sorts, the genres), its empty
/// state's button, every tile (open, heart, and Play when the build can play) and the index's
/// letters (disabled without a section). The grid draws only the tiles near the viewport; every
/// tile is listed, since an act reaches a tile through the model whether or not it is drawn.
fn library_elements(library: &Library, scope: Scope) -> Vec<Element> {
    use ElementKind::{Button, TextField};
    let mut out = Vec::new();
    if library.status.is_some() {
        return out;
    }
    // The field is the Search page's; the Library has none (owner review 2026-11-26), but is
    // a region named for itself.
    if library.search_page {
        out.push(element(LIBRARY_SEARCH, TextField, "Search your library"));
    } else {
        out.push(element(
            LIBRARY_PAGE,
            ElementKind::Surface,
            Destination::Library.label(),
        ));
    }
    for choice in library
        .kinds
        .iter()
        .chain(&library.sorts)
        .chain(&library.genres)
    {
        out.push(element(choice.id.clone(), Button, choice.label.clone()));
    }
    if let Some(empty) = &library.empty {
        if let Some(action) = &empty.action {
            out.push(element(LIBRARY_EMPTY_ACTION, Button, action.clone()));
        }
        return out;
    }
    for item in library.items.iter().filter(|_| scope.rows()) {
        out.push(element(app_open(item.id), Button, item.name.clone()));
        out.push(element(
            app_favourite(item.id),
            Button,
            if item.favourite {
                format!("Remove {} from favourites", item.name)
            } else {
                format!("Add {} to favourites", item.name)
            },
        ));
        if library.can_launch {
            out.push(element(
                app_launch(item.id),
                Button,
                format!("Play {}", item.name),
            ));
        }
    }
    for letter in library.letters.iter().filter(|_| scope.rows()) {
        out.push(Element {
            enabled: letter.present,
            ..element(
                index_letter(letter.letter),
                Button,
                format!("Jump to {}", letter.letter),
            )
        });
    }
    out
}

/// Couch mode's prompt: Leave Couch mode (where it opens), then Stay.
fn couch_elements() -> Vec<Element> {
    vec![
        element(
            COUCH_LEAVE,
            ElementKind::Button,
            crate::model::couch::LEAVE_BUTTON,
        ),
        element(
            COUCH_STAY,
            ElementKind::Button,
            crate::model::couch::STAY_BUTTON,
        ),
    ]
}

/// The palette's field and its rows.
fn palette_elements(palette: &Palette) -> Vec<Element> {
    palette_elements_in(palette, Scope::All)
}

fn palette_elements_in(palette: &Palette, scope: Scope) -> Vec<Element> {
    let mut out = vec![element(
        PALETTE_SEARCH,
        ElementKind::TextField,
        "Search games and pages",
    )];
    for (index, row) in palette.rows().enumerate().filter(|_| scope.rows()) {
        out.push(element(
            palette_item(index),
            ElementKind::Button,
            row.label.clone(),
        ));
    }
    out
}

/// Cache key for a library/search frame's [`FocusMap`]. Holds the shared `Arc<Library>` so
/// pointer equality (`Arc::ptr_eq`) is ABA-free and O(1), alongside every frame-level field that
/// [`focus_map`] reads before delegating to [`library_spots`].
#[derive(Debug, Clone)]
struct LibraryFocusKey {
    library: Arc<Library>,
    destination: Destination,
    shows_back: bool,
    account_menu: bool,
    not_remembered: bool,
    toast: Option<(bool, bool)>,
    has_summary: bool,
}

impl LibraryFocusKey {
    fn of(screen: &Screen) -> Option<Self> {
        let Screen::Frame(frame) = screen else {
            return None;
        };
        if frame.couch_leave || frame.palette.is_some() {
            return None;
        }
        let library = match &frame.page {
            Page::Library(library) | Page::Search(library) => Arc::clone(library),
            _ => return None,
        };
        Some(LibraryFocusKey {
            library,
            destination: frame.route.destination(),
            shows_back: frame.shows_back(),
            account_menu: frame.account_menu,
            not_remembered: frame.not_remembered.is_some(),
            toast: frame.toast.as_ref().map(|t| {
                let action = t.held_launch || t.toast.action.is_some();
                (action, t.toast.detail.is_some())
            }),
            has_summary: frame.summary.is_some(),
        })
    }

    fn matches(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.library, &other.library)
            && self.destination == other.destination
            && self.shows_back == other.shows_back
            && self.account_menu == other.account_menu
            && self.not_remembered == other.not_remembered
            && self.toast == other.toast
            && self.has_summary == other.has_summary
    }
}

/// Caches the most recently built library/search [`FocusMap`] so repeated render frames (and
/// multiple calls within one frame: `drawn_map`, `view::ring`, `view::actions`, `PilotHost`)
/// reuse it in O(1) without rebuilding per-tile spots.
#[derive(Debug, Default)]
pub struct FocusMapCache {
    cached: Option<(LibraryFocusKey, Arc<FocusMap>)>,
    builds: u64,
}

impl FocusMapCache {
    /// Return the [`FocusMap`] for `screen`, reusing the cached entry when `screen` is the same
    /// library/search page with identical frame chrome.
    pub fn get(&mut self, screen: &Screen) -> Arc<FocusMap> {
        if let Some(key) = LibraryFocusKey::of(screen) {
            if let Some((cached_key, map)) = &self.cached {
                if cached_key.matches(&key) {
                    return Arc::clone(map);
                }
            }
            let map = Arc::new(focus_map(screen));
            self.builds += 1;
            self.cached = Some((key, Arc::clone(&map)));
            return map;
        }
        self.builds += 1;
        Arc::new(focus_map(screen))
    }

    /// Return the cached [`FocusMap`] for `screen` if it is already warm, without building.
    pub fn peek(&self, screen: &Screen) -> Option<Arc<FocusMap>> {
        let key = LibraryFocusKey::of(screen)?;
        let (cached_key, map) = self.cached.as_ref()?;
        cached_key.matches(&key).then(|| Arc::clone(map))
    }

    /// How many times this cache built a [`FocusMap`] (cache misses + non-library screens).
    pub fn builds(&self) -> u64 {
        self.builds
    }
}

/// Where each focusable element of `screen` sits, for arrow keys and a controller's d-pad
/// (`model::spatial`). The frame's bar is one row; its back button counts only while it can go
/// back (a disabled control takes no focus). The page's elements are one column under it, the
/// alert's close first. The add-server and sign-in forms have one column of their own; the other screens are Tab-driven.
pub fn focus_map(screen: &Screen) -> FocusMap {
    if let Screen::Session(session) = screen {
        // The card's actions in a row, its Details under them and Copy details under that; the
        // stall's Details on its own row over the loader's buttons, in one row.
        let mut spots = Vec::new();
        let mut col = 0u16;
        for element in loader_elements(session) {
            match element.id.as_str() {
                LOADER_FAILURE_DETAILS => spots.push(Spot::content(element.id, 1, 0)),
                LOADER_FAILURE_COPY => spots.push(Spot::content(element.id, 2, 0)),
                LOADER_DETAILS => spots.push(Spot::content(element.id, 0, 0)),
                _ => {
                    let row = if session.failure.is_some() { 0 } else { 1 };
                    spots.push(Spot::content(element.id, row, col));
                    col += 1;
                }
            }
        }
        if session.loader.is_none() && session.failure.is_none() {
            if let Some(hud) = &session.hud {
                spots = hud_spots(hud);
            }
        }
        return FocusMap {
            spots,
            ..FocusMap::default()
        };
    }
    // The add-server and sign-in forms: their fields and buttons, in the order they are drawn, as
    // one column (a controller's d-pad walks it; `model::pad_actions`).
    if matches!(
        screen,
        Screen::Servers(_) | Screen::AddServer(_) | Screen::SignIn(_)
    ) {
        let mut listed = elements(screen);
        // The remove confirmation opens on Cancel: nothing is removed by a stray press.
        if matches!(screen, Screen::Servers(s) if s.confirm_remove.is_some()) {
            listed.reverse();
        }
        return FocusMap {
            spots: listed
                .into_iter()
                .filter(|element| element.enabled)
                .enumerate()
                .map(|(row, element)| Spot::content(element.id, row as u16, 0))
                .collect(),
            ..FocusMap::default()
        };
    }
    let Screen::Frame(frame) = screen else {
        return FocusMap::default();
    };
    // Couch mode's prompt is modal: its two buttons, one row.
    if frame.couch_leave {
        return FocusMap {
            spots: couch_elements()
                .into_iter()
                .enumerate()
                .map(|(col, element)| Spot::content(element.id, 0, col as u16))
                .collect(),
            ..FocusMap::default()
        };
    }
    // The launch options panel is modal: its own spots only, nothing of the bar or the page.
    if let Page::Game(Game {
        options: Some(panel),
        ..
    }) = &frame.page
    {
        return launch_panel_spots(panel);
    }
    // A dialog over the Account page is modal: its controls, one column.
    if let Page::Account(Account {
        dialog: Some(dialog),
        ..
    }) = &frame.page
    {
        return FocusMap {
            spots: dialog
                .controls()
                .into_iter()
                .filter(|control| control.enabled)
                .enumerate()
                .map(|(row, control)| Spot::content(control.id, row as u16, 0))
                .collect(),
            ..FocusMap::default()
        };
    }
    // The palette takes its own arrows (`PhotonPalette`); its rows are one column.
    if let Some(palette) = &frame.palette {
        return FocusMap {
            spots: palette_elements(palette)
                .into_iter()
                .enumerate()
                .map(|(row, element)| Spot::content(element.id, row as u16, 0))
                .collect(),
            ..FocusMap::default()
        };
    }
    let mut spots = Vec::new();
    let mut in_menu = 0u16;
    for (col, element) in bar_elements(frame)
        .into_iter()
        .filter(|element| element.enabled)
        .enumerate()
    {
        let menu_item = [FRAME_ACCOUNT_SETTINGS, FRAME_CHANGE_SERVER, FRAME_SIGN_OUT]
            .contains(&element.id.as_str());
        if menu_item {
            spots.push(Spot::menu(element.id, in_menu));
            in_menu += 1;
        } else {
            spots.push(Spot::bar(element.id, col as u16));
        }
    }
    let mut row = 0u16;
    if frame.not_remembered.is_some() {
        spots.push(Spot::content(ALERT_NOT_REMEMBERED_DISMISS, row, 0));
        row += 1;
    }
    // A toast that waits for the person: its buttons in a row of their own, first under the bar.
    let toast = toast_elements(frame);
    if !toast.is_empty() {
        for (col, element) in toast.into_iter().enumerate() {
            spots.push(Spot::content(element.id, row, col as u16));
        }
        row += 1;
    }
    // The end summary's Dismiss: a row of its own above the page (focus stays on the control that
    // launched the session; Up reaches it).
    for element in summary_elements(frame) {
        spots.push(Spot::content(element.id, row, 0));
        row += 1;
    }
    let mut side_entry = None;
    let mut side_exits = Vec::new();
    let mut side_leading = false;
    match &frame.page {
        Page::Library(library) | Page::Search(library) => {
            library_spots(library, row, &mut spots, &mut side_entry, &mut side_exits);
        }
        Page::Home(home) => home_spots(home, row, &mut spots),
        Page::Game(game) => game_spots(game, row, &mut spots),
        Page::Account(account) => {
            let (entry, exits) = account_spots(account, row, &mut spots);
            side_entry = entry;
            side_exits = exits;
            side_leading = !matches!(
                account.layout,
                crate::model::account::AccountLayout::List
                    | crate::model::account::AccountLayout::Card
            );
        }
    }
    FocusMap {
        spots,
        bar_entry: Some(nav_item(frame.route.destination()).to_owned()),
        side_entry,
        side_exits,
        side_leading,
        menu_from: frame.account_menu.then(|| FRAME_ACCOUNT.to_owned()),
    }
}

/// Home's spots from content row `row` down: the hero's buttons on one row, each rail a row of
/// its tiles (Left and Right walk the rail, Up and Down move between the sections), then the
/// foot's button.
fn home_spots(home: &Home, mut row: u16, spots: &mut Vec<Spot>) {
    let mut rows: Vec<Vec<String>> = Vec::new();
    if home.retry {
        rows.push(vec![HOME_RETRY.to_owned()]);
    }
    if matches!(home.hero, HeroPanel::Featured(_)) {
        let mut hero = Vec::new();
        if home.can_launch {
            hero.push(HOME_HERO_LAUNCH.to_owned());
        }
        hero.push(HOME_HERO_OPEN.to_owned());
        rows.push(hero);
    }
    for rail in &home.rails {
        rows.push(
            rail.tiles
                .iter()
                .map(|tile| rail_tile(rail, tile.app_id))
                .collect(),
        );
    }
    if home.has_foot() {
        rows.push(vec![HOME_OPEN_LIBRARY.to_owned()]);
    }
    for ids in rows.into_iter().filter(|ids| !ids.is_empty()) {
        for (col, id) in ids.into_iter().enumerate() {
            spots.push(Spot::content(id, row, col as u16));
        }
        row += 1;
    }
}

/// A game page's spots from content row `row` down: Play and the heart on one row,
/// then the settings line's button, then More like this's tiles as a row. Disabled controls take
/// no focus.
fn game_spots(game: &Game, mut row: u16, spots: &mut Vec<Spot>) {
    let enabled: Vec<Element> = game_elements(game)
        .into_iter()
        .filter(|element| element.enabled)
        .collect();
    let rows: [&[&str]; 3] = [
        &[GAME_RETRY, GAME_MISSING],
        &[GAME_LAUNCH, GAME_FAVOURITE],
        &[
            GAME_SETTINGS_CHANGE,
            GAME_SETTINGS_RETRY,
            GAME_SETTINGS_RECOMMENDED,
        ],
    ];
    for ids in rows {
        let mut col = 0u16;
        for element in enabled.iter().filter(|e| ids.contains(&e.id.as_str())) {
            spots.push(Spot::content(element.id.clone(), row, col));
            col += 1;
        }
        if col > 0 {
            row += 1;
        }
    }
    for (col, element) in enabled
        .iter()
        .filter(|e| e.id.starts_with("game.related."))
        .enumerate()
    {
        spots.push(Spot::content(element.id.clone(), row, col as u16));
    }
}

/// The library's spots from content row `row` down: the head on one row (the field, the kind
/// segments, the sorts), the genres on the next, then the grid as it is laid out (rows and
/// columns, `model::grid`), or the empty state's button. The index is a column of its own at the
/// side: Right from a row's end enters it at its first letter, Left from a letter goes to the
/// first tile of that letter's section.
fn library_spots(
    library: &Library,
    mut row: u16,
    spots: &mut Vec<Spot>,
    side_entry: &mut Option<String>,
    side_exits: &mut Vec<(String, String)>,
) {
    if library.status.is_some() {
        return;
    }
    let field = library.search_page.then_some(LIBRARY_SEARCH.to_owned());
    let head: Vec<String> = field
        .into_iter()
        .chain(
            library
                .kinds
                .iter()
                .chain(&library.sorts)
                .map(|choice| choice.id.clone()),
        )
        .collect();
    for (col, id) in head.iter().enumerate() {
        spots.push(Spot::content(id.clone(), row, col as u16));
    }
    if !head.is_empty() {
        row += 1;
    }
    if !library.genres.is_empty() {
        for (col, choice) in library.genres.iter().enumerate() {
            spots.push(Spot::content(choice.id.clone(), row, col as u16));
        }
        row += 1;
    }
    if let Some(empty) = &library.empty {
        if empty.action.is_some() {
            spots.push(Spot::content(LIBRARY_EMPTY_ACTION, row, 0));
        }
        return;
    }
    let places = Layout::place(&library.blocks, library.columns);
    for (item, (tile_row, tile_col)) in library.items.iter().zip(places) {
        spots.push(Spot::content(
            app_open(item.id),
            row + tile_row as u16,
            tile_col as u16,
        ));
    }
    let mut first_of_letter: Vec<(char, usize)> = Vec::new();
    let mut letter = None;
    for block in &library.blocks {
        match block {
            Block::Letter { letter: l, .. } => letter = Some(*l),
            Block::Tiles { start, .. } => {
                if let Some(l) = letter.take() {
                    if !first_of_letter.iter().any(|(seen, _)| *seen == l) {
                        first_of_letter.push((l, *start));
                    }
                }
            }
            Block::Source { .. } => {}
        }
    }
    for (index, choice) in library
        .letters
        .iter()
        .filter(|letter| letter.present)
        .enumerate()
    {
        let id = index_letter(choice.letter);
        if side_entry.is_none() {
            *side_entry = Some(id.clone());
        }
        if let Some((_, start)) = first_of_letter.iter().find(|(l, _)| *l == choice.letter) {
            if let Some(item) = library.items.get(*start) {
                side_exits.push((id.clone(), app_open(item.id)));
            }
        }
        spots.push(Spot::side(id, index as u16));
    }
}

/// Which rail a tile target belongs to: a Home rail (by its rail id) or a game page's
/// "More like this" rail (`game.related.*`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RailTarget {
    Home(String),
    Related,
}

impl RailTarget {
    pub fn open_id(&self, app_id: Uuid) -> String {
        match self {
            RailTarget::Home(rail_id) => home_section_tile(rail_id, app_id),
            RailTarget::Related => home_tile(RailKind::Related, app_id),
        }
    }

    pub fn launch_id(&self, app_id: Uuid) -> String {
        match self {
            RailTarget::Home(rail_id) => home_section_tile_launch(rail_id, app_id),
            RailTarget::Related => home_tile_launch(RailKind::Related, app_id),
        }
    }
}

/// An element id, decoded: a fixed one, or one that carries a server's or an app's id, or a
/// library control's value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Fixed(&'static str),
    ServerOpen(Uuid),
    ServerRemove(Uuid),
    Launch(Uuid),
    /// A tile: open the game's page.
    Open(Uuid),
    /// A tile's heart.
    Favourite(Uuid),
    Kind(KindFilter),
    Sort(SortMode),
    /// A genre chip, by its slug.
    Genre(String),
    /// A letter of the index (`#` for `num`).
    Letter(char),
    /// The palette's n-th row.
    PaletteItem(usize),
    /// A Home rail's tile (or a game page's More like this tile): open the game's page.
    HomeTile(RailTarget, Uuid),
    /// A rail tile's Play.
    HomeTileLaunch(RailTarget, Uuid),
    /// A row of the launch options panel (`game.options.codec.<c>`, `.fps.<n>`, `.res.<h>`).
    LaunchOption(crate::model::launch_options::RowValue),
    /// One of the HUD's per-row controls (`hud.tab.*`, `hud.games.<app-id>`, `hud.display.*`,
    /// `hud.prefs.*`): the model reads it again (`model::session_hud`).
    Hud(String),
    /// One of the Account page's controls (`account.*`): the model reads it again
    /// (`model::account_ui`).
    Account(String),
}

impl Target {
    /// Decode `id`; `None` for an id no screen draws.
    pub fn parse(id: &str) -> Option<Target> {
        if let Some(fixed) = ALL_FIXED.iter().find(|fixed| **fixed == id) {
            return Some(Target::Fixed(fixed));
        }
        if let Some(rest) = id.strip_prefix("servers.") {
            if let Some(uuid) = rest.strip_suffix(".open") {
                return Uuid::parse_str(uuid).ok().map(Target::ServerOpen);
            }
            if let Some(uuid) = rest.strip_suffix(".remove") {
                return Uuid::parse_str(uuid).ok().map(Target::ServerRemove);
            }
        }
        if let Some(rest) = id.strip_prefix("library.app.") {
            let (uuid, what) = rest.rsplit_once('.')?;
            let uuid = Uuid::parse_str(uuid).ok()?;
            return match what {
                "launch" => Some(Target::Launch(uuid)),
                "open" => Some(Target::Open(uuid)),
                "favourite" => Some(Target::Favourite(uuid)),
                _ => None,
            };
        }
        if let Some(value) = id.strip_prefix("library.kind.") {
            return KindFilter::from_value(value).map(Target::Kind);
        }
        if let Some(value) = id.strip_prefix("library.sort.") {
            return SortMode::from_value(value).map(Target::Sort);
        }
        if let Some(slug) = id.strip_prefix("library.genre.") {
            return (!slug.is_empty() && genre_slug(slug) == slug)
                .then(|| Target::Genre(slug.to_owned()));
        }
        if let Some(letter) = id.strip_prefix("library.index.") {
            return match letter {
                "num" => Some(Target::Letter('#')),
                _ => {
                    let mut chars = letter.chars();
                    match (chars.next(), chars.next()) {
                        (Some(c), None) if c.is_ascii_uppercase() => Some(Target::Letter(c)),
                        _ => None,
                    }
                }
            };
        }
        if hud_row(id) {
            return Some(Target::Hud(id.to_owned()));
        }
        if crate::model::account::is_account_id(id) {
            return Some(Target::Account(id.to_owned()));
        }
        if let Some(value) = crate::model::launch_options::row_value(id) {
            return Some(Target::LaunchOption(value));
        }
        if let Some(rest) = id.strip_prefix("game.related.") {
            return rail_tile_target(RailTarget::Related, rest);
        }
        if let Some(rest) = id.strip_prefix("home.") {
            let (part, rest) = rest.split_once('.')?;
            if !is_valid_home_rail_id(part) {
                return None;
            }
            return rail_tile_target(RailTarget::Home(part.to_owned()), rest);
        }
        if let Some(index) = id.strip_prefix("palette.item.") {
            return index.parse().ok().map(Target::PaletteItem);
        }
        None
    }
}

/// A rail tile's `<app-id>.open` or `<app-id>.launch`.
fn rail_tile_target(rail: RailTarget, rest: &str) -> Option<Target> {
    let (uuid, what) = rest.rsplit_once('.')?;
    let uuid = Uuid::parse_str(uuid).ok()?;
    match what {
        "open" => Some(Target::HomeTile(rail, uuid)),
        "launch" => Some(Target::HomeTileLaunch(rail, uuid)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    /// `text_fields` lists exactly the fields `elements` does, on every fixture screen (the
    /// per-row lists it leaves out hold none).
    #[test]
    fn text_fields_are_the_fields_elements_lists() {
        let is_field = |element: &Element| {
            matches!(
                element.kind,
                ElementKind::TextField | ElementKind::SecureField
            )
        };
        let mut fields_seen = 0;
        for fixture in crate::fixtures::all() {
            let all: Vec<Element> = elements(&fixture.screen)
                .into_iter()
                .filter(is_field)
                .collect();
            fields_seen += all.len();
            assert_eq!(text_fields(&fixture.screen), all, "{}", fixture.name);
        }
        assert!(fields_seen > 0, "the fixtures hold fields");
    }

    /// Every field of every fixture asks for a keyboard: the URL one for the server address, the
    /// e-mail one for sign-in's e-mail, secure entry for any secure field, the default for the rest
    /// (library search, the palette, the Account page's fields). A field not on the screen asks
    /// for none.
    #[test]
    fn every_field_asks_for_its_keyboard() {
        let mut seen = HashSet::new();
        for fixture in crate::fixtures::all() {
            for field in text_fields(&fixture.screen) {
                let expected = match (field.id.as_str(), field.kind) {
                    (ADD_SERVER_ADDRESS, _) => Keyboard::Url,
                    (SIGN_IN_EMAIL, _) => Keyboard::Email,
                    (_, ElementKind::SecureField) => Keyboard::Secure,
                    _ => Keyboard::Text,
                };
                assert_eq!(
                    keyboard_for(&fixture.screen, &field.id),
                    Some(expected),
                    "{}: {}",
                    fixture.name,
                    field.id
                );
                seen.insert(expected);
            }
            assert_eq!(keyboard_for(&fixture.screen, "no-such-field"), None);
        }
        for keyboard in [
            Keyboard::Url,
            Keyboard::Email,
            Keyboard::Secure,
            Keyboard::Text,
        ] {
            assert!(
                seen.contains(&keyboard),
                "no fixture field asks for {keyboard:?}"
            );
        }
        let search = crate::fixtures::all()
            .into_iter()
            .find(|fixture| fixture.name == "library-search")
            .expect("library-search");
        assert_eq!(
            keyboard_for(&search.screen, LIBRARY_SEARCH),
            Some(Keyboard::Text)
        );
    }

    /// Regression guard (CF-5, scroll cost): the view asks `text_fields` every frame, so what it
    /// builds must not grow with the library. Listing every tile each frame cost a 500-title
    /// library's scroll about half a millisecond a frame.
    #[test]
    fn text_fields_do_not_grow_with_the_library() {
        for name in ["library-loaded", "library-search"] {
            let fixture = crate::fixtures::all()
                .into_iter()
                .find(|fixture| fixture.name == name)
                .expect(name);
            let mut big = fixture.screen.clone();
            let Screen::Frame(Frame {
                page: Page::Library(library) | Page::Search(library),
                ..
            }) = &mut big
            else {
                panic!("{name}: a library page");
            };
            let library = Arc::make_mut(library);
            let template = library.items[0].clone();
            library.items = (0..2000u128)
                .map(|n| crate::screens::AppRow {
                    id: Uuid::from_u128(0x00C0_FFEE_0000 + n),
                    ..template.clone()
                })
                .collect();
            assert_eq!(
                elements_in(&big, Scope::Fields).len(),
                elements_in(&fixture.screen, Scope::Fields).len(),
                "{name}: the fields' listing builds per-tile elements"
            );
            assert!(
                elements(&big).len() > 2000,
                "{name}: the full listing has every tile"
            );
        }
    }

    /// Every fixture screen: its ids are unique, each decodes, and each is a constant or one of
    /// the per-row ids `screens.rs` draws with the same functions.
    #[test]
    fn every_fixture_screen_lists_unique_ids_that_decode() {
        let fixtures = crate::fixtures::all();
        assert!(!fixtures.is_empty());
        for fixture in fixtures {
            let listed = elements(&fixture.screen);
            let mut seen = HashSet::new();
            for element in &listed {
                assert!(
                    seen.insert(element.id.clone()),
                    "{}: {} listed twice",
                    fixture.name,
                    element.id
                );
                let target = Target::parse(&element.id)
                    .unwrap_or_else(|| panic!("{}: {} does not decode", fixture.name, element.id));
                let again = match target {
                    Target::Fixed(id) => id.to_owned(),
                    Target::ServerOpen(id) => server_open(id),
                    Target::ServerRemove(id) => server_remove(id),
                    Target::Launch(id) => app_launch(id),
                    Target::Open(id) => app_open(id),
                    Target::Favourite(id) => app_favourite(id),
                    Target::Kind(kind) => kind_choice(kind),
                    Target::Sort(sort) => sort_choice(sort),
                    Target::Genre(slug) => format!("library.genre.{slug}"),
                    Target::Letter(letter) => index_letter(letter),
                    Target::PaletteItem(index) => palette_item(index),
                    Target::HomeTile(rail, id) => rail.open_id(id),
                    Target::HomeTileLaunch(rail, id) => rail.launch_id(id),
                    Target::LaunchOption(value) => crate::model::launch_options::row_id(value),
                    Target::Hud(id) | Target::Account(id) => id,
                };
                assert_eq!(again, element.id, "{}", fixture.name);
            }
            // Every screen but the one checking an address, with no launch waiting for it, has
            // something to act on.
            let checking = matches!(
                &fixture.screen,
                Screen::AddServer(add)
                    if matches!(add.step, AddStep::Checking { held_launch: false, .. })
            );
            assert_eq!(listed.is_empty(), checking, "{}", fixture.name);
        }
    }

    /// The frame's focus map: the bar is one row (the back button only while it can go back),
    /// the page one column under it, and Up from the page lands on the lit nav item.
    #[test]
    fn the_frame_focus_map_joins_the_bar_and_the_page() {
        use crate::model::spatial::Direction::*;
        let fixtures = crate::fixtures::all();
        let library = fixtures
            .iter()
            .find(|fixture| fixture.name == "library-loaded")
            .expect("library-loaded");
        let map = focus_map(&library.screen);
        // The Steam group first, A–Z: Big Picture leads.
        let first = app_open(crate::fixtures::fake_id(14));
        // The tile under it: one row (as many columns as Home's tiles fit) further on.
        let loaded = library.screen.library().expect("a library");
        let below = app_open(loaded.items[loaded.columns].id);
        let beside = app_open(crate::fixtures::fake_id(4));
        assert!(
            map.spots.iter().all(|spot| spot.id != NAV_BACK),
            "nothing to go back to"
        );
        // No field on the Library (owner review 2026-11-26): the head starts at its kinds.
        let all = kind_choice(crate::model::library::KindFilter::All);
        assert_eq!(map.step(None, Down), Some(all.as_str()));
        assert_eq!(map.step(Some(&all), Down), Some(first.as_str()));
        assert_eq!(map.step(Some(&first), Down), Some(below.as_str()));
        assert_eq!(map.step(Some(&first), Right), Some(beside.as_str()));
        assert_eq!(map.step(Some(&first), Up), Some(all.as_str()));
        assert_eq!(map.step(Some(&all), Up), Some(NAV_LIBRARY));
        // Heart and Play are pressed with F and P on the focused tile: no spot of their own.
        assert!(map
            .spots
            .iter()
            .all(|spot| !spot.id.ends_with(".favourite") && !spot.id.ends_with(".launch")));
        assert_eq!(map.step(Some(NAV_LIBRARY), Left), Some(NAV_HOME));
        assert_eq!(map.step(Some(NAV_HOME), Left), None, "the bar's first spot");
        assert_eq!(map.step(Some(NAV_LIBRARY), Right), Some(FRAME_SEARCH));
        assert_eq!(map.step(Some(FRAME_SEARCH), Right), Some(FRAME_ACCOUNT));
        assert_eq!(
            map.step(Some(FRAME_ACCOUNT), Right),
            None,
            "the menu's items are spots only while it is open"
        );
        assert_eq!(map.step(Some(FRAME_SEARCH), Down), Some(all.as_str()));

        // A long A–Z library: the index is a side column, entered from a row's end, left to its
        // letter's first tile.
        let grouped = fixtures
            .iter()
            .find(|fixture| fixture.name == "library-grouped")
            .expect("library-grouped");
        let map = focus_map(&grouped.screen);
        let entry = map.side_entry.clone().expect("an index");
        assert_eq!(entry, index_letter('A'));
        let first = map
            .spots
            .iter()
            .find(|spot| spot.id.starts_with("library.app."))
            .expect("a tile")
            .id
            .clone();
        assert_eq!(map.step(Some(&entry), Left), Some(first.as_str()));
        assert_eq!(
            map.step(Some(&entry), Down),
            Some(index_letter('B').as_str())
        );

        // Home: the hero's buttons, then a row per rail, then the foot.
        let home = fixtures
            .iter()
            .find(|fixture| fixture.name == "home-loaded")
            .expect("home-loaded");
        let map = focus_map(&home.screen);
        assert_eq!(
            map.step(Some(NAV_HOME), Left),
            None,
            "Home draws no Back, though it could go back (council round 2)"
        );
        assert_eq!(map.step(Some(NAV_HOME), Down), Some(HOME_HERO_LAUNCH));
        assert_eq!(
            map.step(Some(HOME_HERO_LAUNCH), Right),
            Some(HOME_HERO_OPEN)
        );
        assert_eq!(map.step(Some(HOME_HERO_LAUNCH), Up), Some(NAV_HOME));
        let highlight = |n| home_tile(RailKind::Highlights, crate::fixtures::fake_id(n));
        let recent = |n| home_tile(RailKind::Recent, crate::fixtures::fake_id(n));
        let favourite = |n| home_tile(RailKind::Favourites, crate::fixtures::fake_id(n));
        assert_eq!(
            map.step(Some(HOME_HERO_LAUNCH), Down),
            Some(highlight(1).as_str())
        );
        assert_eq!(
            map.step(Some(&highlight(1)), Right),
            Some(highlight(4).as_str())
        );
        assert_eq!(
            map.step(Some(&highlight(4)), Down),
            Some(recent(4).as_str())
        );
        assert_eq!(
            map.step(Some(&recent(4)), Down),
            Some(favourite(1).as_str()),
            "the closest column of the next rail"
        );
        assert_eq!(map.step(Some(&favourite(1)), Down), Some(HOME_OPEN_LIBRARY));
        assert_eq!(map.step(Some(&highlight(13)), Right), None, "a rail's end");
        // The forms before the frame have a column of their own, not the frame's map.
        assert!(focus_map(&fixtures[0].screen)
            .spots
            .iter()
            .all(|spot| spot.col == 0));
    }

    /// A dismissable banner lists its dismiss target, except while a swap's scene is up: that
    /// scene holds the picture and no banner is drawn, so there is nothing to press.
    #[test]
    fn the_alert_dismiss_target_is_listed_only_while_its_banner_is_drawn() {
        use crate::model::hud::{Alert, AlertKind, SwapView, Tone};
        let mut hud = crate::model::fixture::hud_view();
        hud.alerts = vec![Alert {
            kind: AlertKind::Decode,
            tone: Tone::Warning,
            title: "struggling".to_owned(),
            message: String::new(),
            figure: None,
            dismissable: true,
        }];
        let lists = |hud: &crate::model::hud::HudView| {
            hud_elements(hud)
                .iter()
                .any(|element| element.id == HUD_ALERT_DISMISS)
        };
        assert!(lists(&hud), "the banner is drawn");
        hud.swap = Some(SwapView {
            app_id: Uuid::from_u128(7),
            name: "Next".to_owned(),
            stage: quasar_client_core::session_view::switch::SwitchStage::Switching,
            elapsed_ms: 0,
        });
        assert!(!lists(&hud), "the swap scene holds the picture");
        assert!(hud_spots(&hud).is_empty());
    }

    #[test]
    fn ids_decode_and_unknown_ones_do_not() {
        let id = Uuid::from_u128(5);
        assert_eq!(Target::parse(&app_launch(id)), Some(Target::Launch(id)));
        assert_eq!(Target::parse(&app_open(id)), Some(Target::Open(id)));
        assert_eq!(
            Target::parse(&app_favourite(id)),
            Some(Target::Favourite(id))
        );
        assert_eq!(
            Target::parse("library.kind.favourites"),
            Some(Target::Kind(KindFilter::Favourite))
        );
        assert_eq!(
            Target::parse("library.sort.most"),
            Some(Target::Sort(SortMode::Most))
        );
        assert_eq!(
            Target::parse(&genre_choice("Role-Playing Games")),
            Some(Target::Genre("role-playing-games".into()))
        );
        assert_eq!(Target::parse("library.index.M"), Some(Target::Letter('M')));
        assert_eq!(
            Target::parse("library.index.num"),
            Some(Target::Letter('#'))
        );
        assert_eq!(Target::parse("library.index.MM"), None);
        assert_eq!(
            Target::parse("palette.item.3"),
            Some(Target::PaletteItem(3))
        );
        assert_eq!(
            Target::parse(LIBRARY_GENRE_ALL),
            Some(Target::Fixed(LIBRARY_GENRE_ALL))
        );
        assert_eq!(Target::parse("library.sort.sideways"), None);
        assert_eq!(
            Target::parse(&server_open(id)),
            Some(Target::ServerOpen(id))
        );
        assert_eq!(
            Target::parse(&server_remove(id)),
            Some(Target::ServerRemove(id))
        );
        assert_eq!(
            Target::parse(SIGN_IN_SUBMIT),
            Some(Target::Fixed(SIGN_IN_SUBMIT))
        );
        assert_eq!(Target::parse("library.app.nope.launch"), None);
        assert_eq!(Target::parse("sign-in"), None);

        // Home rail ids (built-in, custom section ids, and rejected invalid/reserved ids).
        assert_eq!(
            Target::parse(&home_tile(RailKind::Highlights, id)),
            Some(Target::HomeTile(RailTarget::Home("highlights".into()), id))
        );
        assert_eq!(
            Target::parse(&home_section_tile("pinned_favs", id)),
            Some(Target::HomeTile(RailTarget::Home("pinned_favs".into()), id))
        );
        assert_eq!(
            Target::parse(&home_section_tile_launch("favs-2", id)),
            Some(Target::HomeTileLaunch(
                RailTarget::Home("favs-2".into()),
                id
            ))
        );
        assert_eq!(
            Target::parse(&home_tile(RailKind::Related, id)),
            Some(Target::HomeTile(RailTarget::Related, id))
        );
        for bad in [
            format!("home.hero.{id}.open"),
            format!("home.open-library.{id}.open"),
            format!("home.retry.{id}.open"),
            format!("home.related.{id}.open"),
            format!("home.Bad.{id}.open"),
            format!("home.a.b.{id}.open"),
            format!("home..{id}.open"),
            format!("home.-bad.{id}.open"),
        ] {
            assert_eq!(Target::parse(&bad), None, "must reject {bad}");
        }
        for raw in [
            "pinned_favs",
            "My.Section! / 1",
            "hero",
            "open-library",
            "retry",
            "related",
            "",
            "---",
            "café",
            "_lead",
        ] {
            let clean = sanitize_home_rail_id(raw);
            assert!(
                is_valid_home_rail_id(&clean),
                "sanitize({raw:?}) = {clean:?} must be valid"
            );
        }
    }

    /// Pin the full focus-map structure of library and search screens (bar, chrome rows, head,
    /// genres, multi-block grid placement, A–Z index side column & exits, modals and edge states).
    #[test]
    fn library_focus_map_pins_spots_grid_layout_index_and_frame_chrome() {
        use crate::model::spatial::Region;

        let fixtures = crate::fixtures::all();
        let grouped = fixtures
            .iter()
            .find(|fixture| fixture.name == "library-grouped")
            .expect("library-grouped");
        let library = grouped.screen.library().expect("library");
        let map = focus_map(&grouped.screen);

        // Bar spots and entry.
        assert_eq!(map.bar_entry.as_deref(), Some(NAV_LIBRARY));
        let bar_ids: Vec<&str> = map
            .spots
            .iter()
            .filter(|spot| spot.region == Region::Bar)
            .map(|spot| spot.id.as_str())
            .collect();
        assert_eq!(
            bar_ids,
            vec![NAV_HOME, NAV_LIBRARY, FRAME_SEARCH, FRAME_ACCOUNT]
        );

        // Head row (row 0): kinds followed by sorts; genres row (row 1) when present.
        let mut expected_row = 0u16;
        let expected_head: Vec<&str> = library
            .kinds
            .iter()
            .chain(&library.sorts)
            .map(|c| c.id.as_str())
            .collect();
        if !expected_head.is_empty() {
            let head_ids: Vec<&str> = map
                .spots
                .iter()
                .filter(|spot| spot.region == Region::Content && spot.row == expected_row)
                .map(|spot| spot.id.as_str())
                .collect();
            assert_eq!(head_ids, expected_head);
            expected_row += 1;
        }
        if !library.genres.is_empty() {
            let genre_ids: Vec<&str> = map
                .spots
                .iter()
                .filter(|spot| spot.region == Region::Content && spot.row == expected_row)
                .map(|spot| spot.id.as_str())
                .collect();
            let expected_genres: Vec<&str> = library.genres.iter().map(|c| c.id.as_str()).collect();
            assert_eq!(genre_ids, expected_genres);
            expected_row += 1;
        }

        // Every tile placed at (expected_row + tile_row, tile_col) matching Layout::place.
        let places = Layout::place(&library.blocks, library.columns);
        let tile_spots: Vec<(&str, u16, u16)> = map
            .spots
            .iter()
            .filter(|spot| spot.id.starts_with("library.app."))
            .map(|spot| (spot.id.as_str(), spot.row, spot.col))
            .collect();
        assert_eq!(tile_spots.len(), library.items.len());
        for ((id, row, col), (item, (tr, tc))) in
            tile_spots.iter().zip(library.items.iter().zip(places))
        {
            assert_eq!(*id, app_open(item.id));
            assert_eq!((*row, *col), (expected_row + tr as u16, tc as u16));
        }

        // Side column holds every present index letter in order with matching exits.
        let present_letters: Vec<String> = library
            .letters
            .iter()
            .filter(|l| l.present)
            .map(|l| index_letter(l.letter))
            .collect();
        let side_ids: Vec<String> = map
            .spots
            .iter()
            .filter(|spot| spot.region == Region::Side)
            .map(|spot| spot.id.clone())
            .collect();
        assert_eq!(side_ids, present_letters);
        assert_eq!(
            map.side_entry.as_deref(),
            present_letters.first().map(String::as_str)
        );
        assert!(!map.side_exits.is_empty());
        assert!(!map.side_leading);

        // Search page puts LIBRARY_SEARCH first in the head row and enters the bar on FRAME_SEARCH.
        let search = fixtures
            .iter()
            .find(|fixture| fixture.name == "library-search")
            .expect("library-search");
        let search_map = focus_map(&search.screen);
        assert_eq!(search_map.bar_entry.as_deref(), Some(FRAME_SEARCH));
        let first_content = search_map
            .spots
            .iter()
            .find(|spot| spot.region == Region::Content && spot.row == 0 && spot.col == 0)
            .expect("search field spot");
        assert_eq!(first_content.id, LIBRARY_SEARCH);

        // Frame chrome changes (not_remembered, account_menu, couch_leave) alter the map.
        let mut with_chrome = grouped.screen.clone();
        if let Screen::Frame(frame) = &mut with_chrome {
            frame.not_remembered = Some("Not saved".into());
            frame.account_menu = true;
        }
        let chrome_map = focus_map(&with_chrome);
        assert!(chrome_map
            .spots
            .iter()
            .any(|spot| spot.region == Region::Menu && spot.id == FRAME_SIGN_OUT));
        assert_eq!(chrome_map.menu_from.as_deref(), Some(FRAME_ACCOUNT));
        assert!(chrome_map
            .spots
            .iter()
            .any(|spot| spot.region == Region::Content
                && spot.row == 0
                && spot.id == ALERT_NOT_REMEMBERED_DISMISS));
        let shifted_first_tile = chrome_map
            .spots
            .iter()
            .find(|spot| spot.id.starts_with("library.app."))
            .expect("shifted tile");
        assert_eq!(shifted_first_tile.row, tile_spots[0].1 + 1);

        let mut modal = grouped.screen.clone();
        if let Screen::Frame(frame) = &mut modal {
            frame.couch_leave = true;
        }
        let modal_map = focus_map(&modal);
        let modal_ids: Vec<&str> = modal_map
            .spots
            .iter()
            .map(|spot| spot.id.as_str())
            .collect();
        assert_eq!(modal_ids, vec![COUCH_LEAVE, COUCH_STAY]);
    }
}
