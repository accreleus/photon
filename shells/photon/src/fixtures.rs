//! Fixed screen states for the snapshot renderer: what each screen looks like for a known input,
//! with no server behind it. Every name, address and fingerprint here is made up, and every
//! address is a documentation one (RFC 2606 `*.example`, RFC 5737 `192.0.2.0/24`).

use std::collections::HashMap;

use quasar_client_core::player::{
    AccountResource, AccountStatus, AppDetails, AppProfiles, HighlightItem, HighlightReason,
    LibraryItem, LibraryItemKind, LibraryState, PlayHistoryEntry, PlaybackPhase, PlayerCodec,
    ProfileOption, ProfilePreferences, ProfileRung,
};
use uuid::Uuid;

#[path = "fixtures_account.rs"]
mod account;

use crate::model::hud::{Dock, HudTab, Level};
use crate::model::library::{Choices, KindFilter, SortMode};
use crate::model::nav::Route;
use crate::screens::{
    AddServer, AddStep, Frame, Game, Home, Library, Offer, Page, Screen, ServerRow, Servers,
    Session, SignIn,
};

/// Which field or control starts focused, so the PNG shows the focus ring a person would see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focused {
    Nothing,
    Address,
    Email,
    /// The "Remember password" checkbox.
    Remember,
    /// The open dialog itself.
    Dialog,
    /// A button or bar item by its element id, with the focus ring drawn as after a key press or
    /// a controller's move.
    Element(&'static str),
}

pub struct Fixture {
    /// File stem of the PNG.
    pub name: &'static str,
    pub screen: Screen,
    pub focused: Focused,
    /// What the library's tiles show.
    pub art: FixtureArt,
}

/// What a fixture's library tiles show (`snapshot.rs` builds `Ui::art` from it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixtureArt {
    /// Nothing asked of a cache: every tile is its gradient placeholder.
    None,
    /// Every row with art shows it, decoded from `fixtures/fake-quasar/artwork/` (the fake
    /// server's in-tree images) as the cache would; the others their placeholder.
    Loaded,
    /// Every row with art is still loading: the skeleton.
    Loading,
    /// As `Loaded`, but the stage's logo is still loading: the name stands in its slot.
    LogoLoading,
    /// As `Loaded`, but the stage's logo decoded below the minimum legible size: the name
    /// stands in its slot.
    LogoTiny,
}

impl FixtureArt {
    /// What the art other than the stage's logo shows.
    pub fn base(self) -> FixtureArt {
        match self {
            FixtureArt::LogoLoading | FixtureArt::LogoTiny => FixtureArt::Loaded,
            other => other,
        }
    }
}

/// Where a fixture row's art is read from: the fake server's in-tree images.
pub const ARTWORK_DIR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/fake-quasar/artwork"
);

const SERVER: &str = "https://quasar.example:8443";
const LAN_SERVER: &str = "http://192.0.2.10:8080";
const ACCOUNT: &str = "alex@example.com";

fn fixture(name: &'static str, screen: Screen, focused: Focused) -> Fixture {
    Fixture {
        name,
        screen,
        focused,
        art: FixtureArt::None,
    }
}

fn saved(n: u128, url: &str) -> ServerRow {
    ServerRow {
        id: Uuid::from_u128(n),
        name: url
            .split_once("://")
            .map_or(url, |(_, rest)| rest)
            .to_owned(),
        url: url.to_owned(),
    }
}

fn saved_servers() -> Vec<ServerRow> {
    vec![
        saved(1, SERVER),
        saved(2, LAN_SERVER),
        saved(3, "https://media.example"),
    ]
}

/// The signed-in frame on `route` around `page`, nothing to go back to.
fn frame(route: Route, page: Page) -> Screen {
    Screen::Frame(Frame {
        route,
        can_go_back: false,
        can_go_forward: false,
        account: ACCOUNT.to_owned(),
        server: SERVER.to_owned(),
        problem: None,
        not_remembered: None,
        page,
        palette: None,
        toast: None,
        account_menu: false,
        couch_leave: false,
        summary: None,
    })
}

/// "Now" for every fixture's captions: 2026-11-24 12:00 UTC.
pub const NOW_MS: i64 = 1_795_521_600_000;
const DAY_MS: i64 = 86_400_000;

/// A library item. `art`: the in-tree image's hash (`fixtures/fake-quasar/artwork/`).
#[allow(clippy::too_many_arguments)]
fn item(
    id: Uuid,
    name: &str,
    kind: LibraryItemKind,
    source: &str,
    genres: &[&str],
    added_days_ago: i64,
    favourite: bool,
    art: Option<&str>,
) -> LibraryItem {
    LibraryItem {
        id,
        name: name.to_owned(),
        description: String::new(),
        cover_url: art.map(|hash| format!("/v1/artwork/{hash}.png")),
        hero_url: None,
        logo_url: None,
        advertised_stream: None,
        favourite,
        kind,
        genres: genres.iter().map(|genre| (*genre).to_owned()).collect(),
        added_at_unix_ms: Some(NOW_MS - added_days_ago * DAY_MS),
        external_source: source.to_owned(),
        parent_app_id: None,
        details: Default::default(),
    }
}

/// The fake server's app id `n` (`fixtures/fake-quasar/apps-page-*.json`: the last group is `n`
/// written in decimal, `…-000000000014` for the fourteenth).
pub fn fake_id(n: u128) -> Uuid {
    Uuid::parse_str(&format!("a0000000-0000-4000-8000-{n:012}")).expect("a fake app id")
}

/// The fake server's library (`fixtures/fake-quasar/apps-page-*.json`): fourteen apps, Steam and
/// manual, a desktop and a launcher, two favourites, with their genres, dates and covers.
pub fn fake_items() -> Vec<LibraryItem> {
    let mut items = fake_items_covers();
    for item in &mut items {
        if let Some((_, hero, logo)) = HERO_LOGO.iter().find(|(n, _, _)| fake_id(*n) == item.id) {
            item.hero_url = hero.map(|hash| format!("/v1/artwork/{hash}.png"));
            item.logo_url = logo.map(|hash| format!("/v1/artwork/{hash}.png"));
        }
    }
    items
}

/// The fake server's hero and logo crops, by app (`apps-page-*.json`).
const HERO_LOGO: [(u128, Option<&str>, Option<&str>); 11] = [
    (
        1,
        Some("5737996b87dba570e1c21a768ab226b1ed7ce773831fd38c967ac8b8c8a4a27a"),
        Some("45f8a971e7f14e948b7a5d670ef69140564db0e4dbacc37410995ad1d40cf288"),
    ),
    (
        2,
        Some("4edc0055b014359637a5754fd85a0c7c16c9131f35fbc7112da5aca0ed075458"),
        Some("f6fd6be8cc8090d71ca38fa71239928f635e73cf2c4781de1fefb4af58803bba"),
    ),
    (
        3,
        Some("2b64bf85deb1359b20579419548e6a5dcdd48feeed5e74aa41111fb9746aa1ed"),
        Some("8c2b9f7f787272f840b29b8f05abc3e580d424acc75b8ea1ab86e977fd266d48"),
    ),
    (
        4,
        Some("dd5796b40210b22e8aa036030041ef1e3e6b63912a4a1e0c7c7823543f27c35e"),
        Some("61386abdf7f696d57a3c19b1191d6778f00c84d0dba2ef39ea8a4d94e705caa3"),
    ),
    (
        5,
        Some("ef1d1e987cf311530a249865931575f8a244fc8ef408707675364f07a3e6a37d"),
        Some("dae2c14b9c3a1664c52a8338e73959b0c7c72b77547cff14bb39d5d2838428e2"),
    ),
    (
        6,
        None,
        Some("73bd9f7d1291542b83db1d4558e49138188a792919731917e6e3228d8a13d119"),
    ),
    (
        8,
        Some("82955523ff1098ef10723a1b8e33aef149cdadf2bd8776f4540d07dbc7310ce0"),
        Some("250f9493235f9412caf65833df1f1d0aaf8ae6a8ba85043bdf3e861db709932b"),
    ),
    (
        9,
        Some("10eef4660b512a66e6259717732fda3924aed0802fac212d2f49c9d97cd5d869"),
        Some("ae6adfc3c2c04ce56d11b5e680f4b6d8fa74faa885d312e7a858a44840c20ae1"),
    ),
    (
        10,
        Some("de9e25866f3e58e1d2eddc1d9bafd0475d8eb2c15e77b84875c0ad25370f3e30"),
        Some("dd91d9dc1f6817f943840d6eee52242dd722ca90bfaea69c935d72d841f566be"),
    ),
    (
        12,
        Some("fec9a884778c4c8195e36adf04f1902a1ff9054a7f9c3a7a20ebefe8b8766f90"),
        Some("2990fec7592e438ca29a1a0ee3c69402a505038357197c90830b176886b8a2a8"),
    ),
    (
        13,
        Some("28d68ce4bf0d1f848116fa77d77fd484547eb9a1becd0e87fd381443dd8f3d8e"),
        Some("977c7950017dea6b9abdda8c7c7e75a4f0cf49733a3f763b974806e4d402f0b3"),
    ),
];

/// The fake server's library with its covers only.
fn fake_items_covers() -> Vec<LibraryItem> {
    use LibraryItemKind::{Desktop, Game, Launcher};
    let row = |n: u128, name: &str, kind, source, genres: &[&str], ago, favourite, art| {
        item(fake_id(n), name, kind, source, genres, ago, favourite, art)
    };
    vec![
        row(
            1,
            "Rally Forever",
            Game,
            "steam",
            &["Racing", "Sports"],
            268,
            true,
            Some("6a4dffd8662c168c728251eb0e7567715d407e21e146172d16f376fe182ab9bf"),
        ),
        row(
            2,
            "Orbital Garden",
            Game,
            "steam",
            &["Simulation", "Casual"],
            267,
            false,
            Some("7e74472e474f5524937a2ca967740274d5ea59ed4acf5153e412c9b3a8db6a64"),
        ),
        row(
            3,
            "Night Train",
            Game,
            "",
            &["Adventure", "Puzzle"],
            266,
            true,
            Some("80aa7a650b8946e7aa0106616ca22cb95f7f755c75a7f40c18e5b4c061a4f8b5"),
        ),
        row(
            4,
            "Copper Knights",
            Game,
            "steam",
            &["RPG", "Strategy"],
            265,
            false,
            Some("1b85788f7edff1598a0ffa82099094f7365ce3de818e725483f8fe48a1003b55"),
        ),
        row(
            5,
            "Tidepool",
            Game,
            "",
            &["Puzzle", "Casual"],
            264,
            false,
            Some("ef1d1e987cf311530a249865931575f8a244fc8ef408707675364f07a3e6a37d"),
        ),
        row(
            6,
            "Signal Lost",
            Game,
            "steam",
            &["Action", "Shooter"],
            263,
            false,
            Some("5150356fe03ee8a07366e152ea2ecf6515d62747526000c9dc113f9f001fce76"),
        ),
        row(7, "Desktop", Desktop, "", &[], 323, false, None),
        row(
            8,
            "Lantern Keeper",
            Game,
            "steam",
            &["Adventure", "Indie"],
            261,
            false,
            Some("de91b37e154c10e16823f6573326ac0ae21735e036d397bc3feb518e86aa60a5"),
        ),
        row(
            9,
            "Frostline",
            Game,
            "steam",
            &["Action", "Racing"],
            35,
            false,
            Some("588e6422c00939a14ee6e4d4d930c67206b3997a7e95f08422d3127b49a49ff5"),
        ),
        row(
            10,
            "Paper Planets",
            Game,
            "",
            &["Strategy", "Simulation"],
            259,
            false,
            Some("ff60292966ff3a5c88a541b23d2d7df86f8408a253dbc23eb89952f6cdcfcdd7"),
        ),
        row(
            11,
            "Midnight Arcade",
            Game,
            "steam",
            &["Action", "Arcade"],
            258,
            false,
            None,
        ),
        row(
            12,
            "Hollow Bells",
            Game,
            "steam",
            &["RPG", "Indie"],
            257,
            false,
            Some("b64c2a42b663131ba18dbbbcdf2c95fa6a5d33def82f438aeea7a5ee0e5fe88a"),
        ),
        row(
            13,
            "Glass Harbor",
            Game,
            "steam",
            &["Simulation", "Adventure"],
            23,
            false,
            Some("d5dc62432bb67bcec146fbd684b3b410e20747e05201d2bdb87bddd284269275"),
        ),
        row(14, "Big Picture", Launcher, "steam", &[], 323, false, None),
    ]
}

/// The fake server's play history (`fixtures/fake-quasar/play-history.json`).
pub fn fake_history() -> Vec<PlayHistoryEntry> {
    let entry = |n: u128, hours_ago: i64, sessions: u64, total_seconds: u64| PlayHistoryEntry {
        app_id: fake_id(n),
        last_played_at_unix_ms: NOW_MS - hours_ago * 3_600_000,
        sessions,
        total_seconds,
    };
    vec![
        entry(1, 16, 14, 41_220),
        entry(4, 65, 6, 18_600),
        entry(3, 278, 2, 3_900),
    ]
}

/// The fake server's highlights (`fixtures/fake-quasar/highlights.json`), in its order.
pub fn fake_highlights() -> Vec<HighlightItem> {
    let item = |n: u128, reason, play_seconds, hours_ago: Option<i64>| HighlightItem {
        app_id: fake_id(n),
        reason,
        session_id: None,
        session_started_at_unix_ms: None,
        play_seconds,
        last_played_at_unix_ms: hours_ago.map(|hours| NOW_MS - hours * 3_600_000),
    };
    vec![
        item(1, HighlightReason::MostPlayed, 41_220, Some(16)),
        item(4, HighlightReason::Resume, 18_600, Some(65)),
        item(9, HighlightReason::RecentlyAdded, 0, None),
        item(13, HighlightReason::RecentlyAdded, 0, None),
    ]
}

/// The fake server's store facts, by app (`apps-page-*.json`): developer, publisher, release
/// date, controller support.
type Facts = (
    u128,
    Option<&'static str>,
    Option<&'static str>,
    Option<&'static str>,
    Option<&'static str>,
);
const FACTS: [Facts; 13] = [
    (
        1,
        Some("Gravel Works"),
        Some("Gravel Works"),
        Some("2023-04-12"),
        Some("full"),
    ),
    (
        2,
        Some("Moss & Moon"),
        Some("Moss & Moon"),
        Some("2022-09-30"),
        Some("partial"),
    ),
    (3, Some("Platform Nine"), None, Some("2021-11-02"), None),
    (
        4,
        Some("Anvil Hall"),
        Some("Anvil Hall"),
        Some("2024-02-20"),
        Some("full"),
    ),
    (5, Some("Shoreline"), None, Some("2020-06-18"), None),
    (
        6,
        Some("Static Bloom"),
        Some("Static Bloom"),
        Some("2025-01-09"),
        Some("full"),
    ),
    (
        8,
        Some("Wick"),
        Some("Wick"),
        Some("2023-10-31"),
        Some("partial"),
    ),
    (
        9,
        Some("Polar Shift"),
        Some("Polar Shift"),
        Some("2024-12-01"),
        Some("full"),
    ),
    (10, Some("Fold Studio"), None, Some("2019-03-14"), None),
    (
        11,
        Some("Neon Row"),
        Some("Neon Row"),
        Some("2018-08-08"),
        Some("full"),
    ),
    (12, Some("Belfry"), Some("Belfry"), Some("2025-05-05"), None),
    (
        13,
        Some("Lighthouse Co."),
        Some("Lighthouse Co."),
        Some("2024-07-07"),
        Some("partial"),
    ),
    (14, None, None, None, Some("full")),
];

/// The fake server's library with what a game page reads too: each app's description and store
/// facts (`apps-page-*.json`).
pub fn fake_items_with_details() -> Vec<LibraryItem> {
    let mut items = fake_items();
    for item in &mut items {
        item.description = match item.kind {
            LibraryItemKind::Desktop => {
                "A made-up desktop entry in the fake-quasar fixtures.".into()
            }
            LibraryItemKind::Launcher => {
                "A made-up launcher entry in the fake-quasar fixtures.".into()
            }
            _ => format!(
                "{} is a made-up app in the fake-quasar fixtures.",
                item.name
            ),
        };
        if let Some((_, developer, publisher, released, controller)) =
            FACTS.iter().find(|(n, ..)| fake_id(*n) == item.id)
        {
            item.details = AppDetails {
                developer: developer.map(str::to_owned),
                publisher: publisher.map(str::to_owned),
                release_date: released.map(str::to_owned),
                controller_support: controller.map(str::to_owned),
                ..AppDetails::default()
            };
        }
    }
    items
}

/// The fake server's profiles (`profiles.json`) as core resolves them on a Mac that decodes
/// H.264 and HEVC: Balanced 1080p60 (recommended), Crisp 1440p60 (its H.264 rung ineligible),
/// Smooth 1080p120 (risky: the display refreshes slower), Sharp 4K60 (ineligible: the connection
/// is too slow), Lite 720p60 and Saver 720p30 (H.264 only).
pub fn fake_profiles() -> Vec<ProfileOption> {
    const REFRESH: (&str, &str) = (
        "display_refresh_too_low",
        "This display refreshes at 60 Hz; 120 fps will not all be shown.",
    );
    const SLOW_4K: (&str, &str) = (
        "bandwidth_too_low",
        "The measured connection is too slow for 4K.",
    );
    const SLOW_1440: (&str, &str) = (
        "bandwidth_too_low",
        "The measured connection is too slow for H.264 at 1440p.",
    );
    #[derive(Clone, Copy, PartialEq)]
    enum V {
        Ok,
        Risky,
        Off,
    }
    let rung = |position,
                codec,
                height: u32,
                fps,
                bitrate_kbps,
                verdict: V,
                reason: Option<(&str, &str)>| {
        ProfileRung {
            position,
            codec: Some(codec),
            width: height * 16 / 9,
            height,
            fps,
            bitrate_kbps,
            eligible: verdict == V::Ok,
            risky: verdict == V::Risky,
            reasons: reason.iter().map(|(_, m)| (*m).to_owned()).collect(),
            reason_codes: reason.iter().map(|(c, _)| (*c).to_owned()).collect(),
        }
    };
    let profile = |id: &str,
                   name: &str,
                   verdict: V,
                   reason: Option<(&str, &str)>,
                   recommended,
                   nominal: (u32, u32, u32),
                   rungs| ProfileOption {
        id: id.to_owned(),
        name: name.to_owned(),
        eligible: verdict == V::Ok,
        risky: verdict == V::Risky,
        reasons: reason.iter().map(|(_, m)| (*m).to_owned()).collect(),
        reason_codes: reason.iter().map(|(c, _)| (*c).to_owned()).collect(),
        nominal: quasar_client_core::player::ProfileNominal {
            width: nominal.0 * 16 / 9,
            height: nominal.0,
            fps: nominal.1,
            bitrate_kbps: nominal.2,
        },
        recommended,
        rungs,
        pyrowave: None,
    };
    use PlayerCodec::{Av1, H264, H265};
    vec![
        profile(
            "balanced-1080p60",
            "Balanced",
            V::Ok,
            None,
            true,
            (1080, 60, 15_000),
            vec![
                rung(1, H265, 1080, 60, 12_000, V::Ok, None),
                rung(2, H264, 1080, 60, 15_000, V::Ok, None),
                rung(3, H264, 720, 60, 8_000, V::Ok, None),
            ],
        ),
        profile(
            "crisp-1440p60",
            "Crisp",
            V::Ok,
            None,
            false,
            (1440, 60, 24_000),
            vec![
                rung(1, H265, 1440, 60, 20_000, V::Ok, None),
                rung(2, H264, 1440, 60, 28_000, V::Off, Some(SLOW_1440)),
            ],
        ),
        profile(
            "smooth-1080p120",
            "Smooth",
            V::Risky,
            Some(REFRESH),
            false,
            (1080, 120, 25_000),
            vec![
                rung(1, H265, 1080, 120, 22_000, V::Risky, Some(REFRESH)),
                rung(2, H264, 1080, 120, 25_000, V::Risky, Some(REFRESH)),
            ],
        ),
        profile(
            "sharp-4k60",
            "Sharp",
            V::Off,
            Some(SLOW_4K),
            false,
            (2160, 60, 45_000),
            vec![
                rung(1, Av1, 2160, 60, 35_000, V::Off, Some(SLOW_4K)),
                rung(2, H265, 2160, 60, 40_000, V::Off, Some(SLOW_4K)),
                rung(3, H264, 2160, 60, 45_000, V::Off, Some(SLOW_4K)),
            ],
        ),
        profile(
            "lite-720p60",
            "Lite",
            V::Ok,
            None,
            false,
            (720, 60, 8_000),
            vec![
                rung(1, H265, 720, 60, 6_000, V::Ok, None),
                rung(2, H264, 720, 60, 8_000, V::Ok, None),
            ],
        ),
        profile(
            "saver-720p30",
            "Saver",
            V::Ok,
            None,
            false,
            (720, 30, 4_000),
            vec![rung(1, H264, 720, 30, 4_000, V::Ok, None)],
        ),
    ]
}

/// The fake server's profile preferences (`profile-preferences.json`).
fn fake_preferences() -> ProfilePreferences {
    ProfilePreferences {
        default_profile_id: None,
        global_default_profile_id: Some("balanced-1080p60".to_owned()),
        user_overrides_allowed: Some(true),
        steam_dialogs: None,
    }
}

/// What a fixture's launch options panel shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Panel {
    Closed,
    /// Open on the selection Play would send.
    Open,
    /// Open on this draft.
    Draft(crate::model::launch_options::Draft),
}

/// The fake games, the first with a name longer than a narrow stage is wide and no logo.
fn long_named() -> Vec<LibraryItem> {
    let mut items = fake_items_with_details();
    if let Some(item) = items.iter_mut().find(|item| item.id == fake_id(1)) {
        item.name = "Rally Forever: The Long Way Round the Quiet Meridian".to_owned();
        item.logo_url = None;
    }
    items
}

/// A game page for `items` through the model's own rules (`model::game::game_page`): `loaded`,
/// the app's menu, the preferences and the history have answered; otherwise they are on their
/// way.
pub fn game_of(items: Vec<LibraryItem>, app: Uuid, loaded: bool, panel: Panel) -> Game {
    let library = LibraryState::Ready {
        items,
        loaded_at_unix_ms: NOW_MS,
    };
    let profiles = AppProfiles {
        status: AccountStatus::Ready,
        profiles: Some(fake_profiles()),
        requested_at_unix_ms: NOW_MS,
        network_measured: Some(true),
    };
    fn loading<T>() -> AccountResource<T> {
        AccountResource {
            status: AccountStatus::Loading,
            value: None,
            failure: None,
        }
    }
    let (preferences, history) = if loaded {
        (ready(fake_preferences()), ready(fake_history()))
    } else {
        (loading(), loading())
    };
    let codecs = quasar_client_core::capability::CodecMap::videotoolbox_floor();
    let draft = match panel {
        Panel::Closed => None,
        Panel::Draft(draft) => Some(draft),
        Panel::Open => {
            let LibraryState::Ready { items, .. } = &library else {
                unreachable!()
            };
            let details = items
                .iter()
                .find(|item| item.id == app)
                .map(|item| item.details.clone())
                .unwrap_or_default();
            crate::model::game::settings_line(&crate::model::game::SettingsInput {
                profiles: Some(&profiles),
                preferences: &preferences,
                details: &details,
                codecs,
                remembered: None,
                default_shown: None,
            })
            .1
            .map(|selection| selection.committed)
        }
    };
    crate::model::game::game_page(&crate::model::game::GameInput {
        app_id: app,
        library: &library,
        profiles: loaded.then_some(&profiles),
        preferences: &preferences,
        history: &history,
        pending: &HashMap::new(),
        can_play: true,
        launching: false,
        form: crate::device::Form::Mac,
        notice: None,
        codecs,
        pyrowave: crate::device::PyroWaveDecoder::NotYet,
        remembered: None,
        options: draft.as_ref(),
        default_shown: None,
        default_notice: None,
        now_ms: NOW_MS,
    })
}

/// A game page's frame, opened from the library (so Back has somewhere to go).
fn game_frame(game: Game) -> Screen {
    match frame(Route::Game(game.app_id), Page::Game(game)) {
        Screen::Frame(mut framed) => {
            framed.can_go_back = true;
            Screen::Frame(framed)
        }
        other => other,
    }
}

/// The fake server's library where one app has nothing but its name: no art, no description, no
/// genres, no store facts, never played (the game page's minimal case).
fn minimal_items() -> (Vec<LibraryItem>, Uuid) {
    let app = fake_id(11);
    let items = fake_items_with_details()
        .into_iter()
        .map(|mut item| {
            if item.id == app {
                item.cover_url = None;
                item.hero_url = None;
                item.logo_url = None;
                item.description = String::new();
                item.genres = Vec::new();
                item.details = AppDetails::default();
            }
            item
        })
        .collect();
    (items, app)
}

/// A loaded account resource.
fn ready<T>(value: T) -> AccountResource<T> {
    AccountResource {
        status: AccountStatus::Ready,
        value: Some(value),
        failure: None,
    }
}

/// Home for `library`, the highlights and the play history, through the model's own rules
/// (`model::home::home_page`), as the app would draw it (default built-in layout: `Unavailable`).
pub fn home_of(
    library: LibraryState,
    highlights: crate::model::home::Highlights<'_>,
    history: AccountResource<Vec<PlayHistoryEntry>>,
) -> Home {
    home_of_with_layout(
        library,
        highlights,
        history,
        &quasar_client_core::player::HomeLayoutState::Unavailable,
    )
}

/// Home for `library`, the highlights, the play history, and a server-owned layout (`amendment 101`).
pub fn home_of_with_layout(
    library: LibraryState,
    highlights: crate::model::home::Highlights<'_>,
    history: AccountResource<Vec<PlayHistoryEntry>>,
    layout: &quasar_client_core::player::HomeLayoutState,
) -> Home {
    crate::model::home::home_page(&crate::model::home::HomeInput {
        library: &library,
        highlights,
        history: &history,
        layout,
        pending: &HashMap::new(),
        can_play: true,
        form: crate::device::Form::Mac,
        notice: None,
        now_ms: NOW_MS,
        live: None,
    })
}

/// Home over the fake server with a server-owned layout (amendment 101): custom order
/// (`favourites`, then `highlights`), custom titles, one disabled section and one unknown kind.
fn fake_home_server_layout() -> Home {
    use quasar_client_core::player::{HomeLayoutState, HomeSection, HomeSectionKind};
    let highlights = fake_highlights();
    let layout = HomeLayoutState::Ready(vec![
        HomeSection {
            id: "pinned_favs".into(),
            kind: HomeSectionKind::Favourites,
            title: "Pinned favourites".into(),
            enabled: true,
        },
        HomeSection {
            id: "disabled_recent".into(),
            kind: HomeSectionKind::JumpBackIn,
            title: "Hidden recent".into(),
            enabled: false,
        },
        HomeSection {
            id: "future_curated".into(),
            kind: HomeSectionKind::Unknown("curated_collection".into()),
            title: "Curated".into(),
            enabled: true,
        },
        HomeSection {
            id: "featured_picks".into(),
            kind: HomeSectionKind::Highlights,
            title: "Staff picks".into(),
            enabled: true,
        },
    ]);
    home_of_with_layout(
        LibraryState::Ready {
            items: fake_items(),
            loaded_at_unix_ms: NOW_MS,
        },
        crate::model::home::Highlights::Ready(&highlights),
        ready(fake_history()),
        &layout,
    )
}

/// Home over the fake server: its library, highlights and play history.
fn fake_home() -> Home {
    let highlights = fake_highlights();
    home_of(
        LibraryState::Ready {
            items: fake_items(),
            loaded_at_unix_ms: NOW_MS,
        },
        crate::model::home::Highlights::Ready(&highlights),
        ready(fake_history()),
    )
}

/// A made-up library of `n` titles over every letter, three sources and a few genres (two of
/// them popular enough for the genre filter), for the letter sections, the index and the genres.
pub fn big_items(n: usize) -> Vec<LibraryItem> {
    const FIRST: [&str; 26] = [
        "Amber", "Basalt", "Cinder", "Drift", "Ember", "Fable", "Granite", "Harbor", "Iris",
        "Jade", "Kestrel", "Lumen", "Mosaic", "Nimbus", "Onyx", "Prism", "Quartz", "Rook",
        "Saffron", "Tundra", "Umber", "Vesper", "Willow", "Xenon", "Yarrow", "Zephyr",
    ];
    const SECOND: [&str; 5] = ["Run", "Odyssey", "Tactics", "Garden", "Legends"];
    const GENRES: [&str; 4] = ["Racing", "Puzzle", "Adventure", "Strategy"];
    (0..n)
        .map(|i| {
            let name = format!("{} {}", FIRST[i % 26], SECOND[(i / 26) % 5]);
            let source = if i % 10 == 9 { "" } else { "steam" };
            let genre = GENRES[if i % 5 < 2 { 0 } else { (i % 5) - 1 }];
            item(
                Uuid::from_u128(0xb000 + i as u128),
                &name,
                LibraryItemKind::Game,
                source,
                &[genre],
                (i % 300) as i64,
                i % 9 == 0,
                None,
            )
        })
        .collect()
}

/// The library page for `items`, the play history and `choices`, through the model's own rules
/// (`model::library_page`), as the app would draw it.
pub fn library_of(
    items: Vec<LibraryItem>,
    history: Option<Vec<PlayHistoryEntry>>,
    choices: Choices,
    search_page: bool,
) -> Library {
    let state = LibraryState::Ready {
        items,
        loaded_at_unix_ms: NOW_MS,
    };
    crate::model::library_page(&crate::model::LibraryInput {
        library: &state,
        history: history.as_deref(),
        choices: &choices,
        pending: &HashMap::new(),
        can_play: true,
        form: crate::device::Form::Mac,
        notice: None,
        grid_width: None,
        fit: crate::model::grid::Fit::Fill,
        now_ms: NOW_MS,
        search_page,
    })
}

fn library(library: Library) -> Page {
    Page::Library(std::sync::Arc::new(library))
}

/// The fake server's library as the app shows it at first: A–Z, grouped by source.
fn fake_library() -> Library {
    library_of(
        fake_items(),
        Some(fake_history()),
        Choices::default(),
        false,
    )
}

/// A library with no title the fixture names, for its loading, failed or empty states.
fn library_status(status: &str) -> Page {
    Page::Library(std::sync::Arc::new(Library {
        status: Some(status.to_owned()),
        can_launch: true,
        ..Library::default()
    }))
}

/// The art fixtures' library: the fake server's first five tiles with their covers, one with a
/// cover the cache has not got (its placeholder), and the desktop with none.
fn art_library() -> Library {
    let wanted = [1, 2, 5, 7, 11].map(fake_id);
    let items = fake_items()
        .into_iter()
        .filter(|item| wanted.contains(&item.id))
        .collect();
    library_of(items, None, Choices::default(), false)
}

/// A deterministic made-up SHA-256, in the form the server logs.
fn fingerprint() -> String {
    (0u8..32)
        .map(|i| format!("{:02X}", i.wrapping_mul(37).wrapping_add(11)))
        .collect::<Vec<_>>()
        .join(":")
}

/// The size the snapshots draw a fixture at (the app's opening size), in points.
pub const WINDOW_W: f32 = 1120.0;
pub const WINDOW_H: f32 = 700.0;

pub fn all() -> Vec<Fixture> {
    with_form_variants(base_fixtures())
}

/// Every fixture drawn in its own form (the Mac's, or Couch mode's TV).
fn base_fixtures() -> Vec<Fixture> {
    let entry = |address: &str, error: Option<&str>| {
        Screen::AddServer(AddServer {
            address: address.to_owned(),
            step: AddStep::Entry {
                error: error.map(str::to_owned),
                detail: None,
                details_open: false,
            },
            has_saved_servers: false,
        })
    };
    let unreachable = |details_open: bool| {
        Screen::AddServer(AddServer {
            address: SERVER.to_owned(),
            step: AddStep::Entry {
                error: Some(
                    "Couldn't reach this server. Check the address and port, then try again."
                        .to_owned(),
                ),
                detail: Some("tcp connect error: Connection refused (os error 61)".to_owned()),
                details_open,
            },
            has_saved_servers: false,
        })
    };
    let sign_in = |email: &str, password: &str, problems: &[&str], remember: bool| {
        Screen::SignIn(SignIn {
            server: SERVER.to_owned(),
            notice: None,
            email: email.to_owned(),
            password: crate::screens::Masked::new(password),
            remember_password: remember,
            signing_in: false,
            saved_elsewhere: false,
            not_remembered: false,
            problems: problems.iter().map(|p| (*p).to_owned()).collect(),
        })
    };
    let session = |phase: PlaybackPhase, problem: Option<&str>, stream: Option<&str>| {
        Screen::Session(Session {
            app_id: Uuid::from_u128(0x5b),
            art: None,
            loader: None,
            failure: None,
            app_name: "Steam Big Picture".to_owned(),
            phase: phase.name().to_owned(),
            detail: None,
            stream: stream.map(str::to_owned),
            problem: problem.map(str::to_owned),
            captured: false,
            hud: Some(hud_at(Level::Pill, None, Dock::Bottom)),
            cues: Default::default(),
            room: Default::default(),
            touch: None,
        })
    };
    // Just captured: no title bar, the release chord's hint at the picture's top edge.
    let mut captured = hud_screen(hud_captured(), true);
    if let Screen::Session(session) = &mut captured {
        session.cues.release_hint = true;
    }

    vec![
        fixture(
            "servers-list",
            Screen::Servers(Servers {
                rows: saved_servers(),
                confirm_remove: None,
                problem: None,
                set_aside: Vec::new(),
                set_aside_notice: None,
            }),
            Focused::Nothing,
        ),
        fixture(
            "servers-set-aside",
            Screen::Servers(Servers {
                rows: saved_servers(),
                confirm_remove: None,
                problem: None,
                set_aside: vec![ServerRow {
                    id: Uuid::from_u128(9),
                    name: "Living room (old)".to_owned(),
                    url: SERVER.to_owned(),
                }],
                set_aside_notice: Some(crate::device::Form::Mac.words(
                    "The saved server list has the same address more than once, so only the \
                         first entry for it is used. The other entry is shown below as not in \
                         use; removing it deletes what {this} stored for it.",
                )),
            }),
            Focused::Nothing,
        ),
        fixture(
            "servers-remove-confirm",
            Screen::Servers(Servers {
                rows: saved_servers(),
                confirm_remove: Some(saved(2, LAN_SERVER)),
                problem: None,
                set_aside: Vec::new(),
                set_aside_notice: None,
            }),
            Focused::Dialog,
        ),
        fixture(
            "launch-restoring",
            Screen::AddServer(AddServer {
                address: String::new(),
                step: AddStep::Checking {
                    base: SERVER.to_owned(),
                    held_launch: false,
                },
                has_saved_servers: false,
            }),
            Focused::Nothing,
        ),
        fixture(
            "launch-restoring-held",
            Screen::AddServer(AddServer {
                address: String::new(),
                step: AddStep::Checking {
                    base: SERVER.to_owned(),
                    held_launch: true,
                },
                has_saved_servers: false,
            }),
            Focused::Nothing,
        ),
        // Started by a link for a game on another saved server (#279).
        fixture(
            "launch-other-server",
            Screen::AddServer(AddServer {
                address: String::new(),
                step: AddStep::OtherServer {
                    name: "Living room".to_owned(),
                    last: Some("Study".to_owned()),
                },
                has_saved_servers: false,
            }),
            Focused::Nothing,
        ),
        fixture("add-server-empty", entry("", None), Focused::Address),
        fixture(
            "add-server-with-saved",
            Screen::AddServer(AddServer {
                address: String::new(),
                step: AddStep::Entry {
                    error: None,
                    detail: None,
                    details_open: false,
                },
                has_saved_servers: true,
            }),
            Focused::Address,
        ),
        // The plain sentence first, the socket's words under Details (`ReviewError::problem`).
        fixture(
            "add-server-unreachable",
            unreachable(false),
            Focused::Address,
        ),
        fixture(
            "add-server-unreachable-details",
            unreachable(true),
            Focused::Element(crate::elements::ADD_SERVER_DETAILS),
        ),
        fixture(
            "add-server-untrusted-certificate",
            Screen::AddServer(AddServer {
                address: SERVER.to_owned(),
                step: AddStep::Review(Offer {
                    base_url: SERVER.to_owned(),
                    fingerprint: fingerprint(),
                    subject: "CN=quasar.example".to_owned(),
                    // Long enough to need wrapping in the dialog (#336).
                    names: vec![
                        "quasar.example".to_owned(),
                        "media-server.living-room.quasar.example".to_owned(),
                        "streaming-gateway-with-a-rather-long-name.quasar.example".to_owned(),
                        "192.0.2.10".to_owned(),
                        "2001:db8::10".to_owned(),
                    ],
                    expires: "2027-03-14".to_owned(),
                }),
                has_saved_servers: false,
            }),
            Focused::Dialog,
        ),
        fixture(
            "add-server-lan-http",
            Screen::AddServer(AddServer {
                address: LAN_SERVER.to_owned(),
                step: AddStep::LanWarning {
                    input: LAN_SERVER.to_owned(),
                },
                has_saved_servers: false,
            }),
            Focused::Nothing,
        ),
        fixture("sign-in-empty", sign_in("", "", &[], false), Focused::Email),
        fixture(
            "sign-in-remember",
            sign_in(ACCOUNT, "correct horse", &[], true),
            Focused::Remember,
        ),
        fixture(
            "sign-in-error",
            sign_in(
                ACCOUNT,
                "correct horse",
                &["The email or password is not right."],
                false,
            ),
            Focused::Email,
        ),
        fixture(
            "sign-in-saved-elsewhere",
            Screen::SignIn(SignIn {
                server: SERVER.to_owned(),
                notice: None,
                email: String::new(),
                password: crate::screens::Masked::default(),
                remember_password: false,
                signing_in: false,
                saved_elsewhere: true,
                not_remembered: false,
                problems: Vec::new(),
            }),
            Focused::Email,
        ),
        fixture(
            "sign-in-not-remembered",
            Screen::SignIn(SignIn {
                server: SERVER.to_owned(),
                notice: None,
                email: ACCOUNT.to_owned(),
                password: crate::screens::Masked::default(),
                remember_password: false,
                signing_in: false,
                saved_elsewhere: false,
                not_remembered: true,
                problems: Vec::new(),
            }),
            Focused::Email,
        ),
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "library-loaded",
                frame(Route::Library, library(fake_library())),
                Focused::Nothing,
            )
        },
        // The same at 800 points (owner review 2026-11-26): Home's tile size, fewer columns.
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "library-loaded-w800",
                frame(Route::Library, library(fake_library())),
                Focused::Nothing,
            )
        },
        fixture(
            "library-grouped",
            frame(
                Route::Library,
                library(library_of(big_items(78), None, Choices::default(), false)),
            ),
            Focused::Nothing,
        ),
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "library-filtered",
                frame(
                    Route::Library,
                    library(library_of(
                        fake_items(),
                        Some(fake_history()),
                        Choices {
                            kind: KindFilter::Favourite,
                            sort: SortMode::Most,
                            ..Choices::default()
                        },
                        false,
                    )),
                ),
                Focused::Nothing,
            )
        },
        fixture(
            "library-genre",
            frame(
                Route::Library,
                library(library_of(
                    big_items(78),
                    Some(Vec::new()),
                    Choices {
                        genre: Some("Racing".to_owned()),
                        sort: SortMode::Added,
                        ..Choices::default()
                    },
                    false,
                )),
            ),
            Focused::Nothing,
        ),
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "library-search",
                frame(
                    Route::Search,
                    Page::Search(std::sync::Arc::new(library_of(
                        fake_items(),
                        Some(fake_history()),
                        Choices {
                            query: "night".to_owned(),
                            ..Choices::default()
                        },
                        true,
                    ))),
                ),
                Focused::Nothing,
            )
        },
        fixture(
            "library-search-empty",
            frame(
                Route::Search,
                Page::Search(std::sync::Arc::new(library_of(
                    fake_items(),
                    Some(fake_history()),
                    Choices {
                        query: "zzyzx".to_owned(),
                        ..Choices::default()
                    },
                    true,
                ))),
            ),
            Focused::Nothing,
        ),
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "library-palette",
                match frame(Route::Library, library(fake_library())) {
                    Screen::Frame(mut framed) => {
                        framed.palette = Some(palette_for("ra"));
                        Screen::Frame(framed)
                    }
                    other => other,
                },
                Focused::Nothing,
            )
        },
        // Nothing matches a long search: the row that opens the Search page keeps its title, and
        // the search it quotes is cut (#530).
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "library-palette-none-phone-w390-h844",
                match frame(Route::Library, library(fake_library())) {
                    Screen::Frame(mut framed) => {
                        framed.palette = Some(palette_for(
                            "the quiet harbour beyond the northern lighthouse at low tide",
                        ));
                        Screen::Frame(framed)
                    }
                    other => other,
                },
                Focused::Element(crate::elements::PALETTE_SEARCH),
            )
        },
        // Owner review 2026-11-25: the palette opens on the recent games, with their covers.
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "home-palette-recent",
                match frame(Route::Home, Page::Home(fake_home())) {
                    Screen::Frame(mut framed) => {
                        framed.palette = Some(palette_for(""));
                        Screen::Frame(framed)
                    }
                    other => other,
                },
                Focused::Nothing,
            )
        },
        // Council round 3: driven by the keyboard or a controller, the palette's active row
        // carries the beam (focus stays in the field), not only a tint.
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "home-palette-keys",
                match frame(Route::Home, Page::Home(fake_home())) {
                    Screen::Frame(mut framed) => {
                        framed.palette = Some(palette_for(""));
                        Screen::Frame(framed)
                    }
                    other => other,
                },
                Focused::Element(crate::elements::PALETTE_SEARCH),
            )
        },
        // The on-screen keyboard over the palette, typing its query: its key holds the one ring,
        // the palette's active row only its tint (review of PR #391).
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "home-palette-keyboard",
                match frame(Route::Home, Page::Home(fake_home())) {
                    Screen::Frame(mut framed) => {
                        framed.palette = Some(palette_for(PALETTE_KEYBOARD_QUERY));
                        Screen::Frame(framed)
                    }
                    other => other,
                },
                Focused::Element(crate::elements::OSK_KEY),
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "library-focus-tile",
                frame(Route::Library, library(fake_library())),
                Focused::Element("library.app.a0000000-0000-4000-8000-000000000004.open"),
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "library-art",
                frame(Route::Library, library(art_library())),
                Focused::Nothing,
            )
        },
        // Owner review 2026-11-25: the pointer over a cover shows Play and the name (`hover`).
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "library-tile-hover",
                frame(Route::Library, library(art_library())),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "home-tile-hover",
                frame(Route::Home, Page::Home(fake_home())),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loading,
            ..fixture(
                "library-art-loading",
                frame(Route::Library, library(art_library())),
                Focused::Nothing,
            )
        },
        fixture(
            "library-art-placeholders",
            frame(Route::Library, library(art_library())),
            Focused::Nothing,
        ),
        fixture(
            "library-not-remembered",
            match frame(
                Route::Library,
                library(library_of(
                    fake_items()[..3].to_vec(),
                    None,
                    Choices::default(),
                    false,
                )),
            ) {
                Screen::Frame(mut framed) => {
                    framed.not_remembered = Some(crate::screens::not_remembered_message(
                        crate::device::Form::Mac,
                    ));
                    Screen::Frame(framed)
                }
                other => other,
            },
            Focused::Nothing,
        ),
        fixture(
            "library-empty",
            frame(Route::Library, library_status("This account has no apps.")),
            Focused::Nothing,
        ),
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "home-loaded",
                match frame(Route::Home, Page::Home(fake_home())) {
                    Screen::Frame(mut framed) => {
                        framed.can_go_back = true;
                        Screen::Frame(framed)
                    }
                    other => other,
                },
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "home-server-layout",
                frame(Route::Home, Page::Home(fake_home_server_layout())),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::LogoLoading,
            ..fixture(
                "home-logo-loading",
                frame(Route::Home, Page::Home(fake_home())),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::LogoTiny,
            ..fixture(
                "home-logo-tiny",
                frame(Route::Home, Page::Home(fake_home())),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "home-empty",
                frame(
                    Route::Home,
                    Page::Home(home_of(
                        LibraryState::Ready {
                            items: fake_items()
                                .into_iter()
                                .map(|mut item| {
                                    item.favourite = false;
                                    item
                                })
                                .collect(),
                            loaded_at_unix_ms: NOW_MS,
                        },
                        crate::model::home::Highlights::Ready(&[]),
                        ready(Vec::new()),
                    )),
                ),
                Focused::Nothing,
            )
        },
        fixture(
            "home-loading",
            frame(
                Route::Home,
                Page::Home(home_of(
                    LibraryState::Loading,
                    crate::model::home::Highlights::Loading,
                    AccountResource::default(),
                )),
            ),
            Focused::Nothing,
        ),
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "home-focus-tile",
                frame(Route::Home, Page::Home(fake_home())),
                Focused::Element("home.highlights.a0000000-0000-4000-8000-000000000004.open"),
            )
        },
        fixture(
            "frame-focus-nav",
            frame(Route::Home, Page::Home(fake_home())),
            Focused::Element(crate::elements::NAV_LIBRARY),
        ),
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "frame-search",
                frame(
                    Route::Search,
                    Page::Search(std::sync::Arc::new(library_of(
                        fake_items(),
                        Some(fake_history()),
                        Choices {
                            query: "or".to_owned(),
                            ..Choices::default()
                        },
                        true,
                    ))),
                ),
                Focused::Nothing,
            )
        },
        // A search longer than its field, the caret behind it: the line has moved to the left, and
        // is cut at the field's edges (#429).
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "frame-search-long-phone-w390-h844",
                frame(
                    Route::Search,
                    Page::Search(std::sync::Arc::new(library_of(
                        fake_items(),
                        Some(fake_history()),
                        Choices {
                            query: "the quiet harbour beyond the northern lighthouse at low tide"
                                .to_owned(),
                            ..Choices::default()
                        },
                        true,
                    ))),
                ),
                Focused::Element(crate::elements::LIBRARY_SEARCH),
            )
        },
        // The strip's account menu, open, Change server focused (design language §3.3).
        fixture(
            "frame-account-menu",
            match frame(Route::Home, Page::Home(fake_home())) {
                Screen::Frame(frame) => Screen::Frame(Frame {
                    account_menu: true,
                    ..frame
                }),
                screen => screen,
            },
            Focused::Element(crate::elements::FRAME_ACCOUNT_SETTINGS),
        ),
        // The strip at narrower windows (`-wNNN`: the renderer opens the window NNN points wide):
        // the window's minimum (720, compact: glyphs, no wordmark or hints, the search field as
        // its ⌘K), 800 (still compact: under `design::strip_compact_below`, 890) and 900 (full,
        // the search field shrunk). The account avatar is on screen at every width.
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "home-strip-w720",
                frame(Route::Home, Page::Home(fake_home())),
                Focused::Element(crate::elements::NAV_LIBRARY),
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "home-strip-w800",
                frame(Route::Home, Page::Home(fake_home())),
                Focused::Element(crate::elements::FRAME_ACCOUNT),
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "home-strip-w900",
                frame(Route::Home, Page::Home(fake_home())),
                Focused::Element(crate::elements::FRAME_ACCOUNT),
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "game-loaded",
                game_frame(game_of(
                    fake_items_with_details(),
                    fake_id(1),
                    true,
                    Panel::Closed,
                )),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::LogoLoading,
            ..fixture(
                "game-logo-loading",
                game_frame(game_of(
                    fake_items_with_details(),
                    fake_id(1),
                    true,
                    Panel::Closed,
                )),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::LogoTiny,
            ..fixture(
                "game-logo-tiny",
                game_frame(game_of(
                    fake_items_with_details(),
                    fake_id(1),
                    true,
                    Panel::Closed,
                )),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "game-minimal",
                {
                    let (items, app) = minimal_items();
                    game_frame(game_of(items, app, true, Panel::Closed))
                },
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loading,
            ..fixture(
                "game-loading",
                game_frame(game_of(
                    fake_items_with_details(),
                    fake_id(1),
                    false,
                    Panel::Closed,
                )),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "game-focus",
                game_frame(game_of(
                    fake_items_with_details(),
                    fake_id(1),
                    true,
                    Panel::Closed,
                )),
                Focused::Element(crate::elements::GAME_LAUNCH),
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "options-default",
                game_frame(game_of(
                    fake_items_with_details(),
                    fake_id(1),
                    true,
                    Panel::Open,
                )),
                // Where opening the panel puts focus: Play now.
                Focused::Element(crate::elements::GAME_OPTIONS_LAUNCH),
            )
        },
        // A narrow window (a browser's at a phone's width): the page's title and the panel's
        // columns under each other (#186). A name longer than the stage is wide, with no logo to
        // stand for it, wraps.
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "game-long-name-w420-h860",
                game_frame(game_of(long_named(), fake_id(1), true, Panel::Closed)),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "game-loaded-w420-h860",
                game_frame(game_of(
                    fake_items_with_details(),
                    fake_id(1),
                    true,
                    Panel::Closed,
                )),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "options-default-w420-h860",
                game_frame(game_of(
                    fake_items_with_details(),
                    fake_id(1),
                    true,
                    Panel::Open,
                )),
                Focused::Element(crate::elements::GAME_OPTIONS_LAUNCH),
            )
        },
        // Reduce Transparency: the panel's glass is its opaque surface over the stage.
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "options-solid",
                game_frame(game_of(
                    fake_items_with_details(),
                    fake_id(1),
                    true,
                    Panel::Open,
                )),
                Focused::Element(crate::elements::GAME_OPTIONS_LAUNCH),
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "options-cascade",
                game_frame(game_of(
                    fake_items_with_details(),
                    fake_id(1),
                    true,
                    Panel::Draft(crate::model::launch_options::Draft {
                        codec: crate::model::launch_options::DraftCodec::Hevc,
                        fps: 60,
                        height: 1440,
                        pyrowave: false,
                    }),
                )),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "options-ineligible",
                game_frame(game_of(
                    fake_items_with_details(),
                    fake_id(1),
                    true,
                    Panel::Draft(crate::model::launch_options::Draft {
                        codec: crate::model::launch_options::DraftCodec::H264,
                        fps: 60,
                        height: 1080,
                        pyrowave: false,
                    }),
                )),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "options-risky",
                game_frame(game_of(
                    fake_items_with_details(),
                    fake_id(1),
                    true,
                    Panel::Draft(crate::model::launch_options::Draft {
                        codec: crate::model::launch_options::DraftCodec::Auto,
                        fps: 120,
                        height: 1080,
                        pyrowave: false,
                    }),
                )),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "options-focus",
                game_frame(game_of(
                    fake_items_with_details(),
                    fake_id(1),
                    true,
                    Panel::Open,
                )),
                Focused::Element("game.options.res.720"),
            )
        },
        fixture(
            "session-connecting",
            session(PlaybackPhase::Connecting, None, None),
            Focused::Nothing,
        ),
        fixture(
            "session-problem",
            session(
                PlaybackPhase::Reconnecting,
                Some("The connection to the host dropped. Retrying."),
                Some("1920×1080 at 60 fps, 20000 kbps"),
            ),
            Focused::Nothing,
        ),
        fixture("session-captured", captured, Focused::Nothing),
        fixture(
            "hud-pill-bottom",
            hud_screen(hud_at(Level::Pill, None, Dock::Bottom), false),
            Focused::Nothing,
        ),
        fixture(
            "hud-pill-top",
            hud_screen(hud_at(Level::Pill, None, Dock::Top), false),
            Focused::Nothing,
        ),
        fixture(
            "hud-pill-left",
            hud_screen(hud_at(Level::Pill, None, Dock::Left), false),
            Focused::Nothing,
        ),
        fixture(
            "hud-pill-right",
            hud_screen(hud_at(Level::Pill, None, Dock::Right), false),
            Focused::Nothing,
        ),
        fixture(
            "hud-bar",
            hud_screen(hud_at(Level::Bar, None, Dock::Bottom), false),
            Focused::Element("hud.tab.games"),
        ),
        // The narrowest window (720 pt): the app's name and the codec chip go first, every
        // control stays on screen, the focus on the last of them (Close the menu, its name and
        // chord whole beside the bar).
        fixture(
            "hud-bar-w720",
            hud_screen(narrow(hud_at(Level::Bar, None, Dock::Bottom)), false),
            Focused::Element("hud.close"),
        ),
        fixture(
            "hud-shelf-stats-w720",
            hud_screen(
                narrow(hud_at(Level::Shelf, Some(HudTab::Stats), Dock::Bottom)),
                false,
            ),
            Focused::Element("hud.tab.stats"),
        ),
        // A refused change's notice stands beside the bar in place of the focused control's name.
        fixture(
            "hud-bar-notice",
            hud_screen(
                {
                    let mut hud = hud_at(Level::Bar, None, Dock::Bottom);
                    hud.notice =
                        Some("Couldn't save the menu layout. Kept the last one.".to_owned());
                    hud
                },
                false,
            ),
            Focused::Element("hud.tab.games"),
        ),
        fixture(
            "hud-bar-left",
            hud_screen(hud_at(Level::Bar, None, Dock::Left), false),
            Focused::Nothing,
        ),
        fixture(
            "hud-bar-focus-tab",
            hud_screen(hud_at(Level::Bar, None, Dock::Right), false),
            Focused::Element("hud.tab.stats"),
        ),
        // Switch game's covers, through the artwork the library draws (the first has none: its
        // placeholder and initials).
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "hud-shelf-games",
                hud_screen(
                    {
                        let mut hud = hud_at(Level::Shelf, Some(HudTab::Games), Dock::Bottom);
                        if let Some(first) = hud.games.get_mut(1) {
                            first.art = None;
                        }
                        hud
                    },
                    false,
                ),
                Focused::Nothing,
            )
        },
        // Switch game on a side dock: the row of covers in the stacked column scrolls across
        // inside it rather than widening the shelf.
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "hud-shelf-games-left",
                hud_screen(hud_at(Level::Shelf, Some(HudTab::Games), Dock::Left), false),
                Focused::Nothing,
            )
        },
        // The connection glyph at each level below excellent (`hud-pill-bottom`): bars and
        // colour, green, amber, red.
        fixture(
            "hud-signal-good",
            hud_screen(hud_signal(crate::model::hud::Signal::Good), false),
            Focused::Nothing,
        ),
        fixture(
            "hud-signal-fair",
            hud_screen(hud_signal(crate::model::hud::Signal::Fair), false),
            Focused::Nothing,
        ),
        fixture(
            "hud-signal-poor",
            hud_screen(hud_signal(crate::model::hud::Signal::Poor), false),
            Focused::Nothing,
        ),
        fixture(
            "hud-shelf-input",
            hud_screen(
                hud_at(Level::Shelf, Some(HudTab::Input), Dock::Bottom),
                false,
            ),
            Focused::Nothing,
        ),
        fixture(
            "hud-shelf-stats",
            hud_screen(
                hud_at(Level::Shelf, Some(HudTab::Stats), Dock::Bottom),
                false,
            ),
            Focused::Nothing,
        ),
        fixture(
            "hud-shelf-stats-detailed",
            hud_screen(
                {
                    let mut hud = hud_at(Level::Shelf, Some(HudTab::Stats), Dock::Bottom);
                    hud.stats_detailed = true;
                    hud
                },
                false,
            ),
            Focused::Nothing,
        ),
        // Detailed, Details open: the server's own lines under the translated ones.
        fixture(
            "hud-shelf-stats-details",
            hud_screen(
                {
                    let mut hud = hud_at(Level::Shelf, Some(HudTab::Stats), Dock::Bottom);
                    hud.stats_detailed = true;
                    hud.stats_details_open = true;
                    hud
                },
                false,
            ),
            Focused::Nothing,
        ),
        // A side dock: Simple stats in one column, the shelf as tall as its content.
        fixture(
            "hud-shelf-stats-right",
            hud_screen(
                hud_at(Level::Shelf, Some(HudTab::Stats), Dock::Right),
                false,
            ),
            Focused::Nothing,
        ),
        fixture(
            "hud-shelf-display",
            hud_screen(
                hud_at(Level::Shelf, Some(HudTab::Display), Dock::Bottom),
                false,
            ),
            Focused::Nothing,
        ),
        fixture(
            "hud-shelf-focus",
            hud_screen(
                hud_at(Level::Shelf, Some(HudTab::Display), Dock::Bottom),
                false,
            ),
            Focused::Element("hud.display.render.1600x900"),
        ),
        fixture(
            "hud-shelf-left",
            hud_screen(hud_at(Level::Shelf, Some(HudTab::Stats), Dock::Left), false),
            Focused::Nothing,
        ),
        // Input captured, past the release hint's 3 s: no title bar, nothing over the picture (§6).
        fixture(
            "hud-captured",
            hud_screen(hud_captured(), true),
            Focused::Nothing,
        ),
        fixture(
            "hud-shelf-input-focus",
            hud_screen(
                hud_at(Level::Shelf, Some(HudTab::Input), Dock::Bottom),
                false,
            ),
            Focused::Element("hud.input.capture"),
        ),
        fixture(
            "hud-alert",
            hud_screen(
                {
                    let mut hud = hud_at(Level::Pill, None, Dock::Bottom);
                    hud.alerts = hud_alerts();
                    hud
                },
                false,
            ),
            Focused::Nothing,
        ),
        fixture(
            "hud-alert-captured",
            hud_screen(
                {
                    let mut hud = hud_captured();
                    hud.alerts = hud_alerts();
                    hud
                },
                true,
            ),
            Focused::Nothing,
        ),
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "hud-swap",
                hud_screen(
                    {
                        let mut hud = hud_at(Level::Hidden, None, Dock::Bottom);
                        hud.swap = Some(crate::model::hud::SwapView {
                            app_id: fake_id(1),
                            name: "Rally Forever".to_owned(),
                            stage: quasar_client_core::session_view::switch::SwitchStage::Switching,
                            elapsed_ms: 600,
                        });
                        hud
                    },
                    false,
                ),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "hud-swap-booting",
                hud_screen(
                    {
                        let mut hud = hud_at(Level::Hidden, None, Dock::Bottom);
                        hud.swap = Some(crate::model::hud::SwapView {
                            app_id: fake_id(1),
                            name: "Rally Forever".to_owned(),
                            stage: quasar_client_core::session_view::switch::SwitchStage::Booting {
                                shader_percent: Some(42),
                            },
                            elapsed_ms: 9_000,
                        });
                        hud
                    },
                    false,
                ),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "hud-swap-failed",
                hud_screen(
                    {
                        let mut hud = hud_at(Level::Hidden, None, Dock::Bottom);
                        hud.swap = Some(crate::model::hud::SwapView {
                            app_id: fake_id(1),
                            name: "Rally Forever".to_owned(),
                            stage: quasar_client_core::session_view::switch::SwitchStage::Failed {
                                message: "the app crashed".to_owned(),
                            },
                            elapsed_ms: 9_000,
                        });
                        hud
                    },
                    false,
                ),
                Focused::Nothing,
            )
        },
        fixture(
            "hud-swap-now-playing",
            hud_screen(
                {
                    let mut hud = hud_captured();
                    hud.alerts = vec![crate::model::hud::switch_alert(
                        &quasar_client_core::session_view::switch::SwitchNote::NowPlaying {
                            name: "Rally Forever".to_owned(),
                        },
                    )];
                    hud
                },
                true,
            ),
            Focused::Nothing,
        ),
        loader_fixture("loader-step-1", Load::Step(0)),
        loader_fixture("loader-step-2", Load::Step(1)),
        loader_fixture("loader-step-3", Load::Step(2)),
        loader_fixture("loader-step-4", Load::Step(3)),
        loader_fixture("loader-shaders", Load::Shaders),
        loader_fixture("loader-stalled", Load::Stalled),
        loader_fixture("loader-stalled-details", Load::StalledDetails),
        loader_fixture("loader-capacity", Load::Capacity),
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "loader-failure",
                failure_card(false),
                Focused::Element(crate::elements::LOADER_FAILURE_RETRY),
            )
        },
        // The card's Details open: the code, the log tail, Copy details.
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "loader-failure-log",
                failure_card(true),
                Focused::Element(crate::elements::LOADER_FAILURE_COPY),
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "frame-toast",
                toast_frame(ToastCase::Error {
                    details_open: false,
                }),
                Focused::Element(crate::elements::TOAST_ACTION),
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "frame-toast-details",
                toast_frame(ToastCase::Error { details_open: true }),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "frame-toast-info",
                toast_frame(ToastCase::Info),
                Focused::Nothing,
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "frame-toast-quota",
                toast_frame(ToastCase::Quota),
                Focused::Nothing,
            )
        },
        // A launch asked for by a link, held until the library loads (#205).
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture("frame-toast-held", held_launch_frame(), Focused::Nothing)
        },
        // Council round 3: the saves host offline, a warning that stays.
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "frame-toast-warning",
                toast_frame(ToastCase::SavesOffline),
                Focused::Nothing,
            )
        },
        // U12: the chosen sound output went; the system default plays.
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture("frame-toast-audio", audio_toast_frame(), Focused::Nothing)
        },
        // U12: the microphone off (negotiated, never asked), on, and denied by macOS (the reason,
        // Open System Settings and the sound outputs in Controller & input).
        fixture(
            "hud-mic-off",
            hud_screen(
                with_mic(
                    hud_at(Level::Bar, None, Dock::Bottom),
                    crate::model::audio::MicState::Off,
                ),
                false,
            ),
            Focused::Element(crate::elements::HUD_MIC),
        ),
        fixture(
            "hud-mic-on",
            hud_screen(
                with_mic(
                    hud_at(Level::Bar, None, Dock::Bottom),
                    crate::model::audio::MicState::On,
                ),
                false,
            ),
            Focused::Nothing,
        ),
        fixture(
            "hud-mic-denied",
            hud_screen(
                with_mic(
                    hud_at(Level::Shelf, Some(HudTab::Input), Dock::Bottom),
                    crate::model::audio::MicState::Denied,
                ),
                false,
            ),
            Focused::Element(crate::elements::HUD_MIC_SETTINGS),
        ),
        // Another app has the sound (Android): the reason and the button come first in Controller &
        // input. And as wide as a phone held upright, where they must be in sight without a scroll
        // (#537): Android draws a phone at this layout, every token at its own size.
        fixture(
            "hud-sound-taken",
            hud_screen(sound_taken(Dock::Bottom, None), false),
            Focused::Element(crate::elements::HUD_SOUND_HERE),
        ),
        fixture(
            "hud-sound-taken-w411",
            hud_screen(sound_taken(Dock::Top, Some(411.0)), false),
            Focused::Element(crate::elements::HUD_SOUND_HERE),
        ),
    ]
    .into_iter()
    .chain(lifecycle_fixtures())
    .chain(account::account_fixtures())
    .chain(couch_fixtures())
    .collect()
}

/// The fixtures drawn again on another form (#13: the screens the owner's decisions touch, on
/// every form): (base fixture, the form suffixes it is drawn at). A suffix is `-pad`, `-phone`
/// or `-tv`, then optionally the window (`-wNNN`, `-hNNN`: see [`form`]). The screens are the
/// HUD (pill, bar, shelf), the loader and its failure cards, the library and the Account's
/// devices and sessions.
///
/// A phone is held landscape throughout (852 x 393 points, an iPhone 15). Every combination exists on every form (the TV has an Account page too).
const FORM_VARIANTS: &[(&str, &[&str])] = &[
    // The launch options are lowest on a phone held landscape (#252 review).
    ("options-default", &["-phone-w852-h393"]),
    // The last row focused, on the lowest phone: the list ends under it, and it stays in view.
    ("options-focus", &["-phone-w667-h375"]),
    ("hud-pill-bottom", SESSION_FORMS),
    ("hud-bar", SESSION_FORMS),
    ("hud-shelf-games", SESSION_FORMS),
    ("loader-step-2", SESSION_FORMS),
    ("loader-stalled", SESSION_FORMS),
    ("loader-failure", SESSION_FORMS),
    ("lifecycle-taken-over", SESSION_FORMS),
    ("lifecycle-host-lost", SESSION_FORMS),
    ("library-loaded", PAGE_FORMS),
    ("account-devices", PAGE_FORMS),
    ("account-sessions", PAGE_FORMS),
    ("account-signout-confirm", PAGE_FORMS),
];

/// Pad, a phone held landscape, TV.
const SESSION_FORMS: &[&str] = &["-pad", "-phone-w852-h393", "-tv"];
/// Pad, a phone held landscape (upright, the Account's sidebar leaves its page one column wide:
/// the touch forms are landscape, `screens::centered`), TV.
const PAGE_FORMS: &[&str] = &["-pad", "-phone-w852-h393", "-tv"];

/// `fixtures` and, after them, [`FORM_VARIANTS`]: each a copy of its base under a new name.
fn with_form_variants(mut fixtures: Vec<Fixture>) -> Vec<Fixture> {
    let mut variants = Vec::new();
    for (base, suffixes) in FORM_VARIANTS {
        let found = fixtures
            .iter()
            .find(|f| f.name == *base)
            .unwrap_or_else(|| panic!("no fixture {base} to draw on another form"));
        for suffix in *suffixes {
            let name: &'static str = Box::leak(format!("{base}{suffix}").into_boxed_str());
            // Account's rows and device names are the form's, so the page is built again for it.
            let screen = account::account_screen_on(base, form(name))
                .unwrap_or_else(|| found.screen.clone());
            variants.push(Fixture {
                name,
                screen,
                focused: found.focused,
                art: found.art,
            });
        }
    }
    fixtures.extend(variants);
    fixtures
}

/// The segment of `name` that follows its last `-` and starts with `mark` (`w`, `h`), as a
/// number.
fn size_suffix(name: &str, mark: char) -> Option<f32> {
    let (_, tail) = name.rsplit_once('-')?;
    tail.strip_prefix(mark)?.parse().ok()
}

/// A name without its `-hNNN` and then `-wNNN` window suffixes.
fn without_window(name: &str) -> &str {
    let mut name = name;
    for mark in ['h', 'w'] {
        if size_suffix(name, mark).is_some() {
            name = name.rsplit_once('-').map_or(name, |(head, _)| head);
        }
    }
    name
}

/// The window width a fixture is drawn at: its `-wNNN` suffix (`...-phone-w852-h393`).
pub fn window_width(name: &str) -> Option<f32> {
    size_suffix(without_height(name), 'w')
}

/// The window height a fixture is drawn at: its `-hNNN` suffix.
pub fn window_height(name: &str) -> Option<f32> {
    size_suffix(name, 'h')
}

fn without_height(name: &str) -> &str {
    if size_suffix(name, 'h').is_some() {
        name.rsplit_once('-').map_or(name, |(head, _)| head)
    } else {
        name
    }
}

/// The form a fixture is drawn in: Couch mode's `couch-*` and a `-tv` name the TV form, `-pad`
/// an iPad, `-phone` an iPhone (each before any window suffix), anything else the Mac.
pub fn form(name: &str) -> crate::device::Form {
    use crate::device::Form;
    if is_couch(name) {
        return Form::Tv;
    }
    let stem = without_window(name);
    if stem.ends_with("-tv") {
        Form::Tv
    } else if stem.ends_with("-pad") {
        Form::Pad
    } else if stem.ends_with("-phone") {
        Form::Phone
    } else {
        Form::Mac
    }
}

/// Whether the fixture is a form variant (`-pad`, `-phone`, `-tv`): dark only, not in the
/// committed light set.
pub fn is_form_variant(name: &str) -> bool {
    !is_couch(name) && form(name) != crate::device::Form::Mac
}

/// What the couch sign-in fixture's password holds (made up; drawn masked).
const COUCH_PASSWORD: &str = "couch1";

/// What the keyboard-over-palette fixture has typed into the palette's field.
const PALETTE_KEYBOARD_QUERY: &str = "ra";

/// The on-screen keyboard a fixture draws over its screen (`couch-sign-in-keyboard`, `sign-in-keyboard`): open on the
/// password, its text typed through the keyboard's own rules, the cursor moved to `g`.
/// `home-palette-keyboard`: open on the palette's field with its query typed.
pub fn keyboard(name: &str) -> Option<crate::model::keyboard::KeyboardView> {
    use crate::model::keyboard::{Field, Input, Keyboard};
    use crate::model::spatial::Direction;
    if name == "home-palette-keyboard" {
        let mut keyboard = Keyboard::open(
            Field {
                id: crate::elements::PALETTE_SEARCH.to_owned(),
                label: "Search".to_owned(),
                secure: false,
            },
            "",
        );
        for c in PALETTE_KEYBOARD_QUERY.chars() {
            keyboard.input(Input::Char(c));
        }
        return Some(keyboard.view());
    }
    if name != "couch-sign-in-keyboard" && name != "sign-in-keyboard" {
        return None;
    }
    let mut keyboard = Keyboard::open(
        Field {
            id: crate::elements::SIGN_IN_PASSWORD.to_owned(),
            label: "Password".to_owned(),
            secure: true,
        },
        "",
    );
    for c in COUCH_PASSWORD.chars() {
        keyboard.input(Input::Char(c));
    }
    for step in [Direction::Down, Direction::Right, Direction::Right] {
        keyboard.input(Input::Move(step));
    }
    for _ in 0..2 {
        keyboard.input(Input::Move(Direction::Right));
    }
    Some(keyboard.view())
}

/// Whether the fixture `name` is drawn in Couch mode: the TV form's layout fitted into the
/// window, dark in both passes (the TV form is dark only), with the TV's chrome.
/// Where a fixture's pointer rests, in window points (`snapshot.rs` moves it there before the
/// last draw): over the library's second tile, and over Home's first rail tile.
pub fn hover(name: &str) -> Option<(f32, f32)> {
    match name {
        "library-tile-hover" => Some((230.0, 300.0)),
        "home-tile-hover" => Some((100.0, 560.0)),
        _ => None,
    }
}

pub fn is_couch(name: &str) -> bool {
    name.starts_with("couch-")
}

/// Whether the fixture is drawn with the system's Reduce Transparency on (`-solid`): glass is
/// its opaque surface.
pub fn reduce_transparency(name: &str) -> bool {
    name.ends_with("-solid")
}

/// Couch mode (`model::couch`): Home, the library, a game page and the prompt Back at Home's
/// root opens, in the TV form's layout. The ring shows from the start (no pointer).
fn couch_fixtures() -> Vec<Fixture> {
    let home = || frame(Route::Home, Page::Home(fake_home()));
    vec![
        // The on-screen keyboard over the sign-in, on the password (masked, as the field is).
        fixture(
            "couch-sign-in-keyboard",
            Screen::SignIn(SignIn {
                server: SERVER.to_owned(),
                notice: None,
                email: "player@example.com".to_owned(),
                password: crate::screens::Masked::new(COUCH_PASSWORD),
                remember_password: false,
                signing_in: false,
                saved_elsewhere: false,
                not_remembered: false,
                problems: Vec::new(),
            }),
            Focused::Element(crate::elements::OSK_KEY),
        ),
        // The same on the desktop form: a controller pressed the password field (council round 1:
        // a pad types with the on-screen keyboard outside Couch mode too).
        fixture(
            "sign-in-keyboard",
            Screen::SignIn(SignIn {
                server: SERVER.to_owned(),
                notice: None,
                email: "player@example.com".to_owned(),
                password: crate::screens::Masked::new(COUCH_PASSWORD),
                remember_password: false,
                signing_in: false,
                saved_elsewhere: false,
                not_remembered: false,
                problems: Vec::new(),
            }),
            Focused::Element(crate::elements::OSK_KEY),
        ),
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "couch-home",
                home(),
                Focused::Element(crate::elements::HOME_HERO_LAUNCH),
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "couch-library",
                frame(Route::Library, library(fake_library())),
                Focused::Element("library.app.a0000000-0000-4000-8000-000000000004.open"),
            )
        },
        // Focus below the page's first row (a Highlights tile): the strip fades to the lit
        // destination's name.
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "couch-home-down",
                home(),
                Focused::Element("home.highlights.a0000000-0000-4000-8000-000000000004.open"),
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "couch-game",
                game_frame(game_of(
                    fake_items_with_details(),
                    fake_id(1),
                    true,
                    Panel::Closed,
                )),
                Focused::Element(crate::elements::GAME_LAUNCH),
            )
        },
        Fixture {
            art: FixtureArt::Loaded,
            ..fixture(
                "couch-leave",
                match home() {
                    Screen::Frame(mut framed) => {
                        framed.couch_leave = true;
                        Screen::Frame(framed)
                    }
                    other => other,
                },
                Focused::Element(crate::elements::COUCH_LEAVE),
            )
        },
    ]
}

// --- the session lifecycle (U9) --------------------------------------------------------------------

/// Each lifecycle state, with focus on the control it names (`model::lifecycle::State::focus`).
fn lifecycle_fixtures() -> Vec<Fixture> {
    use crate::elements;
    use crate::model::lifecycle::{self, EndSummary};
    use quasar_client_core::player::{PlayerProblem, ProblemKind, ServerFailure};
    let loaded = |fixture: Fixture| Fixture {
        art: FixtureArt::Loaded,
        ..fixture
    };
    // Home with a session of Rally Forever left running 24 minutes ago: the stage is it.
    let live_home = || {
        let highlights = fake_highlights();
        crate::model::home::home_page(&crate::model::home::HomeInput {
            library: &LibraryState::Ready {
                items: fake_items(),
                loaded_at_unix_ms: NOW_MS,
            },
            highlights: crate::model::home::Highlights::Ready(&highlights),
            history: &ready(fake_history()),
            layout: &quasar_client_core::player::HomeLayoutState::Unavailable,
            pending: &HashMap::new(),
            can_play: true,
            form: crate::device::Form::Mac,
            notice: None,
            now_ms: NOW_MS,
            live: Some(crate::model::home::LiveSession {
                session_id: Uuid::from_u128(0x5e55),
                app_id: fake_id(1),
                started_at_unix_ms: Some(NOW_MS - 24 * 60_000),
            }),
        })
    };
    let mut live_game = game_of(fake_items_with_details(), fake_id(1), true, Panel::Closed);
    live_game.play_label = lifecycle::CONTINUE_PLAYING.to_owned();
    let problem = |kind: ProblemKind, message: &str| PlayerProblem {
        retryable: !matches!(kind, ProblemKind::TakenOver),
        kind,
        message: message.to_owned(),
        session_id: None,
        retry_after_secs: None,
        min_client_version: None,
        latest_client_version: None,
        launch_failure: None,
        launch_refusal: None,
        server_failure: None,
        home_in_use_reason: None,
        cause: Default::default(),
    };
    let taken = crate::model::loader::failure_card(&problem(
        ProblemKind::TakenOver,
        "another client took over this session",
    ))
    .expect("a card");
    // What core makes of the offline reaper's row: `failed`, `state_detail: host_lost`, its
    // reason in `error_message`, no `failure_code` (control-plane `store.go` reap).
    let mut lost_problem = problem(
        ProblemKind::HostLost,
        "The host running this session stopped responding.",
    );
    lost_problem.server_failure = Some(Box::new(ServerFailure {
        state_detail: Some("host_lost".to_owned()),
        ..ServerFailure::default()
    }));
    let lost = crate::model::loader::failure_card(&lost_problem).expect("a card");
    let expired = lifecycle::rejoin_expired(Some(
        "the session can no longer be re-attached: the session has ended and can no longer be \
         reconnected"
            .to_owned(),
    ));
    let rejoining = |alive: bool| {
        let mut hud = hud_at(Level::Pill, None, Dock::Bottom);
        let (title, message, figure) = lifecycle::rejoin_alert(94_000, alive);
        hud.alerts = vec![crate::model::hud::Alert {
            kind: crate::model::hud::AlertKind::Network,
            tone: crate::model::hud::Tone::Warning,
            title,
            message,
            figure: Some(figure),
            dismissable: false,
        }];
        hud_screen(hud, false)
    };
    let summary = EndSummary {
        app_id: fake_id(1),
        app_name: "Rally Forever".to_owned(),
        play_ms: 47 * 60_000 + 12_000,
        fps_p50: Some(59.0),
        fps_p95: Some(60.0),
        presented_fps_p50: Some(59.0),
        presented_fps_p95: Some(60.0),
        presented_decoded_ratio: Some(1.0),
        latency_p50_ms: Some(11.0),
        latency_p95_ms: Some(19.0),
        end_reason: lifecycle::ENDED_BY_YOU.to_owned(),
        recommendation: lifecycle::recommendation(Some(59.0), Some(60)),
    };
    let summary_home = || match frame(Route::Home, Page::Home(fake_home())) {
        Screen::Frame(mut framed) => {
            framed.summary = Some(summary.clone());
            Screen::Frame(framed)
        }
        other => other,
    };
    vec![
        loaded(fixture(
            "home-continue-playing",
            frame(Route::Home, Page::Home(live_home())),
            Focused::Element(elements::HOME_HERO_LAUNCH),
        )),
        loaded(fixture(
            "game-continue-playing",
            game_frame(live_game),
            Focused::Element(elements::GAME_LAUNCH),
        )),
        loaded(fixture(
            "lifecycle-taken-over",
            card_screen(taken),
            Focused::Element(elements::LOADER_FAILURE_TAKE_BACK),
        )),
        loaded(fixture(
            "lifecycle-host-lost",
            card_screen(lost),
            Focused::Element(elements::LOADER_FAILURE_RETRY),
        )),
        loaded(fixture(
            "lifecycle-rejoin-expired",
            card_screen(expired),
            Focused::Element(elements::LOADER_FAILURE_RETRY),
        )),
        fixture("lifecycle-rejoining", rejoining(true), Focused::Nothing),
        fixture(
            "lifecycle-rejoining-dropped",
            rejoining(false),
            Focused::Nothing,
        ),
        loaded(fixture(
            "frame-summary",
            summary_home(),
            Focused::Element(elements::SUMMARY_DISMISS),
        )),
        loaded(fixture(
            "frame-summary-focus",
            summary_home(),
            Focused::Element(elements::HOME_HERO_LAUNCH),
        )),
    ]
}

/// A lifecycle card over Rally Forever's dimmed stage.
fn card_screen(failure: crate::model::loader::Failure) -> Screen {
    Screen::Session(Session {
        app_id: fake_id(1),
        app_name: "Rally Forever".to_owned(),
        phase: "failed".to_owned(),
        detail: failure.detail.clone(),
        stream: None,
        problem: Some(failure.message.clone()),
        captured: false,
        art: rally_art(),
        loader: None,
        failure: Some(crate::screens::FailurePanel {
            log_lines: failure.log_lines(),
            failure,
            details_open: false,
            copied: false,
        }),
        hud: None,
        cues: Default::default(),
        room: Default::default(),
        touch: None,
    })
}

/// The palette over the fake library for `query`, its first row selected.
fn palette_for(query: &str) -> crate::screens::Palette {
    let items = fake_items();
    let history = fake_history();
    let (titles, extras) =
        crate::model::titles_and_extras_of(&items, Some(&history), &HashMap::new());
    let mut index = 0;
    crate::screens::Palette {
        moves: 0,
        query: query.to_owned(),
        groups: crate::model::library::palette(
            query,
            &titles,
            extras.as_ref(),
            &crate::model::home::jump_back(&items, &history)
                .into_iter()
                .map(|(item, _)| item.id)
                .collect::<Vec<_>>(),
            NOW_MS,
        )
        .into_iter()
        .map(|group| crate::screens::PaletteGroup {
            title: group.title.to_owned(),
            items: group
                .items
                .into_iter()
                .map(|item| {
                    let app_id = match item.target {
                        crate::model::library::PaletteTarget::Game(id) => Some(id),
                        _ => None,
                    };
                    let row = crate::screens::PaletteRow {
                        label: item.label,
                        source: item.source,
                        meta: item.meta,
                        art: app_id
                            .and_then(|id| items.iter().find(|item| item.id == id))
                            .and_then(|item| {
                                quasar_client_core::artwork::tile_art(
                                    item.cover_url.as_deref(),
                                    item.hero_url.as_deref(),
                                )
                            }),
                        app_id,
                        selected: index == 0,
                    };
                    index += 1;
                    row
                })
                .collect(),
        })
        .collect(),
    }
}

// --- the launch loader (U7) ----------------------------------------------------------------------

/// What a loader fixture shows.
#[derive(Clone, Copy)]
enum Load {
    /// The rail with this many steps done (the step in flight is the next).
    Step(usize),
    /// The app booting, Steam's shaders at 42 %.
    Shaders,
    /// The socket open and no peer past the transport budget.
    Stalled,
    /// The same stall with its Details open.
    StalledDetails,
    /// A `capacity_exhausted` refusal, 3 s to the next attempt.
    Capacity,
}

/// The session screen for Rally Forever, its loader as `load` makes it, through the loader's own
/// rules on a fixed clock (`model::loader::Loader`).
fn loader_fixture(name: &'static str, load: Load) -> Fixture {
    use crate::model::loader::Loader;
    use quasar_client_core::launch_outcome::LaunchOutcomeKind;
    use quasar_client_core::player::{
        ActiveSession, LaunchProgress, LaunchWait, PlaybackPhase, ServerSessionState,
    };
    const T0: u64 = 1_000_000;
    let app = fake_id(1);
    let running = |signals: usize| LaunchProgress {
        signaling_open: signals > 0,
        peer_connected: signals > 1,
        first_frame: signals > 2,
        input_open: signals > 3,
        host_assigned: true,
        server_running: true,
        // Running and not booting: core has presented it (its first running read does).
        app_presented: true,
        ..LaunchProgress::default()
    };
    let (state, progress, at) = match load {
        Load::Step(0) => (ServerSessionState::Starting, LaunchProgress::default(), 900),
        // Past 5 s: the elapsed time shows.
        Load::Step(3) => (ServerSessionState::Running, running(3), 6_400),
        Load::Step(done) => (ServerSessionState::Running, running(done), 1_800),
        Load::Shaders => (
            ServerSessionState::Running,
            LaunchProgress {
                app_booting: true,
                app_presented: false,
                shader_percent: Some(42),
                ..running(4)
            },
            9_000,
        ),
        Load::Stalled | Load::StalledDetails => (ServerSessionState::Running, running(1), 12_500),
        Load::Capacity => (
            ServerSessionState::Pending,
            LaunchProgress {
                retry: Some(LaunchWait {
                    kind: LaunchOutcomeKind::CapacityExhausted,
                    delay_ms: 3_000,
                    due_at_ms: 4_000,
                    remaining_ms: 3_000,
                    attempt: 1,
                }),
                ..LaunchProgress::default()
            },
            0,
        ),
    };
    let session = ActiveSession {
        id: Some(Uuid::from_u128(0x5e55)),
        app_id: app,
        phase: PlaybackPhase::Starting,
        server_state: Some(state),
        stream: None,
        state_detail: None,
        reconnect_attempt: 0,
        next_attempt_at_ms: None,
        recovery: Default::default(),
        microphone: false,
        stream_health: Default::default(),
        background_media_active: false,
        audio_output: None,
        microphone_available: true,
        progress,
        decoded_codec: None,
        transport_fallback: None,
        swap_target: None,
        started_at_unix_ms: None,
    };
    let mut loader = Loader::new(T0, 7);
    // The transport clock starts at the first observation of a running session.
    loader.observe(&session, "Rally Forever", T0);
    let mut view = loader.observe(&session, "Rally Forever", T0 + at);
    if matches!(load, Load::StalledDetails) {
        loader.toggle_details();
        view = loader.observe(&session, "Rally Forever", T0 + at);
    }
    Fixture {
        art: FixtureArt::Loaded,
        ..fixture(
            name,
            Screen::Session(Session {
                app_id: app,
                app_name: "Rally Forever".to_owned(),
                phase: PlaybackPhase::Starting.name().to_owned(),
                detail: None,
                stream: None,
                problem: None,
                captured: false,
                art: rally_art(),
                loader: Some(view),
                failure: None,
                hud: None,
                cues: Default::default(),
                room: Default::default(),
                touch: None,
            }),
            Focused::Nothing,
        )
    }
}

/// The bar at `signal`.
fn hud_signal(signal: crate::model::hud::Signal) -> crate::model::hud::HudView {
    let mut hud = hud_at(Level::Bar, None, Dock::Bottom);
    hud.signal = signal;
    hud
}

/// 44 seconds of the fake engine's figures (its 12 s wave), for the stat cards' sparklines.
fn fake_stats_history() -> crate::model::hud::StatsHistory {
    use crate::model::hud::{Readout, StatsHistory, SERIES_LEN};
    let mut history = StatsHistory::default();
    for second in 0..SERIES_LEN as u64 {
        let phase = (second % 12) as f64;
        let wave = if phase < 6.0 { phase } else { 12.0 - phase } / 6.0;
        history.observe(
            second * 1_000,
            &Readout {
                fps: Some(if second == 30 { 57.0 } else { 60.0 }),
                latency_ms: Some(8.0 + 6.0 * wave),
                bitrate_mbps: Some(18.0 + 6.0 * wave),
                jitter_ms: Some(6.0 + 4.0 * wave),
                ..Readout::default()
            },
        );
    }
    history
}

/// The room a HUD screen's picture makes (`model::room`), at rest, with the open shelf `shelf`
/// points deep (its token depth when `None`).
fn hud_room(
    hud: &crate::model::hud::HudView,
    captured: bool,
    shelf: Option<f64>,
) -> crate::screens::SessionRoom {
    // The snapshot window's session region (`WINDOW_W` by `WINDOW_H`, less the title bar
    // over a released picture): the HUD's share is of it, as in the app.
    let region = crate::model::Rect {
        x: 0.0,
        y: 0.0,
        width: f64::from(WINDOW_W),
        height: f64::from(WINDOW_H),
    };
    let dock = hud.prefs.dock;
    let extent = Some(crate::model::room::extent(region, dock));
    crate::screens::SessionRoom {
        frame: crate::model::room::RoomFrame::at_rest(if hud.swap.is_some() {
            crate::model::room::Insets::ZERO
        } else {
            crate::model::room::hud_insets_fit(hud.level, dock, extent, shelf)
        }),
        // Captured, the picture fills the region (a frame the window's aspect): the capture must
        // be one colour (`snapshot::ZERO_CHROME`).
        stream: (!captured).then_some((1920, 1080)),
        hud_depth: crate::model::room::hud_depth_fit(hud.level, dock, extent, shelf),
        // A desktop window: the HUD laid in the whole region, across its whole width.
        hud_edge: 0.0,
        hud_span: None,
    }
}

/// `screen` with its open shelf `depth` points deep, as the app fits it to the content the view
/// measured (the snapshot renderer draws a shelf screen once to measure it, then again fitted).
pub fn fit_shelf(screen: &mut Screen, depth: f64) {
    if let Screen::Session(session) = screen {
        if let Some(hud) = &session.hud {
            session.room = hud_room(hud, session.captured, Some(depth));
        }
    }
}

/// The HUD's fixtures: the fake server's library and numbers over a session of its first app.
/// `view` in the narrowest window (720 pt), as the model would say it.
fn narrow(mut view: crate::model::hud::HudView) -> crate::model::hud::HudView {
    view.region_w = Some(720.0);
    view
}

/// Controller & input while another app has the sound, in a region `width` points wide. The controls
/// are Android's: no microphone there yet, so none here either.
fn sound_taken(dock: Dock, width: Option<f64>) -> crate::model::hud::HudView {
    crate::model::hud::HudView {
        sound_elsewhere: true,
        controls: crate::model::hud::HudControls::of(crate::device::Form::Phone, false),
        region_w: width,
        ..hud_at(Level::Shelf, Some(HudTab::Input), dock)
    }
}

fn hud_at(level: Level, tab: Option<HudTab>, dock: Dock) -> crate::model::hud::HudView {
    use crate::model::hud::{self, GameRow, HudPrefs, Readout, StatRow, VerdictLine};
    let mut view = crate::model::fixture::hud_view();
    view.level = level;
    view.tab = tab;
    view.prefs = HudPrefs {
        dock,
        ..HudPrefs::default()
    };
    view.games = fake_items()
        .into_iter()
        .take(8)
        .enumerate()
        .map(|(index, item)| GameRow {
            app_id: item.id,
            art: quasar_client_core::artwork::tile_art(
                item.cover_url.as_deref(),
                item.hero_url.as_deref(),
            ),
            name: item.name,
            current: index == 0,
        })
        .collect();
    // The bar names the app the games shelf marks Playing, as the model does: both from the
    // session's app (council round 2 found them disagreeing here).
    if let Some(playing) = view.games.iter().find(|game| game.current) {
        view.title = playing.name.clone();
    }
    let readout = Readout {
        fps: Some(59.8),
        latency_ms: Some(11.0),
        bitrate_mbps: Some(20.0),
        decode_ms: Some(2.6),
        packets_lost: Some(0),
        jitter_ms: Some(8.0),
        codec: Some("HEVC"),
        width: Some(1920),
        height: Some(1080),
        stream_fps: Some(60),
        frames_dropped: Some(3),
        freezes: Some(0),
        present_sigma_ms: Some(1.4),
        glass_to_glass_ms: Some(38.0),
        presented_fps: Some(59.9),
        presented_decoded_ratio: Some(59.9 / 59.8),
        target_bitrate_mbps: Some(25.0),
        packets_lost_per_s: Some(0.0),
        frames_dropped_per_s: Some(0.0),
        freezes_per_s: Some(0.0),
        media_up: true,
        delivered: true,
        presented: true,
    };
    view.codec = readout.codec;
    view.signal = hud::signal(&readout);
    view.figures = hud::figures(&readout);
    view.cards = hud::stat_cards(&readout, &fake_stats_history());
    view.rows = hud::stat_rows(&readout);
    view.connection = quasar_client_core::session_view::connection::lines(
        &quasar_client_core::relay::ConnectionDetails {
            path: Some(quasar_client_core::relay::IcePath::Relay(None)),
            relays: quasar_client_core::relay::RelaySummary {
                udp: 1,
                tcp: 1,
                ..Default::default()
            },
            failed: false,
        },
    );
    view.verdict = Some(VerdictLine {
        word: "Healthy".to_owned(),
        plain: "Smooth".to_owned(),
        simple: hud::simple_verdict("Smooth", &readout),
        reason: "Every check holds over the last five minutes.".to_owned(),
        likely: false,
        rows: vec![StatRow {
            label: "Frame pacing jitter".to_owned(),
            value: "1.4 < 4 ms".to_owned(),
            warn: false,
        }],
        raw: vec![StatRow {
            label: "present_sigma · p95".to_owned(),
            value: "1.4 < 4 · n=17940".to_owned(),
            warn: false,
        }],
    });
    let choice = |id: String, label: String, selected: bool| hud::Choice {
        id,
        label,
        selected,
        enabled: true,
    };
    view.stream_choices = [(1920, 1080), (1600, 900), (1280, 720)]
        .into_iter()
        .map(|(w, h)| {
            choice(
                crate::elements::hud_stream(w, h),
                format!("{w}×{h}"),
                w == 1920,
            )
        })
        .collect();
    view.render_choices = hud::render_options(1920, 1080)
        .into_iter()
        .enumerate()
        .map(|(index, (w, h))| {
            let label = if index == 0 {
                format!("Match stream ({w}×{h})")
            } else {
                format!("{w}×{h}")
            };
            choice(crate::elements::hud_render(w, h), label, index == 0)
        })
        .collect();
    view.scale_choices = hud::scale_options(None)
        .into_iter()
        .map(|scale| {
            let percent = hud::scale_percent(scale);
            choice(
                crate::elements::hud_scale(percent),
                format!("{percent}%"),
                percent == 100,
            )
        })
        .collect();
    // The host's ladder owns the size: the stream is at its launch size for now.
    view.display_notes = hud::display_notes((1920, 1080), 3, true, true);
    view
}

/// The HUD while input is captured: nothing of it drawn.
fn hud_captured() -> crate::model::hud::HudView {
    let mut hud = hud_at(Level::Hidden, None, Dock::Bottom);
    hud.captured = true;
    hud
}

/// A network warning and a decode warning, as `hud::alerts` words them.
fn hud_alerts() -> Vec<crate::model::hud::Alert> {
    use crate::model::hud::{Alert, AlertKind, Tone};
    vec![Alert {
        kind: AlertKind::Network,
        tone: Tone::Warning,
        title: "Reduced stream quality".to_owned(),
        message: "Your network is struggling; packets are being lost.".to_owned(),
        figure: None,
        dismissable: false,
    }]
}

/// A playing session with `hud` at its dock and the picture (a fake 1920×1080 frame) fitted into
/// the room it leaves, at rest (`model::room`).
fn hud_screen(hud: crate::model::hud::HudView, captured: bool) -> Screen {
    let room = hud_room(&hud, captured, None);
    Screen::Session(Session {
        app_id: fake_id(1),
        art: rally_art(),
        loader: None,
        failure: None,
        app_name: hud.title.clone(),
        phase: PlaybackPhase::Playing.name().to_owned(),
        detail: None,
        stream: Some("1920×1080 at 60 fps, 20000 kbps".to_owned()),
        problem: None,
        captured,
        hud: Some(hud),
        cues: crate::screens::SessionCues {
            bar_hidden: captured,
            ..Default::default()
        },
        room,
        touch: None,
    })
}

/// Rally Forever's hero art, as the session screen carries it.
fn rally_art() -> Option<quasar_client_core::artwork::ArtAsset> {
    fake_items()
        .into_iter()
        .find(|item| item.id == fake_id(1))
        .and_then(|item| {
            quasar_client_core::artwork::hero_art(
                item.cover_url.as_deref(),
                item.hero_url.as_deref(),
            )
        })
}

/// The failure card a boot that never presented holds, with the app's log tail (fake-quasar's),
/// collapsed or shown.
fn failure_card(expanded: bool) -> Screen {
    use quasar_client_core::player::{PlayerProblem, ProblemKind, ServerFailure};
    let problem = PlayerProblem {
        kind: ProblemKind::Control,
        message: "The app produced no video within the boot time limit. Nothing is running, so \
                  it is safe to launch again."
            .to_owned(),
        retryable: true,
        session_id: None,
        retry_after_secs: None,
        min_client_version: None,
        latest_client_version: None,
        launch_failure: None,
        launch_refusal: None,
        server_failure: Some(Box::new(ServerFailure {
            failure_code: Some("app_never_presented".to_owned()),
            app_log_tail: Some(
                [
                    "steam: launching app 0000000",
                    "proton: wine prefix ready",
                    "game: loading config",
                    "game: renderer vulkan",
                    "game: device lost (VK_ERROR_DEVICE_LOST)",
                    "game: writing crash dump",
                    "game: crash dump written",
                    "proton: process exited with code 1",
                    "steam: app exited",
                    "agent: container stopped",
                ]
                .join("\n"),
            ),
            state_detail: Some("app_never_presented".to_owned()),
        })),
        home_in_use_reason: None,
        cause: Default::default(),
    };
    let failure = crate::model::loader::failure_card(&problem).expect("a card");
    Screen::Session(Session {
        app_id: fake_id(1),
        app_name: "Rally Forever".to_owned(),
        phase: "failed".to_owned(),
        detail: failure.detail.clone(),
        stream: None,
        problem: Some(failure.message.clone()),
        captured: false,
        art: rally_art(),
        loader: None,
        failure: Some(crate::screens::FailurePanel {
            log_lines: failure.log_lines(),
            failure,
            details_open: expanded,
            // Copy details pressed a moment ago, while the Details are open.
            copied: expanded,
        }),
        hud: None,
        cues: Default::default(),
        room: Default::default(),
        touch: None,
    })
}

/// What a toast fixture shows.
#[derive(Clone, Copy)]
enum ToastCase {
    /// `no_host_available` with the server's words: an error with Try again and Details.
    Error { details_open: bool },
    /// `host_not_ready`: info with Try again, no timer.
    Info,
    /// `session_quota_exceeded`: Go to your session, the server's words under Details.
    Quota,
    /// `home_host_unavailable`: a warning with Details that stays until dismissed.
    SavesOffline,
}

/// `view`'s microphone in `state`, with the fake's sound outputs (System default selected) in
/// Controller & input (U12).
fn with_mic(
    mut view: crate::model::hud::HudView,
    state: crate::model::audio::MicState,
) -> crate::model::hud::HudView {
    use crate::model::audio;
    view.mic = crate::model::hud::Mic::of(state, crate::device::Form::Mac);
    view.outputs = audio::output_rows(None, &audio::fake_devices())
        .into_iter()
        .map(|row| crate::model::hud::Choice {
            id: crate::elements::hud_output(row.uid.as_deref()),
            label: audio::short_label(&row),
            selected: row.selected,
            enabled: true,
        })
        .collect();
    view
}

/// The library with the sound output's toast over it: Fake Headphones went (U12).
fn audio_toast_frame() -> Screen {
    use crate::model::audio;
    use crate::model::loader::{Toast, ToastVariant};
    let Screen::Frame(mut frame) = frame(Route::Library, library(fake_library())) else {
        unreachable!("a frame");
    };
    frame.toast = Some(crate::screens::ToastPanel {
        toast: Toast {
            variant: ToastVariant::Info,
            title: audio::gone_toast_title("Fake Headphones"),
            body: audio::GONE_TOAST_BODY.to_owned(),
            action: None,
            detail: None,
        },
        details_open: false,
        held_launch: false,
    });
    Screen::Frame(frame)
}

/// The library with the notice of a held launch over it (`model::outside`).
fn held_launch_frame() -> Screen {
    use crate::model::loader::{Toast, ToastVariant};
    let Screen::Frame(mut frame) = frame(Route::Library, library(fake_library())) else {
        unreachable!("a frame");
    };
    frame.toast = Some(crate::screens::ToastPanel {
        toast: Toast {
            variant: ToastVariant::Info,
            title: "Starting Rally Forever when your library loads".to_owned(),
            body: "A link or another launcher asked for it.".to_owned(),
            action: None,
            detail: None,
        },
        details_open: false,
        held_launch: true,
    });
    Screen::Frame(frame)
}

/// The library with a refused launch's toast over it, through the model's own wording
/// (`model::loader::launch_toast`).
fn toast_frame(case: ToastCase) -> Screen {
    use quasar_client_core::launch_outcome::LaunchOutcomeKind;
    use quasar_client_core::player::{PlayerProblem, ProblemKind};
    let Screen::Frame(mut frame) = frame(Route::Library, library(fake_library())) else {
        unreachable!("a frame");
    };
    let (refusal, message, details_open) = match case {
        ToastCase::Error { details_open } => (
            LaunchOutcomeKind::NoHostAvailable,
            "no_host_available: every host is busy (0 of 2 free)",
            details_open,
        ),
        ToastCase::Info => (LaunchOutcomeKind::HostNotReady, "", false),
        ToastCase::Quota => (
            LaunchOutcomeKind::SessionQuotaExceeded,
            "session_quota_exceeded: 1 of 1 sessions in use",
            true,
        ),
        ToastCase::SavesOffline => (
            LaunchOutcomeKind::HomeHostUnavailable,
            "home_host_unavailable: host-2 holds this home and is offline",
            false,
        ),
    };
    let problem = PlayerProblem {
        kind: ProblemKind::NoHost,
        message: message.to_owned(),
        retryable: true,
        session_id: None,
        retry_after_secs: None,
        min_client_version: None,
        latest_client_version: None,
        launch_failure: None,
        launch_refusal: Some(refusal),
        server_failure: None,
        home_in_use_reason: None,
        cause: Default::default(),
    };
    frame.toast = Some(crate::screens::ToastPanel {
        toast: crate::model::loader::launch_toast(&problem, "Rally Forever"),
        details_open,
        held_launch: false,
    });
    Screen::Frame(frame)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PR #387 review: the library's subject (whose art lights the ring) is the focused tile when
    /// it has art, else the first tile with art; a focus elsewhere (a chip) falls back too.
    #[test]
    fn the_library_subject_is_the_focused_tile_else_the_first_with_art() {
        let screen = frame(Route::Library, library(fake_library()));
        let items = &screen.library().expect("the library").items;
        let first_with_art = items.iter().find(|item| item.art.is_some()).unwrap().id;
        let other = items
            .iter()
            .filter(|item| item.art.is_some())
            .nth(1)
            .unwrap()
            .id;
        let focused = format!("library.app.{other}.open");
        assert_eq!(
            screen.library_subject(Some(&focused)).map(|item| item.id),
            Some(other)
        );
        assert_eq!(
            screen
                .library_subject(Some("library.kind.all"))
                .map(|item| item.id),
            Some(first_with_art)
        );
        assert_eq!(
            screen.library_subject(None).map(|item| item.id),
            Some(first_with_art)
        );
    }
}
