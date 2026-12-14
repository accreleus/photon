//! The game page (U5) and its launch options (U6): one app's page, after the Quasar web client's
//! `/app/game/:id` (`game/GamePage.tsx`, `useGamePage.ts`, `parts.tsx`, `StreamSettings.tsx`,
//! `launchPlan.ts`, `related.ts`), as rules here and drawing in the view (`game_view.rs`).
//!
//! What the web client does, and what this keeps:
//!
//! - **The hero** says what this is and offers Play: the app's wide art, its logo or else its
//!   name, a facts line (the first two genres, the developer, the release year), Play and the
//!   heart, the stream settings line with Change, and "Last played … · 11 h" for a title played
//!   before. Back leaves the page (to where it was opened from, else the library).
//! - **The settings line** names what Play will ask for ([`settings_line`], over
//!   [`launch_options::launch_plan`]). Where the server's own pick streams cleanly here, Play is
//!   the library's and Home's one press (no profile sent), and the line reads "Default settings
//!   (chosen by the server at launch)" with the recommendation in the note; the account's own
//!   default, when it is the server's pick, is named instead ("720p · 60 fps · 8 Mbps (your
//!   default)"). Otherwise the line names the selection Play sends, and the note says whether it
//!   is the recommendation, a custom setting, a quality that may not hold up, or nothing that can
//!   stream (Play is off then). A selection launched from the panel is this game's own on this
//!   device for the sign-in ("Your last settings for this game.", with Use recommended). While
//!   the app's menu or the profile preferences are on their way it reads "Checking this
//!   device…"; a menu that did not load is "Not available" with Retry in Change's place;
//!   preferences that did not load say so ("Play lets the server choose"), with Retry.
//! - **Change** opens the launch options panel over the page ([`AppModel::open_launch_options`],
//!   the rules in [`launch_options`]): the codec, frame rate and resolution columns, each row's
//!   reason, the Recommended and Risky tags, the verdict, Set as default (`PATCH
//!   /v1/me/profile-preferences`, shown at once and rolled back if the server refuses), Cancel and
//!   Play now. The page under it is inert; Escape, Back or B close it with focus back on Change.
//! - **Your history** (last played, total, sessions) for a title the play history holds;
//!   **About** (the description, the genres as chips, the credits the store gave); **More like
//!   this** ([`more_like_this`]): the library's games sharing the most specific genres, six at
//!   most. The control API serves no popularity `rank` and no last session, so ties keep the
//!   library's order and the web client's "Last session" table is not drawn.
//! - **States**: the library loading ("Loading…", with Back), failed ("Your library didn't load",
//!   Try again), or without this app ("This game is not in your library", Back to library).
//!
//! Where this differs, on purpose: the web page reads the credits, genres and related titles from
//! its `extras`, which wait for the play history; here they come with the library, so a slow or
//! failed history does not hide them. The web client has no admin flag here; this client has none
//! either, so an admin sees the locks a player sees (the server is the gate either way). The web
//! client keeps Set as default on its Account page; here it is also in the panel. A menu with no
//! profile at all is "Not available" with Change off (the web client shows "Checking this
//! device…" there); Play is off in both.
//!
//! The page's data is asked for on entry, at most once every [`REFRESH_MIN_MS`] per app (the menu,
//! cached per app in core's `PlayerState::app_profiles`), the profile preferences and the play
//! history likewise; the last answers stay on screen while a refetch is out.

use std::collections::HashMap;

use quasar_client_core::artwork::{hero_art, logo_art, tile_art};
use quasar_client_core::capability::CodecMap;
use quasar_client_core::player::{
    AccountAction, AccountResource, AccountStatus, AppDetails, AppProfiles, FieldUpdate,
    LibraryItem, LibraryItemKind, LibraryState, PlayHistoryEntry, PlayerAction, PlayerCodec,
    PlayerState, ProfilePreferences, ProfilePreferencesPatch,
};
use uuid::Uuid;

use super::launch_options::{
    self as lo, Draft, DraftCodec, Eligibility, LaunchOptionsModel, LaunchPlan, Lock, Resolved,
    RowValue,
};
use super::library::{hours_label, relative_day, PendingFavourite};
use super::nav::Route;
use super::{AppModel, Event, FocusTarget, ScrollRequest};
use crate::elements;
use crate::screens::{Game, GameStatus, HomeTile, LaunchPanel, Rail, RailKind};

/// Entering a game page refetches its data at most this often (per app for the menu).
pub const REFRESH_MIN_MS: i64 = 10_000;
/// More like this holds this many titles at most (`moreLikeThis`'s `n`).
pub const RELATED_SIZE: usize = 6;
/// Genres that say little about what a game is like (`BROAD`).
const BROAD: [&str; 5] = [
    "Indie",
    "Free To Play",
    "Early Access",
    "Casual",
    "Massively Multiplayer",
];

// --- the stream settings line ------------------------------------------------------------------

/// A note's colour and its dot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum Tone {
    Ok,
    /// The quality may not hold up on this device.
    Risky,
    /// Nothing can stream, or the menu did not load.
    Off,
}

/// What sits beside the settings line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(tag = "kind", rename_all = "snake_case"))]
pub enum SettingsAction {
    /// Change (`game.settings.change`): opens the launch options. Off while the menu or the
    /// preferences are on their way, when an admin has locked the choice, or when the menu has
    /// nothing on it.
    Change { enabled: bool },
    /// Retry (`game.settings.retry`): the app's menu did not load.
    RetryProfiles,
    /// Retry (`game.settings.retry`): the profile preferences did not load.
    RetryPreferences,
}

/// The hero's stream line ("Stream  Default settings (chosen by the server at launch)  Change")
/// and the note under it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct StreamSettings {
    /// The line's groups, joined with " · "; empty while it checks (then `placeholder` shows).
    pub groups: Vec<String>,
    /// Who chooses, quieter, after the groups: "(chosen by the server at launch)".
    pub chosen_by: Option<String>,
    /// "Checking this device…" or "Not available", in the line's place.
    pub placeholder: Option<String>,
    pub action: SettingsAction,
    pub tone: Tone,
    pub note: String,
    /// Nothing on this app's menu can stream to this device: Play is off.
    pub dead_end: bool,
    /// This game's own last settings are what Play uses (the note's "This game" chip).
    pub per_game: bool,
    /// "Use recommended (1080p · 60 fps)" (`game.settings.recommended`), beside Change while this
    /// game's own settings hold the selection.
    pub use_recommended: Option<String>,
}

/// "4K", "1440p", "1080p", "720p", "480p", else the height (`resolutionLabel`).
pub fn resolution_label(height: u32) -> String {
    lo::resolution_label(height)
}

/// This game's own last settings on this device: the profile and codec a launch from the panel
/// asked for (the web client's per-game memory, `gameData.ts`, kept here for the sign-in).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remembered {
    pub profile_id: String,
    pub codec: DraftCodec,
    /// The pick was a Risky one: a tile's Play sends it as such, as the panel did.
    pub risky: bool,
}

/// The page's selection: the panel's model, what Play sends, and the selection it commits to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    pub model: LaunchOptionsModel,
    pub plan: LaunchPlan,
    /// What the page's Play launches (the seed, or this game's own settings).
    pub committed: Draft,
    /// This game's own settings hold the selection.
    pub remembered: bool,
    pub resolved: Option<Resolved>,
    /// Nothing the selection can resolve to streams here.
    pub dead_end: bool,
}

/// The selection for a menu (`useGamePage`'s `planned`, `useLaunchDraft`'s commit): the plan's
/// seed, or this game's remembered settings while they still hold (never on a pinned or locked
/// app). `prefs`: `None` when the read failed.
pub fn selection(
    menu: &AppProfiles,
    prefs: Option<&ProfilePreferences>,
    details: &AppDetails,
    codecs: CodecMap,
    remembered: Option<&Remembered>,
) -> Selection {
    let profiles = menu.profiles.as_deref().unwrap_or_default();
    let measured = menu.network_measured.unwrap_or(true);
    let mut model = lo::options_for(profiles, measured, details, codecs);
    let plan = lo::launch_plan(details, &model, prefs, codecs.h264, false);
    if let Some(seed) = plan.seed_id.as_deref() {
        model.seed = lo::default_draft(&model.space, Some(seed));
    }
    let kept = remembered
        .filter(|_| model.pinned_profile_id.is_none() && plan.locked.is_none())
        .and_then(|own| lo::draft_for(&model.space, &own.profile_id, own.codec));
    let plan = if kept.is_some() {
        lo::launch_plan(details, &model, prefs, codecs.h264, true)
    } else {
        plan
    };
    let committed = kept.unwrap_or(model.seed);
    let resolved = lo::resolve(&model.space, &committed);
    let dead_end = resolved
        .as_ref()
        .is_none_or(|r| r.eligibility == Eligibility::Ineligible);
    Selection {
        model,
        plan,
        committed,
        remembered: kept.is_some(),
        resolved,
        dead_end,
    }
}

/// What a launch asks core for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchChoice {
    /// No profile: the server starts its own pick (`PlayerAction::Launch { profile_id: None }`).
    ServerDefault,
    /// Ultra-low latency (PyroWave) with this profile: `pyrowave: true` and no codec
    /// (`PlayerAction::LaunchPyroWave`, amendment 58).
    PyroWave { profile_id: String },
    /// This profile, and this codec when one was chosen. A risky row with a codec goes as core's
    /// manual envelope (`LaunchManual`: the server's verdict is a warning there), a clean one as
    /// `LaunchWithCodec`, one with no codec as `Launch { profile_id }`.
    Profile {
        profile_id: String,
        codec: Option<PlayerCodec>,
        risky: bool,
    },
}

impl LaunchChoice {
    /// core's action for this choice. `microphone`: negotiate a microphone channel (U12: when
    /// this Mac can capture; the session starts with it off).
    pub fn action(&self, app_id: Uuid, microphone: bool) -> PlayerAction {
        match self {
            LaunchChoice::PyroWave { profile_id } => PlayerAction::LaunchPyroWave {
                app_id,
                profile_id: Some(profile_id.clone()),
                microphone,
            },
            LaunchChoice::ServerDefault => PlayerAction::Launch {
                app_id,
                profile_id: None,
                microphone,
            },
            LaunchChoice::Profile {
                profile_id,
                codec: None,
                ..
            } => PlayerAction::Launch {
                app_id,
                profile_id: Some(profile_id.clone()),
                microphone,
            },
            LaunchChoice::Profile {
                profile_id,
                codec: Some(codec),
                risky: true,
            } => PlayerAction::LaunchManual {
                app_id,
                profile_id: profile_id.clone(),
                microphone,
                codec: Some(codec.clone()),
            },
            LaunchChoice::Profile {
                profile_id,
                codec: Some(codec),
                risky: false,
            } => PlayerAction::LaunchWithCodec {
                app_id,
                profile_id: profile_id.clone(),
                microphone,
                codec: codec.clone(),
            },
        }
    }
}

/// What a launch does to this game's own settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Remember {
    /// The launch is the default selection: forget them.
    Forget,
    Keep(Remembered),
    /// Leave them as they are (a Play before the page's settings answered).
    Unchanged,
}

/// What Play sends (`useGamePage`'s `play`). `next`: the panel's draft for Play now, `None` for
/// the page's Play. A Play now that changed nothing is Play; a change is sent with its profile
/// (and codec), never one click. `None` when the selection resolves to nothing.
pub fn play_choice(
    selection: &Selection,
    next: Option<&Draft>,
) -> Option<(LaunchChoice, Remember)> {
    let model = &selection.model;
    let current = if selection.remembered {
        selection.committed
    } else {
        model.seed
    };
    let change = next
        .filter(|next| selection.plan.locked.is_none() && **next != current)
        .copied();
    let chosen = change.unwrap_or(current);
    if chosen.pyrowave {
        // PyroWave is a per-launch pick: it is not remembered as this game's own setting.
        // The profile the panel's rate and resolution resolve to, when it offers PyroWave.
        let profile_id = lo::pyrowave_profile(model, &chosen)?;
        return Some((LaunchChoice::PyroWave { profile_id }, Remember::Unchanged));
    }
    let resolved = lo::resolve(&model.space, &chosen)?;
    let profile_id = model
        .pinned_profile_id
        .clone()
        .unwrap_or_else(|| resolved.profile_id.clone());
    let codec = resolved.codec.and_then(DraftCodec::player);
    let risky = codec.is_some() && resolved.eligibility == Eligibility::Risky;
    let remember = if chosen == model.seed {
        Remember::Forget
    } else {
        Remember::Keep(Remembered {
            profile_id: profile_id.clone(),
            codec: chosen.codec,
            risky,
        })
    };
    let choice = if selection.plan.one_click && change.is_none() {
        LaunchChoice::ServerDefault
    } else {
        LaunchChoice::Profile {
            profile_id,
            risky,
            codec,
        }
    };
    Some((choice, remember))
}

/// What a tile's Play sends ([`AppModel::tile_play`]): this game's own last settings, else no
/// profile (the server's default pick).
pub fn tile_choice(remembered: Option<&Remembered>) -> LaunchChoice {
    match remembered {
        Some(own) => LaunchChoice::Profile {
            profile_id: own.profile_id.clone(),
            risky: own.risky,
            codec: own.codec.player(),
        },
        None => LaunchChoice::ServerDefault,
    }
}

/// What the settings line is drawn from.
pub struct SettingsInput<'a> {
    pub profiles: Option<&'a AppProfiles>,
    pub preferences: &'a AccountResource<ProfilePreferences>,
    pub details: &'a AppDetails,
    pub codecs: CodecMap,
    pub remembered: Option<&'a Remembered>,
    /// The default the person just set, shown before the server's answer is published.
    pub default_shown: Option<Option<&'a str>>,
}

/// The settings line for the app's menu, the profile preferences and the app's pin, on a Mac that
/// decodes H.264 and HEVC, with no remembered settings ([`settings_line`]).
pub fn stream_settings(
    profiles: Option<&AppProfiles>,
    preferences: &AccountResource<ProfilePreferences>,
    details: &AppDetails,
) -> StreamSettings {
    settings_line(&SettingsInput {
        profiles,
        preferences,
        details,
        codecs: CodecMap::videotoolbox_floor(),
        remembered: None,
        default_shown: None,
    })
    .0
}

/// The preferences as the page reads them: `Ok(Some)` loaded, `Ok(None)` failed (the page does
/// not guess), `Err` on their way. A default just set shows at once.
fn read_preferences(
    preferences: &AccountResource<ProfilePreferences>,
    default_shown: Option<Option<&str>>,
) -> Result<Option<ProfilePreferences>, ()> {
    match (&preferences.value, preferences.status) {
        (Some(prefs), _) => {
            let mut prefs = prefs.clone();
            if let Some(shown) = default_shown {
                prefs.default_profile_id = shown.map(str::to_owned);
            }
            Ok(Some(prefs))
        }
        (None, AccountStatus::Failed) => Ok(None),
        _ => Err(()),
    }
}

/// The settings line (`StreamSettings.tsx` with `useGamePage`'s note), and the selection it was
/// read from once the menu and the preferences have answered.
pub fn settings_line(input: &SettingsInput<'_>) -> (StreamSettings, Option<Selection>) {
    let checking = |note: &str| StreamSettings {
        groups: Vec::new(),
        chosen_by: None,
        placeholder: Some("Checking this device…".to_owned()),
        action: SettingsAction::Change { enabled: false },
        tone: Tone::Ok,
        note: note.to_owned(),
        dead_end: false,
        per_game: false,
        use_recommended: None,
    };
    let Some(menu) = input.profiles.filter(|entry| entry.profiles.is_some()) else {
        let failed = input
            .profiles
            .is_some_and(|entry| entry.status == AccountStatus::Failed);
        let line = if failed {
            StreamSettings {
                placeholder: Some("Not available".to_owned()),
                action: SettingsAction::RetryProfiles,
                tone: Tone::Off,
                note: "Could not load stream profiles.".to_owned(),
                ..checking("")
            }
        } else {
            checking("Loading recommendation…")
        };
        return (line, None);
    };
    let Ok(prefs) = read_preferences(input.preferences, input.default_shown) else {
        return (checking("Loading recommendation…"), None);
    };
    let sel = selection(
        menu,
        prefs.as_ref(),
        input.details,
        input.codecs,
        input.remembered,
    );
    if sel.model.space.is_empty() {
        let line = StreamSettings {
            placeholder: Some("Not available".to_owned()),
            tone: Tone::Off,
            note: "Nothing in this list can stream to this device.".to_owned(),
            dead_end: true,
            ..checking("")
        };
        return (line, Some(sel));
    }
    let plan = &sel.plan;
    let prefs_failed = plan.locked == Some(Lock::Prefs);
    let recommended = lo::recommended_shape(&sel.model.space);
    let rec = lo::recommendation(
        sel.dead_end,
        sel.resolved.as_ref(),
        sel.committed.codec,
        recommended,
    );
    let rec_label =
        recommended.map(|(height, fps)| format!("{} at {fps} fps", resolution_label(height)));
    let is_recommendation = sel.committed.codec == DraftCodec::Auto
        && sel.resolved.as_ref().is_some_and(|r| r.recommended);
    let per_game = sel.remembered && !is_recommendation && rec.tone == Tone::Ok;
    let spec_groups = |r: &Resolved| {
        let mut groups = vec![
            resolution_label(r.height),
            format!("{} fps", r.fps),
            lo::format_bitrate(r.bitrate_kbps),
        ];
        if let Some(codec) = r.codec {
            groups.push(codec.label().to_owned());
        }
        groups
    };
    let (groups, chosen_by) = match &sel.resolved {
        None => (Vec::new(), None),
        Some(_) if prefs_failed => (
            vec!["Your stream settings didn't load".to_owned()],
            Some("(Play lets the server choose)".to_owned()),
        ),
        // The account's own default is the server's pick: name it.
        Some(r) if plan.one_click && plan.picks_account_default => {
            (spec_groups(r), Some("(your default)".to_owned()))
        }
        Some(_) if plan.one_click => (
            vec!["Default settings".to_owned()],
            Some("(chosen by the server at launch)".to_owned()),
        ),
        Some(r) => (
            spec_groups(r),
            r.codec
                .is_none()
                .then(|| "(codec chosen by the server)".to_owned()),
        ),
    };
    let one_click_text = match plan.locked {
        Some(Lock::Forced) => Some("This game's settings are fixed by an admin.".to_owned()),
        Some(Lock::Overrides) => Some("An admin has disabled user profile overrides.".to_owned()),
        _ => rec_label
            .as_ref()
            .map(|label| format!("The recommendation here is {label}.")),
    };
    let note = if per_game {
        match &rec_label {
            Some(label) => format!("Your last settings for this game. Recommended here: {label}."),
            None => "Your last settings for this game.".to_owned(),
        }
    } else {
        match one_click_text.filter(|_| plan.one_click && rec.tone == Tone::Ok) {
            Some(text) => text,
            None => rec.text.clone(),
        }
    };
    let line = StreamSettings {
        placeholder: groups
            .is_empty()
            .then(|| "Checking this device…".to_owned()),
        groups,
        chosen_by,
        action: if prefs_failed {
            SettingsAction::RetryPreferences
        } else {
            SettingsAction::Change {
                enabled: plan.locked.is_none(),
            }
        },
        tone: rec.tone,
        note,
        dead_end: sel.dead_end,
        per_game,
        use_recommended: recommended.filter(|_| per_game).map(|(height, fps)| {
            format!("Use recommended ({} · {fps} fps)", resolution_label(height))
        }),
    };
    (line, Some(sel))
}

// --- the launch options panel ------------------------------------------------------------------

/// The panel's state on the model while it is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OptionsUi {
    pub app_id: Uuid,
    /// The draft the columns work on; nothing reads it once the panel closes (Cancel is free).
    pub draft: Draft,
}

/// A default the person set whose answer the page does not show yet (as a favourite toggle).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDefault {
    /// What the page shows as the default.
    pub shown: Option<String>,
    /// Only the answer to the latest change counts.
    pub seq: u64,
    /// The runtime's publish count at the answer; the entry expires at the first publish after.
    pub answered_at: Option<u64>,
}

/// What the panel is drawn from, beside the selection.
pub struct PanelInput<'a> {
    pub app_name: &'a str,
    pub selection: &'a Selection,
    pub draft: &'a Draft,
    pub preferences: &'a AccountResource<ProfilePreferences>,
    /// The default the page shows (an unanswered change included).
    pub default_shown: Option<&'a str>,
    pub can_play: bool,
    pub launching: bool,
    pub notice: Option<&'a str>,
    /// What decodes PyroWave here (`GameInput::pyrowave`).
    pub pyrowave: crate::device::PyroWaveDecoder,
}

/// The panel for the draft (`LaunchOptions.tsx` over `useLaunchDraft`).
pub fn launch_panel(input: &PanelInput<'_>) -> LaunchPanel {
    let sel = input.selection;
    let space = &sel.model.space;
    let pinned = sel.model.pinned_profile_id.is_some();
    let verdict = lo::verdict(space, input.draft, sel.model.measured);
    // Play waits on a read that can change what it sends (the preferences Change asked for, or a
    // default being saved).
    let checking = matches!(
        input.preferences.status,
        AccountStatus::Loading | AccountStatus::Saving
    );
    let play_label = if input.launching {
        "Starting…"
    } else if checking {
        "Checking…"
    } else {
        "Play now"
    };
    let resolved = lo::resolve(space, input.draft);
    let target = sel
        .model
        .pinned_profile_id
        .clone()
        .or_else(|| resolved.as_ref().map(|r| r.profile_id.clone()));
    let is_default = target.is_some() && target.as_deref() == input.default_shown;
    let overrides_allowed = input
        .preferences
        .value
        .as_ref()
        .is_some_and(|prefs| prefs.user_overrides_allowed != Some(false));
    let default_enabled = !is_default
        && overrides_allowed
        && !pinned
        && sel.plan.locked.is_none()
        && input.preferences.status != AccountStatus::Saving
        && resolved.is_some();
    LaunchPanel {
        app_name: input.app_name.to_owned(),
        spec: lo::launch_spec(space, input.draft),
        columns: {
            let mut columns = lo::option_columns(space, input.draft, pinned);
            if let Some(last) = columns.codec.last_mut() {
                *last = lo::pyrowave_row_for(
                    input.pyrowave.ready(),
                    sel.model.pyrowave.as_ref(),
                    input.draft.pyrowave,
                );
            }
            columns
        },
        verdict: verdict.clone(),
        play_label: play_label.to_owned(),
        play_enabled: input.can_play && verdict.tone != Tone::Off && !input.launching && !checking,
        play_busy: input.launching || checking,
        default_label: if is_default {
            "Your default".to_owned()
        } else {
            "Set as default".to_owned()
        },
        default_enabled,
        default_hint: (default_enabled && input.draft.codec != DraftCodec::Auto)
            .then(|| "Your default keeps the profile; the codec stays Auto.".to_owned()),
        notice: input.notice.map(str::to_owned),
    }
}

// --- the facts ---------------------------------------------------------------------------------

/// "Racing, Sports · Gravel Works · 2023": the first two genres, the developer, the release year
/// (the first four digits in the store's text), whichever are known.
pub fn meta_line(item: &LibraryItem) -> Option<String> {
    let genres = item
        .genres
        .iter()
        .take(2)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let year = item.details.release_date.as_deref().and_then(|text| {
        let bytes = text.as_bytes();
        (0..bytes.len().saturating_sub(3))
            .find(|&at| bytes[at..at + 4].iter().all(u8::is_ascii_digit))
            .map(|at| text[at..at + 4].to_owned())
    });
    let parts: Vec<String> = [Some(genres), item.details.developer.clone(), year]
        .into_iter()
        .flatten()
        .filter(|part| !part.is_empty())
        .collect();
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// The play history's three figures for a title played before.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct HistoryStats {
    /// "yesterday".
    pub last_played: String,
    /// "11 h".
    pub total: String,
    pub sessions: u64,
}

/// About: the description, the genres, and the credits the store gave.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct About {
    pub description: Option<String>,
    pub genres: Vec<String>,
    /// ("Developer", "Gravel Works"), …: only the ones known.
    pub credits: Vec<(String, String)>,
}

/// The credits (`Credits`): developer, publisher (when it is not the developer), release date,
/// controller support ("Full support" for `full`).
pub fn credits(details: &AppDetails) -> Vec<(String, String)> {
    let publisher = details
        .publisher
        .clone()
        .filter(|publisher| Some(publisher) != details.developer.as_ref());
    let controller = details
        .controller_support
        .as_deref()
        .map(|support| match support {
            "full" => "Full support".to_owned(),
            "partial" => "Partial".to_owned(),
            other => other.to_owned(),
        });
    [
        ("Developer", details.developer.clone()),
        ("Publisher", publisher),
        ("Released", details.release_date.clone()),
        ("Controller", controller),
    ]
    .into_iter()
    .filter_map(|(key, value)| {
        value
            .filter(|value| !value.is_empty())
            .map(|value| (key.to_owned(), value))
    })
    .collect()
}

/// More like this (`moreLikeThis`): the library's games, this one aside, sharing at least one of
/// its genres that says something ([`BROAD`] ones do not count), the most shared first, ties in
/// library order (the control API serves no popularity rank), [`RELATED_SIZE`] at most.
pub fn more_like_this<'a>(items: &'a [LibraryItem], app: &LibraryItem) -> Vec<&'a LibraryItem> {
    if app.genres.is_empty() {
        return Vec::new();
    }
    let mut scored: Vec<(usize, &LibraryItem)> = items
        .iter()
        .filter(|item| item.kind == LibraryItemKind::Game && item.id != app.id)
        .map(|item| {
            let shared = item
                .genres
                .iter()
                .filter(|genre| app.genres.contains(genre) && !BROAD.contains(&genre.as_str()))
                .count();
            (shared, item)
        })
        .filter(|(shared, _)| *shared > 0)
        .collect();
    // Stable: equal counts keep the library's order.
    scored.sort_by_key(|(shared, _)| std::cmp::Reverse(*shared));
    scored
        .into_iter()
        .take(RELATED_SIZE)
        .map(|(_, item)| item)
        .collect()
}

// --- the page ----------------------------------------------------------------------------------

/// What a game page is drawn from.
pub struct GameInput<'a> {
    pub app_id: Uuid,
    pub library: &'a LibraryState,
    /// Core's cache entry for this app's menu, if it was ever asked for.
    pub profiles: Option<&'a AppProfiles>,
    pub preferences: &'a AccountResource<ProfilePreferences>,
    pub history: &'a AccountResource<Vec<PlayHistoryEntry>>,
    pub pending: &'a HashMap<Uuid, PendingFavourite>,
    /// core's `can_start_sessions`: without it there is no Play, and one notice says why.
    pub can_play: bool,
    /// A launch is out, or a session is on screen (the launch guard): Play is off.
    pub launching: bool,
    pub form: crate::device::Form,
    pub notice: Option<String>,
    /// What this device decodes (the launch options' codec column).
    pub codecs: CodecMap,
    /// What decodes PyroWave here: the launch options offer Ultra-low latency only when ready.
    pub pyrowave: crate::device::PyroWaveDecoder,
    /// This game's own last settings on this device.
    pub remembered: Option<&'a Remembered>,
    /// The launch options panel's draft, while it is open over this page.
    pub options: Option<&'a Draft>,
    /// The default the person just set, before the server's answer is published.
    pub default_shown: Option<Option<&'a str>>,
    /// A default the server did not take.
    pub default_notice: Option<&'a str>,
    pub now_ms: i64,
}

impl GameInput<'_> {
    /// The default the page shows: one just set, else the server's.
    fn default_profile(&self) -> Option<&str> {
        match self.default_shown {
            Some(shown) => shown,
            None => self
                .preferences
                .value
                .as_ref()
                .and_then(|prefs| prefs.default_profile_id.as_deref()),
        }
    }
}

fn placeholder_page(input: &GameInput<'_>, status: GameStatus, name: &str) -> Game {
    Game {
        app_id: input.app_id,
        name: name.to_owned(),
        status,
        art: None,
        logo: None,
        meta: None,
        history_line: None,
        favourite: false,
        can_launch: false,
        cannot_play: None,
        play_label: "Play".to_owned(),
        play_enabled: false,
        play_busy: false,
        settings: stream_settings(None, input.preferences, &AppDetails::default()),
        history: None,
        about: None,
        related: None,
        options_open: false,
        options: None,
        notice: None,
    }
}

/// The game page for what has loaded.
pub fn game_page(input: &GameInput<'_>) -> Game {
    let items = match input.library {
        LibraryState::Unloaded | LibraryState::Loading => {
            return placeholder_page(input, GameStatus::Loading, "Loading…");
        }
        LibraryState::Failed => {
            return placeholder_page(input, GameStatus::Failed, "Your library didn't load");
        }
        LibraryState::Ready { items, .. } => items,
    };
    let Some(item) = items.iter().find(|item| item.id == input.app_id) else {
        return placeholder_page(
            input,
            GameStatus::Missing,
            "This game is not in your library",
        );
    };
    let played = input
        .history
        .value
        .as_deref()
        .and_then(|entries| entries.iter().find(|entry| entry.app_id == item.id));
    let (settings, selection) = settings_line(&SettingsInput {
        profiles: input.profiles,
        preferences: input.preferences,
        details: &item.details,
        codecs: input.codecs,
        remembered: input.remembered,
        default_shown: input.default_shown,
    });
    // The panel draws only over a page whose selection has answered.
    let options = input
        .options
        .zip(selection.as_ref())
        .map(|(draft, selection)| {
            Box::new(launch_panel(&PanelInput {
                app_name: &item.name,
                selection,
                draft,
                preferences: input.preferences,
                default_shown: input.default_profile(),
                can_play: input.can_play,
                launching: input.launching,
                notice: input.default_notice,
                pyrowave: input.pyrowave,
            }))
        });
    let options_open = options.is_some();
    let favourite = input
        .pending
        .get(&item.id)
        .map_or(item.favourite, |pending| pending.shown);
    let description = Some(item.description.trim().to_owned()).filter(|text| !text.is_empty());
    let credits = credits(&item.details);
    let about =
        (description.is_some() || !item.genres.is_empty() || !credits.is_empty()).then(|| About {
            description,
            genres: item.genres.clone(),
            credits,
        });
    let related = more_like_this(items, item);
    Game {
        app_id: item.id,
        name: item.name.clone(),
        status: GameStatus::Ready,
        art: hero_art(item.cover_url.as_deref(), item.hero_url.as_deref()),
        logo: logo_art(item.logo_url.as_deref()),
        meta: meta_line(item),
        history_line: played.map(|play| {
            format!(
                "Last played {} · {}",
                relative_day(play.last_played_at_unix_ms, input.now_ms),
                hours_label(play.total_seconds)
            )
        }),
        favourite,
        can_launch: input.can_play,
        cannot_play: (!input.can_play).then(|| crate::notes::cannot_play_yet(input.form)),
        play_label: if input.launching {
            "Starting…".to_owned()
        } else {
            "Play".to_owned()
        },
        play_enabled: input.can_play && !input.launching && !settings.dead_end,
        play_busy: input.launching,
        settings,
        history: played.map(|play| HistoryStats {
            last_played: relative_day(play.last_played_at_unix_ms, input.now_ms),
            total: hours_label(play.total_seconds),
            sessions: play.sessions,
        }),
        about,
        // Under the launch options panel More like this is not drawn (the page is inert).
        related: (!related.is_empty() && !options_open).then(|| Rail {
            kind: RailKind::Related,
            title: RailKind::Related.title().to_owned(),
            count: None,
            loading: false,
            tiles: related
                .into_iter()
                .map(|other| HomeTile {
                    app_id: other.id,
                    name: other.name.clone(),
                    art: tile_art(other.cover_url.as_deref(), other.hero_url.as_deref()),
                    kicker: None,
                    lines: Vec::new(),
                    session_id: None,
                })
                .collect(),
        }),
        options_open,
        options,
        notice: input.notice.clone(),
    }
}

// --- the page's geometry -----------------------------------------------------------------------

/// The hero band's height: the art, and over it Back, the title, the facts, Play, the settings
/// line, its note and the history line.
pub const HERO_H: f32 = 400.0;
/// Between the hero and the body, and between the body's rows (`s6`).
pub const SECTION_GAP: f32 = 24.0;
/// The body's two sections side by side (Your history, About) are at least this wide each.
pub const SECTION_MIN_W: f32 = 300.0;

// --- on the model ------------------------------------------------------------------------------

/// The game page's state on the model.
#[derive(Debug, Default)]
pub(super) struct GameUi {
    /// When the profile preferences were last asked for (Unix ms).
    preferences_at: Option<i64>,
    /// When the play history was last asked for by a game page (Unix ms).
    history_at: Option<i64>,
    /// The launch options panel, while it is open over an app's page.
    pub(super) options: Option<OptionsUi>,
    /// The element focused last on each route (a library tile, a game page's control), given
    /// focus back when the route comes back (Back from a game page). Home keeps its own.
    pub(super) focus: HashMap<Route, String>,
    /// Each game's own last settings on this device, for this sign-in.
    pub(super) remembered: HashMap<Uuid, Remembered>,
    /// A default the person set that the published preferences do not show yet.
    pending_default: Option<PendingDefault>,
    /// The last default change's sequence number.
    default_seq: u64,
    /// A default the server did not take, said in the panel.
    default_notice: Option<String>,
}

impl GameUi {
    /// A sign-in starts over: the throttles, each game's own settings and any default in flight
    /// belong to the account that was signed in.
    pub(super) fn signed_in_again(&mut self) {
        self.preferences_at = None;
        self.history_at = None;
        self.remembered.clear();
        self.pending_default = None;
        self.default_notice = None;
        self.options = None;
    }
}

impl AppModel {
    /// What this device decodes, for the launch options' codec column: what the capability
    /// report advertised once one has been built (it withholds HEVC on the stock plugin, #116, so
    /// the column must not offer it either), else what the decoders are known to decode.
    fn codecs(&self) -> CodecMap {
        let known = self.device.decoders().known_codecs();
        self.runtime()
            .and_then(|runtime| runtime.snapshot().advertised)
            .unwrap_or(known)
    }

    /// The game page for `app_id` in the published state.
    pub(super) fn game_screen(&self, state: &PlayerState, app_id: Uuid) -> Game {
        let mut game = self.game_page_of(state, app_id);
        // A live session of this game (U9): Play continues it, whatever its settings say.
        let live = self.continue_target_of(state, app_id).is_some();
        if live && !game.play_busy && game.can_launch {
            game.play_label = super::lifecycle::CONTINUE_PLAYING.to_owned();
            game.play_enabled = true;
        }
        game
    }

    fn game_page_of(&self, state: &PlayerState, app_id: Uuid) -> Game {
        game_page(&GameInput {
            app_id,
            library: &state.library,
            profiles: state.app_profiles.get(&app_id),
            preferences: &state.account.profile_preferences,
            history: &state.account.play_history,
            pending: &self.library.pending,
            can_play: self.can_play,
            launching: self.launch_refused().is_some(),
            form: self.form(),
            notice: self.library.notice.clone(),
            codecs: self.codecs(),
            pyrowave: self.device.pyrowave_decoder(),
            remembered: self.game.remembered.get(&app_id),
            options: self
                .game
                .options
                .as_ref()
                .filter(|options| options.app_id == app_id)
                .map(|options| &options.draft),
            default_shown: self
                .game
                .pending_default
                .as_ref()
                .map(|pending| pending.shown.as_deref()),
            default_notice: self.game.default_notice.as_deref(),
            now_ms: self.clock.unix_ms(),
        })
    }

    /// The selection on `app_id`'s page now, once its menu and the preferences have answered.
    fn game_selection(&self, app_id: Uuid) -> Option<Selection> {
        let runtime = self.runtime()?;
        let state = runtime.snapshot().state;
        let LibraryState::Ready { items, .. } = &state.library else {
            return None;
        };
        let item = items.iter().find(|item| item.id == app_id)?;
        settings_line(&SettingsInput {
            profiles: state.app_profiles.get(&app_id),
            preferences: &state.account.profile_preferences,
            details: &item.details,
            codecs: self.codecs(),
            remembered: self.game.remembered.get(&app_id),
            default_shown: self
                .game
                .pending_default
                .as_ref()
                .map(|pending| pending.shown.as_deref()),
        })
        .1
    }

    /// A game page came on screen: ask for its menu, the profile preferences and the play
    /// history, each unless it was asked for within [`REFRESH_MIN_MS`] (`force`: always, a
    /// session just ended or Retry was pressed). Nothing while the frame is not on screen.
    pub(super) fn game_refresh(&mut self, app_id: Uuid, force: bool) {
        if !self.frame_showing() {
            return;
        }
        let Some(runtime) = self.runtime() else {
            return;
        };
        let now = self.clock.unix_ms();
        let stale = |at: Option<i64>| force || at.is_none_or(|at| now - at >= REFRESH_MIN_MS);
        let state = runtime.snapshot().state;
        let menu = state.app_profiles.get(&app_id);
        let menu_due = match menu {
            None => true,
            Some(entry) => {
                entry.status == AccountStatus::Failed
                    || (entry.status != AccountStatus::Loading
                        && stale(Some(entry.requested_at_unix_ms)))
            }
        };
        if menu_due {
            runtime.dispatch(PlayerAction::LoadAppProfiles {
                app_id,
                now_unix_ms: now,
            });
        }
        let preferences = &state.account.profile_preferences;
        if !matches!(
            preferences.status,
            AccountStatus::Loading | AccountStatus::Saving
        ) && (preferences.status == AccountStatus::Failed || stale(self.game.preferences_at))
        {
            self.game.preferences_at = Some(now);
            runtime.dispatch(PlayerAction::Account(AccountAction::LoadProfilePreferences));
        }
        if state.account.play_history.status != AccountStatus::Loading
            && stale(self.game.history_at)
        {
            self.game.history_at = Some(now);
            runtime.dispatch(PlayerAction::Account(AccountAction::LoadPlayHistory));
            // A session of this game still live (U9): Play becomes Continue playing.
            self.discover_sessions();
        }
    }

    /// The page's Retry: the menu, or the preferences, again now.
    pub(super) fn game_retry(&mut self, app_id: Uuid) -> Result<(), String> {
        let runtime = self.runtime().ok_or_else(|| "no runtime".to_owned())?;
        let now = self.clock.unix_ms();
        let state = runtime.snapshot().state;
        let game = self.game_screen(&state, app_id);
        match game.settings.action {
            SettingsAction::RetryProfiles => runtime.dispatch(PlayerAction::LoadAppProfiles {
                app_id,
                now_unix_ms: now,
            }),
            SettingsAction::RetryPreferences => {
                self.game.preferences_at = Some(now);
                runtime.dispatch(PlayerAction::Account(AccountAction::LoadProfilePreferences));
            }
            SettingsAction::Change { .. } => return Err("nothing to retry".into()),
        }
        Ok(())
    }

    /// The page's Play (and P): what the selection says Play sends, through the launch guard.
    /// While the page still checks (its menu or the preferences are out) Play does not wait: it
    /// sends no profile, as a tile's Play does, and the server starts its own pick.
    pub(super) fn game_play(&mut self, app_id: Uuid) -> Result<(), String> {
        // A live session of this game: Play is Continue playing (U9).
        if let Some(session_id) = self.live_session_of(app_id) {
            return self.resume_session(session_id, app_id);
        }
        let Some(selection) = self.game_selection(app_id) else {
            return self.launch_choice(app_id, LaunchChoice::ServerDefault, Remember::Unchanged);
        };
        if selection.dead_end {
            return Err("nothing on this app's menu can stream here".into());
        }
        let (choice, remember) = play_choice(&selection, None)
            .ok_or_else(|| "the selection resolves to nothing".to_owned())?;
        self.launch_choice(app_id, choice, remember)
    }

    /// A tile's Play (owner review 2026-11-25; a library, Search, Home rail or More like this
    /// tile, its `P`, ⌘Return and a controller's X): the person's default for this game, whether
    /// or not its page was ever opened. That is this game's own last settings when it has some
    /// (kept for the sign-in, as the page's Play keeps them), else no profile: the server starts
    /// its own pick, the account's default launch profile when one is set. A live session of the
    /// game is resumed instead. Goes through the launch guard; a refusal is said in a toast.
    pub(super) fn tile_play(&mut self, app_id: Uuid) -> Result<(), String> {
        let result = match self.live_session_of(app_id) {
            Some(session_id) => self.resume_session(session_id, app_id),
            None => {
                let choice = tile_choice(self.game.remembered.get(&app_id));
                self.launch_choice(app_id, choice, Remember::Unchanged)
            }
        };
        match &result {
            Ok(()) => self.loading.refused = None,
            Err(refused) => self.say_play_refused(app_id, refused),
        }
        result
    }

    /// Launch `app_id` with `choice` through the launch guard, and keep or forget this game's own
    /// settings as the web client's `play` does.
    fn launch_choice(
        &mut self,
        app_id: Uuid,
        choice: LaunchChoice,
        remember: Remember,
    ) -> Result<(), String> {
        if let Some(refused) = self.launch_refused() {
            return Err(refused.to_owned());
        }
        let actions = self
            .runtime_actions()
            .ok_or_else(|| "no runtime".to_owned())?;
        // This game's own settings change only with a launch that actually went out.
        if !(actions.launch_with)(app_id, choice) {
            return Err("the launch was not sent".into());
        }
        match remember {
            Remember::Forget => {
                self.game.remembered.remove(&app_id);
            }
            Remember::Keep(own) => {
                self.game.remembered.insert(app_id, own);
            }
            Remember::Unchanged => {}
        }
        Ok(())
    }

    /// Use recommended: back to the default selection, and forget this game's own settings.
    pub(super) fn game_use_recommended(&mut self, app_id: Uuid) -> Result<(), String> {
        self.game
            .remembered
            .remove(&app_id)
            .map(|_| ())
            .ok_or_else(|| "this game has no settings of its own".to_owned())?;
        // The button goes with the per-game state; focus stays on the line.
        self.want_focus = Some(FocusTarget::Element(
            elements::GAME_SETTINGS_CHANGE.to_owned(),
        ));
        Ok(())
    }

    /// Change: open the launch options over the game page, on the selection Play would send, and
    /// read the preferences again (Play now waits for that read). Focus goes to Play now.
    pub fn open_launch_options(&mut self, app_id: Uuid) -> Result<(), String> {
        if self.route() != Route::Game(app_id) {
            return Err("that game's page is not on screen".into());
        }
        let selection = self
            .game_selection(app_id)
            .ok_or_else(|| "the page's settings have not answered".to_owned())?;
        if selection.plan.locked.is_some() || selection.model.space.is_empty() {
            return Err("the launch options are locked".into());
        }
        self.game.options = Some(OptionsUi {
            app_id,
            draft: selection.committed,
        });
        self.game.default_notice = None;
        if let Some(runtime) = self.runtime() {
            let status = runtime.snapshot().state.account.profile_preferences.status;
            if !matches!(status, AccountStatus::Loading | AccountStatus::Saving) {
                self.game.preferences_at = Some(self.clock.unix_ms());
                runtime.dispatch(PlayerAction::Account(AccountAction::LoadProfilePreferences));
            }
        }
        // Focus lands on Play now (council round 1: the panel's way on is one press away), else
        // the selected row, else Close.
        let target = match self.screen() {
            crate::screens::Screen::Frame(frame) => match frame.page {
                crate::screens::Page::Game(game) => game.options.and_then(|panel| {
                    let columns = &panel.columns;
                    let selected = columns
                        .codec
                        .iter()
                        .chain(&columns.fps)
                        .chain(&columns.resolution)
                        .find(|row| row.selected && row.enabled)
                        .map(|row| row.id.clone());
                    panel
                        .play_enabled
                        .then(|| elements::GAME_OPTIONS_LAUNCH.to_owned())
                        .or(selected)
                }),
                _ => None,
            },
            _ => None,
        };
        self.want_focus = Some(FocusTarget::Element(
            target.unwrap_or_else(|| elements::GAME_OPTIONS_CLOSE.to_owned()),
        ));
        Ok(())
    }

    /// Close the launch options (Cancel, Close, Escape, Back, B); `true` if they were open. The
    /// draft goes with them; focus goes back to Change.
    pub fn close_launch_options(&mut self) -> bool {
        if self.game.options.take().is_none() {
            return false;
        }
        self.want_focus = Some(FocusTarget::Element(
            elements::GAME_SETTINGS_CHANGE.to_owned(),
        ));
        true
    }

    /// A row of the panel: the column takes its value and the others heal around it.
    pub(super) fn pick_launch_option(&mut self, value: RowValue) -> Result<(), String> {
        let options = self
            .game
            .options
            .clone()
            .ok_or_else(|| "the launch options are not open".to_owned())?;
        let selection = self
            .game_selection(options.app_id)
            .ok_or_else(|| "the page's settings have not answered".to_owned())?;
        let draft = options.draft;
        let (next, column) = match value {
            RowValue::Codec(codec) => (
                Draft {
                    codec,
                    pyrowave: false,
                    ..draft
                },
                lo::Column::Codec,
            ),
            RowValue::Fps(fps) => (Draft { fps, ..draft }, lo::Column::Fps),
            RowValue::Height(height) => (Draft { height, ..draft }, lo::Column::Resolution),
            RowValue::PyroWave => {
                if !(self.device.pyrowave_decoder().ready()
                    && selection
                        .model
                        .pyrowave
                        .as_ref()
                        .is_some_and(|o| o.available))
                {
                    return Err("PyroWave is not available here".into());
                }
                (
                    Draft {
                        codec: DraftCodec::Auto,
                        pyrowave: true,
                        ..draft
                    },
                    lo::Column::Codec,
                )
            }
        };
        let healed = lo::heal(&selection.model.space, next, column);
        if let Some(options) = self.game.options.as_mut() {
            options.draft = healed;
        }
        Ok(())
    }

    /// Play now: the draft, through the launch guard. The panel closes; a launch that works covers
    /// the page with the session, one that fails leaves Play as it was.
    pub(super) fn launch_from_options(&mut self) -> Result<(), String> {
        let options = self
            .game
            .options
            .clone()
            .ok_or_else(|| "the launch options are not open".to_owned())?;
        let selection = self
            .game_selection(options.app_id)
            .ok_or_else(|| "the page's settings have not answered".to_owned())?;
        let (choice, remember) = play_choice(&selection, Some(&options.draft))
            .ok_or_else(|| "the selection resolves to nothing".to_owned())?;
        self.launch_choice(options.app_id, choice, remember)?;
        self.game.options = None;
        self.want_focus = Some(FocusTarget::Element(elements::GAME_LAUNCH.to_owned()));
        Ok(())
    }

    /// Set as default: the draft's profile becomes the account's default (`PATCH
    /// /v1/me/profile-preferences`). Shown at once; only the answer to the latest change counts,
    /// and a refusal puts the old default back and says so in the panel.
    pub(super) fn set_default_profile(&mut self) -> Result<(), String> {
        let options = self
            .game
            .options
            .clone()
            .ok_or_else(|| "the launch options are not open".to_owned())?;
        let selection = self
            .game_selection(options.app_id)
            .ok_or_else(|| "the page's settings have not answered".to_owned())?;
        // As the web client's Account page: any profile on the menu, risky ones included.
        let profile_id = lo::resolve(&selection.model.space, &options.draft)
            .map(|r| r.profile_id)
            .ok_or_else(|| "that selection cannot be a default".to_owned())?;
        self.game.default_seq += 1;
        let seq = self.game.default_seq;
        self.game.pending_default = Some(PendingDefault {
            shown: Some(profile_id.clone()),
            seq,
            answered_at: None,
        });
        self.game.default_notice = None;
        let wanted = profile_id.clone();
        self.on_worker(move |player| {
            player.dispatch(PlayerAction::Account(
                AccountAction::UpdateProfilePreferences(ProfilePreferencesPatch {
                    default_profile_id: Some(FieldUpdate::Set(profile_id)),
                    steam_dialogs: None,
                }),
            ));
            Event::DefaultAnswered {
                seq,
                wanted: Some(wanted),
                now: player.default_profile(),
            }
        });
        Ok(())
    }

    /// The worker answered a default change: the page shows core's answer until the next publish
    /// (the worker publishes right after the job). An answer other than the one asked for is a
    /// refusal core rolled back, and the panel says so.
    pub(super) fn default_answered(
        &mut self,
        seq: u64,
        wanted: Option<String>,
        now: Option<Option<String>>,
    ) {
        let publishes = self
            .runtime()
            .map_or(0, |runtime| runtime.snapshot().publishes);
        let Some(pending) = self.game.pending_default.as_mut() else {
            return;
        };
        if pending.seq != seq {
            return;
        }
        pending.answered_at = Some(publishes);
        match now {
            Some(now) if now == wanted => pending.shown = now,
            Some(now) => {
                pending.shown = now;
                self.game.default_notice = Some(
                    "Couldn't save your default. The server did not take it; try again.".into(),
                );
            }
            None => {
                self.game.pending_default = None;
                self.game.default_notice = Some(
                    "Couldn't save your default. The server did not take it; try again.".into(),
                );
            }
        }
    }

    /// A publish arrived: an answered default expires at the first publish after its answer, and
    /// the server's value shows again. A re-read that locks the page takes the panel away.
    pub(super) fn follow_game(&mut self, publishes: u64) {
        if self
            .game
            .pending_default
            .as_ref()
            .is_some_and(|pending| pending.answered_at.is_some_and(|at| at < publishes))
        {
            self.game.pending_default = None;
        }
        let Some(app_id) = self.game.options.as_ref().map(|options| options.app_id) else {
            return;
        };
        if self
            .game_selection(app_id)
            .is_some_and(|selection| selection.plan.locked.is_some())
        {
            self.game.options = None;
            self.want_focus = Some(FocusTarget::Element(elements::GAME_LAUNCH.to_owned()));
        }
    }

    /// Remember `id` as the element focused on the route on screen, when it is one of that
    /// page's own (a library tile, a game page control): Back gives focus back to it.
    pub(super) fn note_route_focus(&mut self, id: &str) {
        // The panel's rows close with it: never a place to come back to. Checked on the id as
        // pressed, before Play now is read as the page's Play (#106 re-review: Change stays
        // remembered).
        if id.starts_with("game.options.") {
            return;
        }
        let route = self.route();
        let id = pressed_control(id);
        let id = id.as_str();
        let ours = match route {
            Route::Library | Route::Search => id.starts_with("library.app."),
            // The panel's rows close with it: never a place to come back to.
            Route::Game(_) => id.starts_with("game.") && !id.starts_with("game.options."),
            Route::Home | Route::Account => false,
        };
        if ours {
            self.game.focus.insert(route, id.to_owned());
        }
    }

    /// A route other than Home came on screen: focus goes back to the element focused there last,
    /// if it is still drawn and enabled; on a game page with nothing remembered, to Play, so one
    /// press plays. Otherwise it stays on the nav item.
    pub(super) fn restore_route_focus(&mut self) {
        let route = self.route();
        let screen = self.screen();
        let listed = crate::elements::elements(&screen);
        let usable = |id: &str| listed.iter().any(|e| e.id == id && e.enabled);
        let remembered = self.game.focus.get(&route).filter(|id| usable(id)).cloned();
        let target = remembered.or_else(|| match route {
            Route::Game(_) => Some(elements::GAME_LAUNCH)
                .filter(|id| usable(id))
                .map(str::to_owned),
            // Search enters on its field (§3.3), as Back to it does.
            Route::Search => Some(elements::LIBRARY_SEARCH)
                .filter(|id| usable(id))
                .map(str::to_owned),
            _ => None,
        });
        if let Some(id) = target {
            self.library.scroll = Some(ScrollRequest::Reveal(id.clone()));
            self.want_focus = Some(FocusTarget::Element(id));
        }
    }

    /// A fresh entry to `route` (a tile, a nav item, the palette; not Back or Forward): what was
    /// focused there before is forgotten, so a game page arrives on Play.
    pub(super) fn forget_route_focus(&mut self, route: Route) {
        if matches!(route, Route::Game(_)) {
            self.game.focus.remove(&route);
        }
    }

    /// A new runtime: nothing of a game page carries over from another server.
    pub(super) fn reset_game(&mut self) {
        self.game = GameUi::default();
    }
}

/// The control a press on `id` leaves focus on, to come back to (#106): a tile's Play is its tile
/// (a library, Home rail or More like this tile: the Play is drawn only on a focused or hovered
/// tile), the launch options' Play the page's Play (the panel closes with the launch); any other
/// control itself.
pub(super) fn pressed_control(id: &str) -> String {
    match elements::Target::parse(id) {
        Some(elements::Target::Launch(app_id)) => elements::app_open(app_id),
        Some(elements::Target::HomeTileLaunch(kind, app_id)) => elements::home_tile(kind, app_id),
        Some(elements::Target::Fixed(elements::GAME_OPTIONS_LAUNCH)) => {
            elements::GAME_LAUNCH.to_owned()
        }
        _ => id.to_owned(),
    }
}

#[cfg(test)]
#[path = "game_tests.rs"]
mod tests;
