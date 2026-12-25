//! Home (U3): the landing page after sign-in. The Quasar web client's `/app` page
//! (`AppHomeNext`, `homeData.ts`, `home/FeaturedRail.tsx`, `home/Shelves.tsx`) as rules here and
//! drawing in the view (`home_view.rs`).
//!
//! What the web client does, and what this keeps:
//!
//! - **Highlights** are `GET /v1/me/highlights`, ranked and labelled by the server. They are shown
//!   in the order given, never sorted, padded or cut ([`rail_cards`], `buildRailCards`); a highlight
//!   for an app the library does not hold is skipped; a reason this build does not know keeps a
//!   neutral kicker. The rail earns its space when the library is larger than the rail, a card
//!   is a live session ([`show_rail`]), or hiding it would leave a highlighted title off both the
//!   stage and every other drawn rail. A failed fetch is no rail, silently.
//! - **Jump back in** is the play history: the library's titles that have one, most recently played
//!   first, ten at most, each with when it was played and for how long ([`jump_back`]). Hidden when
//!   empty, and when the history failed.
//! - **Favourites** are the library's favourites by name, with their count ([`favourites`]);
//!   hidden when there are none. A heart toggled in the library shows here at once (the library's
//!   optimistic state, `model::browse`).
//! - Nothing of the hero, the rail or the shelves shows over a catalogue that failed or is empty
//!   (the web client's `showHero`); the page says why instead.
//!
//! Where this differs, on purpose: the web hero is the words "Game on" beside the rail. Here the
//! hero is the server's first highlight drawn large (its wide hero art, its logo or else its name,
//! the card's kicker and action, Play), which is the rail's own first card and keeps the server's
//! ranking; with no highlight it is the web client's words. The web page also has the whole
//! library's grid under the shelves; here that is the Library page, one press away.
//!
//! The page is refetched when Home is entered (the highlights and the play history), at most once
//! every [`REFRESH_MIN_MS`]; the last highlights stay on screen while a refetch is out.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use quasar_client_core::artwork::{hero_art, logo_art, tile_art};
use quasar_client_core::player::{
    AccountAction, AccountResource, AccountStatus, HighlightItem, HighlightReason, HighlightsState,
    HomeLayoutState, HomeSectionKind, LibraryItem, LibraryItemKind, LibraryState, PlayHistoryEntry,
    PlayerAction, PlayerState,
};
use uuid::Uuid;

use super::library::{hours_label, name_cmp, relative_day, PendingFavourite};
use super::nav::Route;
use super::AppModel;
use crate::screens::{Featured, HeroPanel, Home, HomeTile, Rail, RailKind};

/// Jump back in holds this many titles at most (`JUMP_BACK_SIZE`).
pub const JUMP_BACK_SIZE: usize = 10;

/// Entering Home refetches its data at most this often.
pub const REFRESH_MIN_MS: i64 = 10_000;

// --- the rail's cards ------------------------------------------------------------------------

/// A kicker's colour, and with it the pulsing dot: `Live` is the only one that carries one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum Tone {
    Live,
    Accent,
    Info,
    Neutral,
}

/// The small coloured line above a card's action ("Most played this week").
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Kicker {
    pub tone: Tone,
    pub text: String,
}

/// One highlight as the page shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RailCard {
    pub app_id: Uuid,
    /// The server's reason, verbatim (an unknown one included).
    pub reason: String,
    pub kicker: Kicker,
    /// What pressing it does, or why it is here ("41 h on your server").
    pub action: String,
    /// A live card's session (its Play resumes).
    pub session_id: Option<Uuid>,
}

/// The reason as the wire spells it.
fn reason_name(reason: &HighlightReason) -> String {
    match reason {
        HighlightReason::Live => "live".into(),
        HighlightReason::MostPlayed => "most_played".into(),
        HighlightReason::Resume => "resume".into(),
        HighlightReason::RecentlyAdded => "recently_added".into(),
        HighlightReason::Unknown(other) => other.clone(),
    }
}

/// A highlight's kicker on its rail tile: the stage's words cut to what fits a 160 pt tile on
/// one line ("Most played this week" is "Most played"), so the eyebrow is never ellipsised. The
/// stage keeps the full kicker.
pub fn tile_kicker(card: &RailCard) -> Kicker {
    let text = match card.reason.as_str() {
        "live" if card.kicker.text == "Running" => "Running",
        "live" => "Live",
        "most_played" => "Most played",
        "resume" => "Continue",
        "recently_added" => "New",
        _ => "In library",
    };
    Kicker {
        tone: card.kicker.tone,
        text: text.to_owned(),
    }
}

/// "45 min", "1 h", "11.5 h" (`formatPlaySeconds`).
pub fn format_play_seconds(seconds: i64) -> String {
    let minutes = seconds as f64 / 60.0;
    if minutes < 60.0 {
        return format!("{} min", (minutes.round() as i64).max(0));
    }
    let rounded = (minutes / 60.0 * 10.0).round() / 10.0;
    if rounded.fract() == 0.0 {
        format!("{rounded:.0} h")
    } else {
        format!("{rounded:.1} h")
    }
}

/// "1 minute", "24 minutes", "2h 5m" (`formatElapsedMinutes`).
pub fn format_elapsed_minutes(started_ms: i64, now_ms: i64) -> String {
    let total = ((now_ms - started_ms) / 60_000).max(0);
    let (hours, minutes) = (total / 60, total % 60);
    match (hours, minutes) {
        (0, 1) => "1 minute".into(),
        (0, m) => format!("{m} minutes"),
        (h, m) => format!("{h}h {m}m"),
    }
}

/// "just now", "5 minutes ago", "1 hour ago", "3 days ago" (`formatRelativeTime`).
pub fn format_relative_time(at_ms: i64, now_ms: i64) -> String {
    let seconds = ((now_ms - at_ms) / 1000).max(0);
    if seconds < 60 {
        return "just now".into();
    }
    let plural = |n: i64, unit: &str| {
        if n == 1 {
            format!("1 {unit} ago")
        } else {
            format!("{n} {unit}s ago")
        }
    };
    let minutes = seconds / 60;
    if minutes < 60 {
        return plural(minutes, "minute");
    }
    let hours = minutes / 60;
    if hours < 24 {
        return plural(hours, "hour");
    }
    plural(hours / 24, "day")
}

/// The server's highlights as cards, in the server's order (`buildRailCards`). A highlight for an
/// app the library does not hold is skipped; a live desktop reads "Running / Jump to your desktop";
/// a reason this build does not know keeps a neutral kicker rather than being dropped.
pub fn rail_cards(
    highlights: &[HighlightItem],
    library: &HashMap<Uuid, &LibraryItem>,
    now_ms: i64,
) -> Vec<RailCard> {
    let mut cards = Vec::new();
    for highlight in highlights {
        let Some(item) = library.get(&highlight.app_id) else {
            continue;
        };
        let card = |tone, kicker: String, action: String| RailCard {
            app_id: highlight.app_id,
            reason: reason_name(&highlight.reason),
            kicker: Kicker { tone, text: kicker },
            action,
            session_id: None,
        };
        cards.push(match &highlight.reason {
            HighlightReason::Live => {
                let mut live = if item.kind == LibraryItemKind::Desktop {
                    card(Tone::Live, "Running".into(), "Jump to your desktop".into())
                } else {
                    let kicker = match highlight.session_started_at_unix_ms {
                        Some(at) => {
                            format!("Session live · {}", format_elapsed_minutes(at, now_ms))
                        }
                        None => "Session live".into(),
                    };
                    card(Tone::Live, kicker, "Resume".into())
                };
                live.session_id = highlight.session_id;
                live
            }
            HighlightReason::MostPlayed => card(
                Tone::Accent,
                "Most played this week".into(),
                if highlight.play_seconds > 0 {
                    format!(
                        "{} on your server",
                        format_play_seconds(highlight.play_seconds)
                    )
                } else {
                    "Ready to play".into()
                },
            ),
            HighlightReason::Resume => card(
                Tone::Accent,
                "Pick up where you left off".into(),
                highlight.last_played_at_unix_ms.map_or_else(
                    || "Ready to play".into(),
                    |at| format!("Last played {}", format_relative_time(at, now_ms)),
                ),
            ),
            HighlightReason::RecentlyAdded => {
                card(Tone::Info, "Newly added".into(), "Ready to play".into())
            }
            HighlightReason::Unknown(_) => card(
                Tone::Neutral,
                "In your library".into(),
                "Ready when you are".into(),
            ),
        });
    }
    cards
}

/// Whether the rail earns its space unconditionally: the library is larger than the rail (else
/// every card repeats a title already a press away), or a card is a live session (its one-press
/// resume). When this returns `false` on a leading Highlights rail, [`home_page`] still draws the
/// rail if hiding it would leave any highlighted title off both the stage and every other drawn
/// rail.
pub fn show_rail(cards: &[RailCard], apps: usize) -> bool {
    !cards.is_empty() && (apps > cards.len() || cards.iter().any(|card| card.session_id.is_some()))
}

/// Jump back in: the library's titles (in library order) that have a play history, most recently
/// played first, [`JUMP_BACK_SIZE`] at most.
pub fn jump_back<'a>(
    items: &'a [LibraryItem],
    history: &[PlayHistoryEntry],
) -> Vec<(&'a LibraryItem, PlayHistoryEntry)> {
    let played: HashMap<Uuid, &PlayHistoryEntry> =
        history.iter().map(|entry| (entry.app_id, entry)).collect();
    let mut out: Vec<(&LibraryItem, PlayHistoryEntry)> = items
        .iter()
        .filter_map(|item| played.get(&item.id).map(|entry| (item, (*entry).clone())))
        .collect();
    // Stable: titles played at the same moment keep the library's order.
    out.sort_by_key(|(_, play)| std::cmp::Reverse(play.last_played_at_unix_ms));
    out.truncate(JUMP_BACK_SIZE);
    out
}

/// Favourites: the titles whose heart is on (as the person sees it, an optimistic toggle
/// included), by name.
pub fn favourites<'a>(
    items: &'a [LibraryItem],
    pending: &HashMap<Uuid, PendingFavourite>,
) -> Vec<&'a LibraryItem> {
    let mut out: Vec<&LibraryItem> = items
        .iter()
        .filter(|item| shown_favourite(item, pending))
        .collect();
    out.sort_by(|a, b| name_cmp(&a.name, &b.name));
    out
}

fn shown_favourite(item: &LibraryItem, pending: &HashMap<Uuid, PendingFavourite>) -> bool {
    pending
        .get(&item.id)
        .map_or(item.favourite, |pending| pending.shown)
}

// --- the page ----------------------------------------------------------------------------------

/// The highlights as the page has them.
#[derive(Debug, Clone, Copy)]
pub enum Highlights<'a> {
    /// Not answered yet (and nothing from an earlier fetch to show meanwhile).
    Loading,
    Ready(&'a [HighlightItem]),
    /// The fetch failed: no rail (the web client's `setHighlights([])`).
    Failed,
}

/// What Home is drawn from.
pub struct HomeInput<'a> {
    pub library: &'a LibraryState,
    pub highlights: Highlights<'a>,
    pub history: &'a AccountResource<Vec<PlayHistoryEntry>>,
    /// Server-owned Home layout (`GET /v1/me/home`, amendment 101). `Unavailable` (404), `Failed`
    /// and `Unloaded` render the built-in Home layout.
    pub layout: &'a HomeLayoutState,
    pub pending: &'a HashMap<Uuid, PendingFavourite>,
    /// core's `can_start_sessions`: without it there is no Play, and one notice says why.
    pub can_play: bool,
    pub form: crate::device::Form,
    /// A favourite the server did not take (the library's notice).
    pub notice: Option<String>,
    pub now_ms: i64,
    /// A live session of this account to continue (U9): the stage features it.
    pub live: Option<LiveSession>,
}

/// A session of this account still live on the server (`GET /v1/sessions`), that Home's stage
/// offers to continue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveSession {
    pub session_id: Uuid,
    pub app_id: Uuid,
    pub started_at_unix_ms: Option<i64>,
}

/// The stage for a live session: its art, "Session live · 24 minutes", Continue playing.
fn live_featured(live: &LiveSession, item: &LibraryItem, now_ms: i64) -> Featured {
    let kicker = match live.started_at_unix_ms {
        Some(at) => format!("Session live · {}", format_elapsed_minutes(at, now_ms)),
        None => "Session live".into(),
    };
    Featured {
        app_id: item.id,
        name: item.name.clone(),
        reason: "live".into(),
        kicker: Kicker {
            tone: Tone::Live,
            text: kicker,
        },
        // The button says Continue playing; the line above it says where the game is.
        action: "Still running on your server".into(),
        art: hero_art(item.cover_url.as_deref(), item.hero_url.as_deref()),
        logo: logo_art(item.logo_url.as_deref()),
        resume: true,
        session_id: Some(live.session_id),
    }
}

/// The play history as Home reads it: the last good answer (a refetch, and a refetch that failed,
/// keep it on screen), `Err(true)` while nothing has answered yet, `Err(false)` when it failed
/// with no good answer to show.
fn history_entries(
    history: &AccountResource<Vec<PlayHistoryEntry>>,
) -> Result<&[PlayHistoryEntry], bool> {
    match (&history.status, history.value.as_deref()) {
        (_, Some(entries)) => Ok(entries),
        (AccountStatus::Failed, None) => Err(false),
        (AccountStatus::Ready, None) => Ok(&[]),
        _ => Err(true),
    }
}

/// A rail of skeleton tiles, while its data is on its way.
fn loading_rail(kind: RailKind) -> Rail {
    loading_rail_with(kind.id_part().to_owned(), kind, kind.title())
}

fn loading_rail_with(id: String, kind: RailKind, title: &str) -> Rail {
    Rail {
        id,
        kind,
        title: title.to_owned(),
        count: None,
        loading: true,
        tiles: Vec::new(),
    }
}

/// Allocate a valid, unique Home rail id from a server section `id` within one layout.
fn unique_rail_id(raw: &str, used: &mut HashSet<String>) -> String {
    let base = crate::elements::sanitize_home_rail_id(raw);
    if used.insert(base.clone()) {
        return base;
    }
    for suffix in 2usize.. {
        let candidate = format!("{base}-{suffix}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
    unreachable!()
}

fn highlights_rail(
    id: String,
    cards: &[RailCard],
    by_id: &HashMap<Uuid, &LibraryItem>,
    show: bool,
    title: &str,
) -> Option<Rail> {
    (show && !cards.is_empty()).then(|| Rail {
        id,
        kind: RailKind::Highlights,
        title: title.to_owned(),
        count: None,
        loading: false,
        tiles: cards
            .iter()
            .filter_map(|card| {
                by_id.get(&card.app_id).map(|item| HomeTile {
                    kicker: Some(tile_kicker(card)),
                    lines: vec![card.action.clone()],
                    session_id: card.session_id,
                    ..tile(item)
                })
            })
            .collect(),
    })
}

fn recent_rail(
    id: String,
    items: &[LibraryItem],
    history: &AccountResource<Vec<PlayHistoryEntry>>,
    now: i64,
    title: &str,
    settled: &mut bool,
) -> Option<Rail> {
    match history_entries(history) {
        Ok(entries) => {
            let recent = jump_back(items, entries);
            (!recent.is_empty()).then(|| Rail {
                id,
                kind: RailKind::Recent,
                title: title.to_owned(),
                count: None,
                loading: false,
                tiles: recent
                    .into_iter()
                    .map(|(item, play)| HomeTile {
                        lines: vec![
                            relative_day(play.last_played_at_unix_ms, now),
                            hours_label(play.total_seconds),
                        ],
                        ..tile(item)
                    })
                    .collect(),
            })
        }
        Err(true) => {
            *settled = false;
            Some(loading_rail_with(id, RailKind::Recent, title))
        }
        Err(false) => None,
    }
}

fn favourites_rail(
    id: String,
    items: &[LibraryItem],
    pending: &HashMap<Uuid, PendingFavourite>,
    title: &str,
) -> Option<Rail> {
    let favs = favourites(items, pending);
    (!favs.is_empty()).then(|| Rail {
        id,
        kind: RailKind::Favourites,
        title: title.to_owned(),
        count: Some(favs.len()),
        loading: false,
        tiles: favs.into_iter().map(tile).collect(),
    })
}

fn place_held_highlights(
    home: &mut Home,
    held: Option<(usize, Rail)>,
    live: Option<&LiveSession>,
    by_id: &HashMap<Uuid, &LibraryItem>,
) {
    let Some((at, rail)) = held else {
        return;
    };
    let elsewhere: HashSet<Uuid> = home
        .rails
        .iter()
        .flat_map(|other| other.tiles.iter().map(|tile| tile.app_id))
        .collect();
    // The stage features one title: a live session's (it replaces the stage below, whatever the
    // highlights say) or else the first tile. Every other highlighted title must be reachable
    // from Home. A loading rail has no tiles, so it covers nothing: the rail is drawn while
    // history loads and may go once it covers all.
    let staged = live
        .map(|live| live.app_id)
        .filter(|app| by_id.contains_key(app))
        .or_else(|| rail.tiles.first().map(|tile| tile.app_id));
    if rail
        .tiles
        .iter()
        .any(|tile| Some(tile.app_id) != staged && !elsewhere.contains(&tile.app_id))
    {
        home.rails.insert(at, rail);
    }
}

fn tile(item: &LibraryItem) -> HomeTile {
    HomeTile {
        app_id: item.id,
        name: item.name.clone(),
        art: tile_art(item.cover_url.as_deref(), item.hero_url.as_deref()),
        kicker: None,
        lines: Vec::new(),
        session_id: None,
    }
}

/// Home for what has loaded: the hero, then Highlights, Jump back in and Favourites, each shown
/// as soon as its data has answered, skeletons until then.
pub fn home_page(input: &HomeInput<'_>) -> Home {
    let mut home = Home {
        can_launch: input.can_play,
        cannot_play: (!input.can_play).then(|| crate::notes::cannot_play_yet(input.form)),
        notice: input.notice.clone(),
        ..Home::default()
    };
    let items = match input.library {
        LibraryState::Unloaded | LibraryState::Loading => {
            home.hero = HeroPanel::Loading;
            home.rails = vec![
                loading_rail(RailKind::Highlights),
                loading_rail(RailKind::Recent),
            ];
            return home;
        }
        LibraryState::Failed => {
            home.status = Some("The library could not be loaded.".to_owned());
            home.retry = true;
            home.settled = true;
            return home;
        }
        LibraryState::Ready { items, .. } if items.is_empty() => {
            home.status = Some("This account has no apps.".to_owned());
            home.apps = Some(0);
            home.settled = true;
            return home;
        }
        LibraryState::Ready { items, .. } => items,
    };
    home.apps = Some(items.len());
    let by_id: HashMap<Uuid, &LibraryItem> = items.iter().map(|item| (item.id, item)).collect();
    let now = input.now_ms;
    let mut settled = true;

    match input.layout {
        HomeLayoutState::Ready(sections) => {
            // Follow the server-owned Home layout (amendment 101): skip `enabled: false` and
            // unknown kinds (rules 1 & 2). A kind may appear more than once; only a repeated
            // `highlights` is skipped (the featured rail is drawn at most once, at the first shown
            // `highlights` section). Each rail is keyed by its sanitised, unique section `id` so
            // repeated kinds get distinct element ids and scroll handles. Never add sections the
            // server did not list.
            let mut highlights_seen = false;
            let mut used_ids: HashSet<String> = HashSet::new();
            let mut shown: Vec<(String, RailKind, &str)> = Vec::new();
            for section in sections {
                if !section.enabled {
                    continue;
                }
                let kind = match &section.kind {
                    HomeSectionKind::Highlights => RailKind::Highlights,
                    HomeSectionKind::JumpBackIn => RailKind::Recent,
                    HomeSectionKind::Favourites => RailKind::Favourites,
                    HomeSectionKind::Unknown(_) => continue,
                };
                if kind == RailKind::Highlights {
                    if highlights_seen {
                        continue;
                    }
                    highlights_seen = true;
                }
                let rail_id = unique_rail_id(&section.id, &mut used_ids);
                shown.push((rail_id, kind, section.title.as_str()));
            }

            // Amendment 101: the hero is client chrome, not a layout section; a client whose
            // design draws the featured rail inside its hero places the hero at the first shown
            // `highlights` section, or at the top without the rail when none is shown. Photon's
            // stage always sits at the top of Home (bleeding under the strip) and is separate from
            // the horizontal `Highlights` rail: keeping today's rule, the stage features the first
            // highlight only when `highlights` is the first shown (enabled, known) section, and
            // otherwise renders `HeroPanel::Welcome` while placing the rail wherever the server
            // ordered it.
            let highlights_leads = matches!(shown.first(), Some((_, RailKind::Highlights, _)));
            home.hero = HeroPanel::Welcome;
            // A leading Highlights rail that `show_rail` would hide, kept with its position until
            // the other rails are built: it is still drawn if any highlighted title after the
            // featured one has no tile anywhere else on Home.
            let mut held_highlights: Option<(usize, Rail)> = None;

            for (rail_id, kind, title) in shown {
                match kind {
                    RailKind::Highlights => match input.highlights {
                        Highlights::Loading => {
                            settled = false;
                            if highlights_leads {
                                home.hero = HeroPanel::Loading;
                            }
                            home.rails.push(loading_rail_with(
                                rail_id,
                                RailKind::Highlights,
                                title,
                            ));
                        }
                        Highlights::Failed => {
                            if highlights_leads {
                                home.hero = HeroPanel::Welcome;
                            }
                        }
                        Highlights::Ready(highlights) => {
                            let cards = rail_cards(highlights, &by_id, now);
                            if highlights_leads {
                                home.hero = cards
                                    .first()
                                    .and_then(|card| {
                                        by_id.get(&card.app_id).map(|item| featured(card, item))
                                    })
                                    .map_or(HeroPanel::Welcome, HeroPanel::Featured);
                            }
                            // When highlights leads, the stage already features the first card, so
                            // apply the same `show_rail` + reachability rule as built-in Home
                            // (decided below, once the other rails exist). When highlights does
                            // not lead, the stage is Welcome, so show the rail whenever it has at
                            // least one card.
                            let show = !highlights_leads || show_rail(&cards, items.len());
                            if let Some(rail) =
                                highlights_rail(rail_id, &cards, &by_id, !cards.is_empty(), title)
                            {
                                if show {
                                    home.rails.push(rail);
                                } else {
                                    held_highlights = Some((home.rails.len(), rail));
                                }
                            }
                        }
                    },
                    RailKind::Recent => {
                        if let Some(rail) =
                            recent_rail(rail_id, items, input.history, now, title, &mut settled)
                        {
                            home.rails.push(rail);
                        }
                    }
                    RailKind::Favourites => {
                        if let Some(rail) = favourites_rail(rail_id, items, input.pending, title) {
                            home.rails.push(rail);
                        }
                    }
                    RailKind::Related => {}
                }
            }
            place_held_highlights(&mut home, held_highlights, input.live.as_ref(), &by_id);
        }
        // `Loading` (with no kept layout): draw the built-in Home rather than a two-rail skeleton,
        // while staying unsettled so `home_visible` waits for `GET /v1/me/home`.
        // `Unavailable` (404, older server), `Failed` (5xx/transport) and `Unloaded`: keep
        // today's built-in Home layout verbatim (amendment 101, client rule 4).
        HomeLayoutState::Loading
        | HomeLayoutState::Unloaded
        | HomeLayoutState::Unavailable
        | HomeLayoutState::Failed => {
            if matches!(input.layout, HomeLayoutState::Loading) {
                settled = false;
            }
            // A Highlights rail that `show_rail` would hide, kept until the other rails are built:
            // it is still drawn (first, at index 0) if any highlighted title other than the staged
            // one has no tile anywhere else on Home.
            let mut held_highlights: Option<(usize, Rail)> = None;
            // The hero and the rail: the server's highlights.
            match input.highlights {
                Highlights::Loading => {
                    settled = false;
                    home.hero = HeroPanel::Loading;
                    home.rails.push(loading_rail(RailKind::Highlights));
                }
                Highlights::Failed => home.hero = HeroPanel::Welcome,
                Highlights::Ready(highlights) => {
                    let cards = rail_cards(highlights, &by_id, now);
                    home.hero = cards
                        .first()
                        .and_then(|card| by_id.get(&card.app_id).map(|item| featured(card, item)))
                        .map_or(HeroPanel::Welcome, HeroPanel::Featured);
                    if let Some(rail) = highlights_rail(
                        RailKind::Highlights.id_part().to_owned(),
                        &cards,
                        &by_id,
                        !cards.is_empty(),
                        RailKind::Highlights.title(),
                    ) {
                        if show_rail(&cards, items.len()) {
                            home.rails.push(rail);
                        } else {
                            held_highlights = Some((0, rail));
                        }
                    }
                }
            }

            // Jump back in: the play history.
            if let Some(rail) = recent_rail(
                RailKind::Recent.id_part().to_owned(),
                items,
                input.history,
                now,
                RailKind::Recent.title(),
                &mut settled,
            ) {
                home.rails.push(rail);
            }

            // Favourites.
            if let Some(rail) = favourites_rail(
                RailKind::Favourites.id_part().to_owned(),
                items,
                input.pending,
                RailKind::Favourites.title(),
            ) {
                home.rails.push(rail);
            }

            place_held_highlights(&mut home, held_highlights, input.live.as_ref(), &by_id);
        }
    }

    // A live session leads (U9, §3.3 Resume): the stage is it, Continue playing one press away,
    // whatever the highlights say or whether they have answered.
    if let Some(item) = input.live.and_then(|live| {
        by_id
            .get(&live.app_id)
            .map(|item| live_featured(&live, item, now))
    }) {
        home.hero = HeroPanel::Featured(item);
    }

    home.settled = settled;
    home
}

/// The hero for the rail's first card.
fn featured(card: &RailCard, item: &LibraryItem) -> Featured {
    Featured {
        app_id: item.id,
        name: item.name.clone(),
        reason: card.reason.clone(),
        kicker: card.kicker.clone(),
        action: card.action.clone(),
        art: hero_art(item.cover_url.as_deref(), item.hero_url.as_deref()),
        logo: logo_art(item.logo_url.as_deref()),
        resume: card.session_id.is_some(),
        session_id: card.session_id,
    }
}

// --- the page's geometry -----------------------------------------------------------------------

/// A rail tile's width (`tile-w`, the library's too); its art is 2:3 over it.
pub const TILE_W: f32 = crate::design::tokens::TILE_W;
/// A rail tile's art (`cover-ratio`).
pub const TILE_ART_H: f32 = TILE_W * crate::design::tokens::COVER_RATIO;
/// The gap between a rail's tiles (`s4`).
pub const TILE_GAP: f32 = 16.0;
/// A rail's heading row.
pub const RAIL_HEAD_H: f32 = 36.0;
/// Room above and below a rail's tiles for the focus ring (the track clips what is outside it).
pub const RAIL_PAD: f32 = 6.0;
/// Between the hero and the rails, and between rails (`s6`).
pub const SECTION_GAP: f32 = 24.0;
/// The row with "Browse the library" at the page's foot.
pub const FOOT_H: f32 = 52.0;
/// How many skeleton tiles a loading rail shows.
pub const SKELETON_TILES: usize = 6;

impl RailKind {
    /// The part of the element ids this built-in rail's tiles carry (`home.<part>.<app-id>.open`).
    pub const fn id_part(self) -> &'static str {
        match self {
            RailKind::Highlights => "highlights",
            RailKind::Recent => "recent",
            RailKind::Favourites => "favourites",
            RailKind::Related => "related",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            RailKind::Highlights => "Highlights",
            RailKind::Recent => "Jump back in",
            RailKind::Favourites => "Favourites",
            RailKind::Related => "More like this",
        }
    }

    /// A tile: its 2:3 art alone. The name and its lines show over the art on hover or focus
    /// (owner review 2026-11-25), so every rail is the same height.
    pub const fn tile_h(self) -> f32 {
        TILE_ART_H
    }

    /// The whole rail: heading, padding, tiles.
    pub const fn height(self) -> f32 {
        RAIL_HEAD_H + 2.0 * RAIL_PAD + self.tile_h()
    }
}

/// A section's place down the page: its top in the page's content coordinates, and its height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Span {
    pub top: f32,
    pub height: f32,
}

/// Where Home's sections sit down its scroll container: the stage (`stage_h` tall, from
/// `design::stage_height`: it bleeds under the strip from the container's top), then the rails
/// and the foot.
#[derive(Debug, Clone, PartialEq)]
pub struct HomeLayout {
    pub hero: Option<Span>,
    /// One per rail, in `Home::rails`' order.
    pub rails: Vec<Span>,
    pub foot: Option<Span>,
    pub height: f32,
}

impl HomeLayout {
    pub fn of(home: &Home, stage_h: f32) -> HomeLayout {
        let mut y = 0.0;
        let mut place = |height: f32| {
            let span = Span { top: y, height };
            y += height + SECTION_GAP;
            span
        };
        let hero = (home.hero != HeroPanel::None).then(|| place(stage_h));
        let rails = home
            .rails
            .iter()
            .map(|rail| place(rail.kind.height()))
            .collect();
        let foot = home.has_foot().then(|| place(FOOT_H));
        HomeLayout {
            hero,
            rails,
            foot,
            height: (y - SECTION_GAP).max(0.0),
        }
    }
}

/// A rail tile's left edge in its track.
pub fn tile_left(index: usize) -> f32 {
    index as f32 * (TILE_W + TILE_GAP)
}

/// The width of a track of `count` tiles.
pub fn track_width(count: usize) -> f32 {
    if count == 0 {
        0.0
    } else {
        tile_left(count - 1) + TILE_W
    }
}

/// The tiles of a rail of `count` to build when its viewport starts at `left` and is `width`
/// wide: those on screen and one viewport's margin either way. Before any layout (`width` 0),
/// the first eight.
pub fn tiles_near(count: usize, left: f32, width: f32) -> Range<usize> {
    if width <= 0.0 {
        return 0..count.min(8);
    }
    let step = TILE_W + TILE_GAP;
    let from = ((left - width) / step).floor().max(0.0) as usize;
    let to = (((left + 2.0 * width) / step).ceil().max(0.0) as usize).min(count);
    from.min(to)..to
}

/// The tiles of a rail actually inside its viewport (their art is asked for; the others show it
/// only from memory).
pub fn tiles_visible(count: usize, left: f32, width: f32) -> Range<usize> {
    if width <= 0.0 {
        return 0..count.min(8);
    }
    let step = TILE_W + TILE_GAP;
    let from = (left / step).floor().max(0.0) as usize;
    let to = (((left + width) / step).ceil().max(0.0) as usize).min(count);
    from.min(to)..to
}

// --- on the model ------------------------------------------------------------------------------

/// Home's state on the model.
#[derive(Debug, Default)]
pub(super) struct HomeUi {
    /// The highlights were asked for this library.
    asked: bool,
    /// When Home's data was last asked for (Unix ms).
    refreshed_at_ms: Option<i64>,
    /// The last highlights the server gave, shown while a refetch is out.
    last: Option<Vec<HighlightItem>>,
    /// The last server Home layout (`HomeLayoutState::Ready`), kept while a refetch is out.
    last_layout: Option<HomeLayoutState>,
    /// The answer (by its `loaded_at_unix_ms`) a session's end made stale: until a fresh one,
    /// `last` stands for it, without its live cards (that session is over).
    stale_at: Option<i64>,
    /// The `home.*` element focused last, given back focus when Home comes back.
    pub(super) focus: Option<String>,
    /// Focus went to the stage's Play on this visit (or the person moved it): it is not taken
    /// again until Home is entered afresh (§3.3: Home's focus lands on the stage's Play).
    pub(super) play_given: bool,
}

impl HomeUi {
    /// The highlights for the page now.
    pub(super) fn highlights<'a>(&'a self, state: &'a HighlightsState) -> Highlights<'a> {
        match state {
            HighlightsState::Ready {
                items,
                loaded_at_unix_ms,
            } if self.stale_at != Some(*loaded_at_unix_ms) => Highlights::Ready(items),
            HighlightsState::Ready { .. } => self
                .last
                .as_deref()
                .map_or(Highlights::Loading, Highlights::Ready),
            HighlightsState::Failed => Highlights::Failed,
            HighlightsState::Unloaded | HighlightsState::Loading => self
                .last
                .as_deref()
                .map_or(Highlights::Loading, Highlights::Ready),
        }
    }
    /// The server Home layout for the page now: keep the last `Ready` layout only while a refetch
    /// is in flight (`Loading`); on `Unloaded` (after a sign-in/out reset), `Unavailable` (404),
    /// and `Failed` (5xx/transport, amendment 101 rule 4), fall back to the built-in layout.
    pub(super) fn layout<'a>(&'a self, state: &'a HomeLayoutState) -> &'a HomeLayoutState {
        match state {
            HomeLayoutState::Loading => self.last_layout.as_ref().unwrap_or(state),
            HomeLayoutState::Ready(_)
            | HomeLayoutState::Unavailable
            | HomeLayoutState::Failed
            | HomeLayoutState::Unloaded => state,
        }
    }
}

impl AppModel {
    /// Home for the published state.
    pub(super) fn home_screen(&self, state: &PlayerState) -> Home {
        home_page(&HomeInput {
            library: &state.library,
            highlights: self.home.highlights(&state.highlights),
            history: &state.account.play_history,
            layout: self.home.layout(&state.home_layout),
            pending: &self.library.pending,
            can_play: self.can_play,
            form: self.form(),
            notice: self.library.notice.clone(),
            now_ms: self.clock.unix_ms(),
            live: self.continue_target(state).map(|record| LiveSession {
                session_id: record.id,
                app_id: record.app_id,
                started_at_unix_ms: record.started_at_unix_ms,
            }),
        })
    }

    /// After a new published state: ask for the highlights once the library has loaded (they
    /// join on it), and keep the last answer for a refetch to show meanwhile. A library that is
    /// gone (a sign-out) starts over.
    pub(super) fn follow_home(&mut self, state: &PlayerState) {
        match &state.highlights {
            HighlightsState::Ready {
                items,
                loaded_at_unix_ms,
            } => {
                if self.home.stale_at != Some(*loaded_at_unix_ms) {
                    self.home.stale_at = None;
                    if self.home.last.as_ref() != Some(items) {
                        self.home.last = Some(items.clone());
                    }
                }
            }
            HighlightsState::Failed => {
                self.home.last = None;
                self.home.stale_at = None;
            }
            HighlightsState::Unloaded | HighlightsState::Loading => {}
        }
        match &state.home_layout {
            HomeLayoutState::Ready(_) => {
                if self.home.last_layout.as_ref() != Some(&state.home_layout) {
                    self.home.last_layout = Some(state.home_layout.clone());
                }
            }
            HomeLayoutState::Unloaded | HomeLayoutState::Unavailable | HomeLayoutState::Failed => {
                self.home.last_layout = None;
            }
            HomeLayoutState::Loading => {}
        }
        if !matches!(state.library, LibraryState::Ready { .. }) {
            self.home.asked = false;
            if matches!(state.highlights, HighlightsState::Unloaded) {
                self.home.last = None;
            }
            return;
        }
        if !self.home.asked {
            if let Some(runtime) = self.runtime() {
                self.home.asked = true;
                let now = self.clock.unix_ms();
                self.home.refreshed_at_ms = Some(now);
                // Dispatch `LoadHomeLayout` before `LoadHighlights` so the worker resolves the
                // server layout before Home settles (`home_visible`).
                runtime.dispatch(PlayerAction::LoadHomeLayout);
                runtime.dispatch(PlayerAction::LoadHighlights { now_unix_ms: now });
            }
        }
    }

    /// Home came on screen: refetch the highlights and the play history. From another route, not
    /// if they were asked for within [`REFRESH_MIN_MS`]; after a session (`after_session`),
    /// always, and the live cards of the answer on screen go at once (that session is over).
    /// Nothing before the first ask, and nothing while the frame is not on screen.
    pub(super) fn home_refresh(&mut self, after_session: bool) {
        if !self.home.asked || !self.frame_showing() {
            return;
        }
        let now = self.clock.unix_ms();
        if !after_session
            && self
                .home
                .refreshed_at_ms
                .is_some_and(|at| now - at < REFRESH_MIN_MS)
        {
            return;
        }
        let Some(runtime) = self.runtime() else {
            return;
        };
        if after_session {
            if let HighlightsState::Ready {
                items,
                loaded_at_unix_ms,
            } = &runtime.snapshot().state.highlights
            {
                self.home.stale_at = Some(*loaded_at_unix_ms);
                self.home.last = Some(
                    items
                        .iter()
                        .filter(|item| item.reason != HighlightReason::Live)
                        .cloned()
                        .collect(),
                );
            }
        }
        self.home.refreshed_at_ms = Some(now);
        runtime.dispatch(PlayerAction::LoadHomeLayout);
        runtime.dispatch(PlayerAction::LoadHighlights { now_unix_ms: now });
        runtime.dispatch(PlayerAction::Account(AccountAction::LoadPlayHistory));
        // Which sessions are still live (U9): the stage's Continue playing.
        self.discover_sessions();
    }

    /// A route change: entering Home refreshes it, and focus goes back where it was on it; entering
    /// a game page refreshes its data; and every other route gives focus back to the element
    /// focused there last (`model::game`). The launch options belong to the page they opened on.
    pub(super) fn route_changed(&mut self, before: Route) {
        let now = self.route();
        if before == now {
            return;
        }
        self.held_launch_route(now);
        self.couch_follow_screen();
        self.game.options = None;
        if before == Route::Account {
            self.account_left();
        }
        // The end summary belongs to the page it showed over (U9): it goes with it.
        self.life.dismiss_summary();
        if now == Route::Home {
            self.home.play_given = false;
            self.home_refresh(false);
            self.restore_home_focus();
            return;
        }
        if now == Route::Account {
            self.account_enter();
            return;
        }
        if let Route::Game(app_id) = now {
            self.game_refresh(app_id, false);
        }
        self.restore_route_focus();
    }

    /// Give focus back to the `home.*` element focused last on Home, if it is still there (else
    /// focus stays where the route change put it: the nav item), and scroll it into view.
    pub(super) fn restore_home_focus(&mut self) {
        let Some(id) = self.home.focus.clone() else {
            return;
        };
        let present = crate::elements::elements(&self.screen())
            .iter()
            .any(|element| element.id == id && element.enabled);
        if present {
            self.library.scroll = Some(super::ScrollRequest::Reveal(id.clone()));
            self.want_focus = Some(super::FocusTarget::Element(id));
        }
    }

    /// Focus for the stage's Play, once per visit to Home with nothing remembered there: as soon
    /// as Play is drawn (the highlights may arrive after the page). `None` when focus is not
    /// Play's to take.
    pub(super) fn home_play_focus(&mut self) -> Option<super::FocusTarget> {
        if self.home.play_given || self.home.focus.is_some() || self.route() != Route::Home {
            return None;
        }
        if !self.frame_showing() {
            return None;
        }
        let present = crate::elements::elements(&self.screen())
            .iter()
            .any(|element| element.id == crate::elements::HOME_HERO_LAUNCH && element.enabled);
        if !present {
            return None;
        }
        self.home.play_given = true;
        self.home.focus = Some(crate::elements::HOME_HERO_LAUNCH.to_owned());
        Some(super::FocusTarget::Element(
            crate::elements::HOME_HERO_LAUNCH.to_owned(),
        ))
    }

    /// The app Home's hero features now, if any.
    pub(super) fn featured_app(&self) -> Option<Uuid> {
        let runtime = self.runtime()?;
        let state = runtime.snapshot().state;
        match self.home_screen(&state).hero {
            HeroPanel::Featured(featured) => Some(featured.app_id),
            _ => None,
        }
    }

    /// Home's Retry, over a library that failed: load it again (the highlights and the history
    /// follow it).
    pub(super) fn reload_library(&mut self) -> Result<(), String> {
        let runtime = self.runtime().ok_or_else(|| "no runtime".to_owned())?;
        self.home.asked = false;
        self.library.history_asked = false;
        self.library.settled = false;
        runtime.dispatch(PlayerAction::LoadLibrary {
            now_unix_ms: self.clock.unix_ms(),
        });
        Ok(())
    }

    /// A new runtime: nothing of Home carries over from another server.
    pub(super) fn reset_home(&mut self) {
        self.home = HomeUi::default();
    }
}

#[cfg(test)]
#[path = "home_tests.rs"]
mod tests;
