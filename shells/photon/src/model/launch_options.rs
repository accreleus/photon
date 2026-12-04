//! The launch options panel (U6): what a game page's Change opens, after the Quasar web client's
//! launch options (`launchOptions.ts`, `home/launchOptionRules.ts`, `home/useLaunchDraft.ts`,
//! `home/LaunchOptions.tsx`, `game/launchPlan.ts`, `game/useGamePage.ts`). Pure: every rule here is
//! a function of the app's menu (`GET /v1/me/profiles?app_id=`, core's `AppProfiles`), the profile
//! preferences, the app's pin and what this device decodes; the model holds the panel's state
//! (`model::game`) and the view draws it (`game_view.rs`).
//!
//! What the web client does, and what this keeps:
//!
//! - **The option space** ([`build_option_space`]) is derived from the server's launch profiles
//!   and nothing else: the Auto codec has one row per profile (its nominal size and rate, the
//!   profile's own verdict, the server's recommendation), and each codec this device decodes has
//!   one row per profile's first rung in that codec, deduplicated by size and rate (the profile
//!   whose own nominal matches wins, so the `profile_id` sent is the chain that actually streams).
//! - **Three columns** ([`option_columns`]): Codec, Frame rate, Resolution. Every frame rate and
//!   resolution any codec offers stays listed; one the chosen codec cannot reach is shown disabled
//!   and says why, as is an ineligible row (its reason in place of its spec line). A risky row is
//!   selectable and carries its reason and the Risky tag; the recommended row the Recommended tag.
//! - **The cascade** ([`heal`]): changing the codec keeps the frame rate and resolution where the
//!   new codec has them, else the nearest rate and the recommended (else the tallest selectable)
//!   resolution; choosing a resolution the rate cannot reach moves the rate instead.
//! - **The verdict line** ([`verdict`]): the server's reason when it gave one, else what the
//!   choice needs against the measured network.
//! - **Auto codec** sends no codec: the host picks, and the hint says what it lands on here.
//! - **What Play sends** ([`launch_plan`]): no profile wherever the server's own pick streams here
//!   (the library's and Home's one press); otherwise the selection's profile, and its codec when
//!   one was chosen.
//!
//! The fifth codec, Ultra-low latency (PyroWave), is the profile's `pyrowave` entry (amendment
//! 58, [`PyroWaveOffer`]): enabled when the server says it is available and this device plays
//! PyroWave over WebTransport (the platform's PyroWave decoder, `device::PyroWaveDecoder`, which
//! folds in core's `WEBTRANSPORT_CLAIMS` switch), else disabled with the reason. Picking it keeps
//! the Auto rows' rate and resolution and sends `pyrowave: true` with no codec (OF2-P). Without a
//! decoder here the row is listed, disabled, and says this app does not have it yet. Reason
//! copy says "this device" where the web client says "this browser".

use quasar_client_core::capability::CodecMap;
use quasar_client_core::player::{
    AppDetails, PlayerCodec, ProfileOption, ProfilePreferences, ProfileRung,
};

use super::game::Tone;

// --- the vocabulary ----------------------------------------------------------------------------

/// The codec column's choices (`DraftCodec`, without PyroWave: see the module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum DraftCodec {
    /// The host picks, best first (no codec sent).
    Auto,
    H264,
    Hevc,
    Av1,
}

/// The catalogue's codec order (`CODEC_ORDER`).
const CODEC_ORDER: [DraftCodec; 3] = [DraftCodec::H264, DraftCodec::Hevc, DraftCodec::Av1];

impl DraftCodec {
    /// "Auto", "H.264", "HEVC", "AV1" (`codecLabel`).
    pub fn label(self) -> &'static str {
        match self {
            DraftCodec::Auto => "Auto",
            DraftCodec::H264 => "H.264",
            DraftCodec::Hevc => "HEVC",
            DraftCodec::Av1 => "AV1",
        }
    }

    /// The element-id spelling: `auto`, `h264`, `hevc`, `av1`.
    pub fn slug(self) -> &'static str {
        match self {
            DraftCodec::Auto => "auto",
            DraftCodec::H264 => "h264",
            DraftCodec::Hevc => "hevc",
            DraftCodec::Av1 => "av1",
        }
    }

    pub fn from_slug(slug: &str) -> Option<DraftCodec> {
        [
            DraftCodec::Auto,
            DraftCodec::H264,
            DraftCodec::Hevc,
            DraftCodec::Av1,
        ]
        .into_iter()
        .find(|codec| codec.slug() == slug)
    }

    /// core's codec, `None` for Auto.
    pub fn player(self) -> Option<PlayerCodec> {
        match self {
            DraftCodec::Auto => None,
            DraftCodec::H264 => Some(PlayerCodec::H264),
            DraftCodec::Hevc => Some(PlayerCodec::H265),
            DraftCodec::Av1 => Some(PlayerCodec::Av1),
        }
    }

    fn of(codec: &PlayerCodec) -> DraftCodec {
        match codec {
            PlayerCodec::H264 => DraftCodec::H264,
            PlayerCodec::H265 => DraftCodec::Hevc,
            PlayerCodec::Av1 => DraftCodec::Av1,
        }
    }

    fn decodable(self, caps: CodecMap) -> bool {
        match self {
            DraftCodec::Auto => true,
            DraftCodec::H264 => caps.h264,
            DraftCodec::Hevc => caps.hevc,
            DraftCodec::Av1 => caps.av1,
        }
    }

    /// What choosing this codec buys (`codecBasis`).
    pub fn basis(self) -> &'static str {
        match self {
            DraftCodec::Auto => {
                "Your host picks the codec, best first, and falls back to one this device can decode."
            }
            DraftCodec::H264 => {
                "H.264 plays on every device and needs the most bandwidth of the three."
            }
            DraftCodec::Hevc => {
                "HEVC gives you the same picture as H.264 for noticeably less bandwidth."
            }
            DraftCodec::Av1 => {
                "AV1 is the most efficient of the three, and the newest — decoding it can work this device harder."
            }
        }
    }
}

/// One selection of the cascade: codec, then frame rate, then resolution (by height).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Draft {
    pub codec: DraftCodec,
    pub fps: u32,
    pub height: u32,
    /// Ultra-low latency (PyroWave) is picked: `codec` is then Auto, whose rows it streams.
    pub pyrowave: bool,
}

/// A verdict, per profile or per rung.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum Eligibility {
    Eligible,
    Risky,
    Ineligible,
}

/// One server reason: its stable code and its operator-facing message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    pub code: String,
    pub message: String,
}

fn reasons_of(codes: &[String], messages: &[String]) -> Vec<Reason> {
    let count = codes.len().max(messages.len());
    (0..count)
        .map(|at| Reason {
            code: codes.get(at).cloned().unwrap_or_default(),
            message: messages.get(at).cloned().unwrap_or_default(),
        })
        .collect()
}

fn rung_eligibility(rung: &ProfileRung) -> Eligibility {
    if rung.risky {
        Eligibility::Risky
    } else if rung.eligible {
        Eligibility::Eligible
    } else {
        Eligibility::Ineligible
    }
}

/// A profile's own verdict as the server gave it: core keeps a `risky` profile `risky` (and may
/// resolve `eligible` from its rungs, ACC-141), which is what the panel shows.
fn profile_eligibility(profile: &ProfileOption) -> Eligibility {
    if profile.risky {
        Eligibility::Risky
    } else if profile.eligible {
        Eligibility::Eligible
    } else {
        Eligibility::Ineligible
    }
}

// --- the option space --------------------------------------------------------------------------

/// One real (codec, size, rate) combination the menu offers.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    /// The rung's own codec: the column's for an explicit codec, the previewed one for Auto.
    codec: DraftCodec,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_kbps: u32,
    /// The launch profile to send.
    profile_id: String,
    eligibility: Eligibility,
    reasons: Vec<Reason>,
    /// Auto rows only: the server's recommendation.
    recommended: bool,
}

/// Everything the panel derives from one menu, already intersected with this device's decoders.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OptionSpace {
    /// The codec column: Auto, then each codec the menu offers and this device decodes.
    pub codecs: Vec<DraftCodec>,
    entries: Vec<(DraftCodec, Vec<Entry>)>,
}

impl OptionSpace {
    fn entries(&self, codec: DraftCodec) -> &[Entry] {
        self.entries
            .iter()
            .find(|(c, _)| *c == codec)
            .map_or(&[], |(_, entries)| entries.as_slice())
    }

    /// Whether any profile is on the menu at all.
    pub fn is_empty(&self) -> bool {
        self.entries(DraftCodec::Auto).is_empty()
    }
}

fn ordered(profile: &ProfileOption) -> Vec<&ProfileRung> {
    let mut rungs: Vec<&ProfileRung> = profile.rungs.iter().collect();
    rungs.sort_by_key(|rung| rung.position);
    rungs
}

/// The option space for a menu (`buildOptionSpace`). `caps` is what this device decodes.
pub fn build_option_space(profiles: &[ProfileOption], caps: CodecMap) -> OptionSpace {
    let decodes = |rung: &ProfileRung| {
        rung.codec
            .as_ref()
            .is_some_and(|codec| DraftCodec::of(codec).decodable(caps))
    };
    let auto: Vec<Entry> = profiles
        .iter()
        .map(|profile| {
            let rungs = ordered(profile);
            let top = rungs
                .iter()
                .find(|rung| rung_eligibility(rung) != Eligibility::Ineligible && decodes(rung))
                .or_else(|| rungs.first())
                .copied();
            // The server's walk takes H.264 whenever it reaches it, so without H.264 here Auto
            // lands on the first allowed rung.
            let allowed = rungs
                .iter()
                .find(|rung| rung_eligibility(rung) != Eligibility::Ineligible)
                .copied();
            let undecodable = !caps.h264 && allowed.is_some_and(|rung| !decodes(rung));
            let preview = if undecodable { allowed } else { top };
            // The nominal is the profile's advertised size; a menu without one (an adapter that
            // does not say) falls back to the previewed rung's.
            let nominal = profile.nominal;
            let (width, height, fps, bitrate_kbps) = if nominal.height > 0 && nominal.fps > 0 {
                (
                    nominal.width,
                    nominal.height,
                    nominal.fps,
                    nominal.bitrate_kbps,
                )
            } else {
                preview.map_or((0, 0, 0, 0), |rung| {
                    (rung.width, rung.height, rung.fps, rung.bitrate_kbps)
                })
            };
            let mut reasons = reasons_of(&profile.reason_codes, &profile.reasons);
            if undecodable {
                reasons.insert(
                    0,
                    Reason {
                        code: "codec_not_supported".to_owned(),
                        message: String::new(),
                    },
                );
            }
            Entry {
                codec: preview
                    .and_then(|rung| rung.codec.as_ref())
                    .map_or(DraftCodec::H264, DraftCodec::of),
                width,
                height,
                fps,
                bitrate_kbps,
                profile_id: profile.id.clone(),
                eligibility: if undecodable {
                    Eligibility::Ineligible
                } else {
                    profile_eligibility(profile)
                },
                reasons,
                recommended: profile.recommended && !undecodable,
            }
        })
        .collect();
    let mut codecs = vec![DraftCodec::Auto];
    let mut entries = vec![(DraftCodec::Auto, auto)];
    for codec in CODEC_ORDER {
        if !codec.decodable(caps) {
            continue;
        }
        // Deduplicate by (width, height, fps), crediting the natural chain (its own nominal is
        // this rung), else the first seen.
        let mut found: Vec<(Entry, bool)> = Vec::new();
        for profile in profiles {
            let Some(rung) = ordered(profile)
                .into_iter()
                .find(|rung| rung.codec.as_ref().map(DraftCodec::of) == Some(codec))
            else {
                continue;
            };
            let natural = profile.nominal.height == rung.height && profile.nominal.fps == rung.fps;
            let entry = Entry {
                codec,
                width: rung.width,
                height: rung.height,
                fps: rung.fps,
                bitrate_kbps: rung.bitrate_kbps,
                profile_id: profile.id.clone(),
                eligibility: rung_eligibility(rung),
                reasons: reasons_of(&rung.reason_codes, &rung.reasons),
                recommended: false,
            };
            match found.iter_mut().find(|(seen, _)| {
                (seen.width, seen.height, seen.fps) == (rung.width, rung.height, rung.fps)
            }) {
                Some((seen, seen_natural)) => {
                    if !*seen_natural && natural {
                        *seen = entry;
                        *seen_natural = true;
                    }
                }
                None => found.push((entry, natural)),
            }
        }
        if found.is_empty() {
            continue;
        }
        codecs.push(codec);
        entries.push((codec, found.into_iter().map(|(entry, _)| entry).collect()));
    }
    OptionSpace { codecs, entries }
}

/// Every frame rate any codec offers, ascending (`fpsUniverse`).
pub fn fps_universe(space: &OptionSpace) -> Vec<u32> {
    let mut all: Vec<u32> = space
        .entries
        .iter()
        .flat_map(|(_, entries)| entries.iter().map(|entry| entry.fps))
        .collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// The frame rates `codec` has an entry for, eligible or not (`availableFps`).
pub fn available_fps(space: &OptionSpace, codec: DraftCodec) -> Vec<u32> {
    let mut all: Vec<u32> = space.entries(codec).iter().map(|e| e.fps).collect();
    all.sort_unstable();
    all.dedup();
    all
}

/// Every height any codec offers with a representative width, tallest first
/// (`resolutionUniverse`).
fn resolution_universe(space: &OptionSpace) -> Vec<(u32, u32)> {
    let mut seen: Vec<(u32, u32)> = Vec::new();
    for (_, entries) in &space.entries {
        for entry in entries {
            if !seen.iter().any(|(height, _)| *height == entry.height) {
                seen.push((entry.height, entry.width));
            }
        }
    }
    seen.sort_by_key(|(height, _)| std::cmp::Reverse(*height));
    seen
}

/// One row of the resolution column for a codec and rate: always present for every height.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolutionRow {
    pub height: u32,
    pub width: u32,
    /// A profile offers this codec, height and rate at all.
    pub available: bool,
    /// Available and not ineligible: what a press may select.
    pub selectable: bool,
    pub eligibility: Option<Eligibility>,
    pub reasons: Vec<Reason>,
    pub recommended: bool,
    pub bitrate_kbps: Option<u32>,
    pub profile_id: Option<String>,
    /// The rung's own codec (for Auto, what this row lands on).
    pub entry_codec: Option<DraftCodec>,
}

/// The resolution column for `codec` at `fps` (`availableResolutions`).
pub fn available_resolutions(
    space: &OptionSpace,
    codec: DraftCodec,
    fps: u32,
) -> Vec<ResolutionRow> {
    let entries = space.entries(codec);
    resolution_universe(space)
        .into_iter()
        .map(|(height, width)| {
            match entries
                .iter()
                .find(|entry| entry.height == height && entry.fps == fps)
            {
                None => ResolutionRow {
                    height,
                    width,
                    available: false,
                    selectable: false,
                    eligibility: None,
                    reasons: Vec::new(),
                    recommended: false,
                    bitrate_kbps: None,
                    profile_id: None,
                    entry_codec: None,
                },
                Some(entry) => ResolutionRow {
                    height,
                    width,
                    available: true,
                    selectable: entry.eligibility != Eligibility::Ineligible,
                    eligibility: Some(entry.eligibility),
                    reasons: entry.reasons.clone(),
                    recommended: entry.recommended,
                    bitrate_kbps: Some(entry.bitrate_kbps),
                    profile_id: Some(entry.profile_id.clone()),
                    entry_codec: Some(entry.codec),
                },
            }
        })
        .collect()
}

/// What committing a draft launches (`ResolvedSelection`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub profile_id: String,
    /// The codec to send: `None` for Auto (the server decides).
    pub codec: Option<DraftCodec>,
    /// What the row streams in, Auto included.
    pub entry_codec: DraftCodec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub eligibility: Eligibility,
    pub reasons: Vec<Reason>,
    pub recommended: bool,
}

/// What `draft` launches, or `None` for a combination no entry has (`resolveSelection`).
pub fn resolve(space: &OptionSpace, draft: &Draft) -> Option<Resolved> {
    let entry = space
        .entries(draft.codec)
        .iter()
        .find(|entry| entry.height == draft.height && entry.fps == draft.fps)?;
    Some(Resolved {
        profile_id: entry.profile_id.clone(),
        codec: (draft.codec != DraftCodec::Auto).then_some(entry.codec),
        entry_codec: entry.codec,
        width: entry.width,
        height: entry.height,
        fps: entry.fps,
        bitrate_kbps: entry.bitrate_kbps,
        eligibility: entry.eligibility,
        reasons: entry.reasons.clone(),
        recommended: entry.recommended,
    })
}

/// The draft to open on: Auto at `profile_id`'s row when it is not ineligible, else the first
/// row that is not, else the first, else 1080p60 (`defaultDraft`).
pub fn default_draft(space: &OptionSpace, profile_id: Option<&str>) -> Draft {
    let auto = space.entries(DraftCodec::Auto);
    let usable = |entry: &&Entry| entry.eligibility != Eligibility::Ineligible;
    let pick = auto
        .iter()
        .filter(usable)
        .find(|entry| Some(entry.profile_id.as_str()) == profile_id)
        .or_else(|| auto.iter().find(usable))
        .or_else(|| auto.first());
    match pick {
        Some(entry) => Draft {
            codec: DraftCodec::Auto,
            fps: entry.fps,
            height: entry.height,
            pyrowave: false,
        },
        None => Draft {
            codec: DraftCodec::Auto,
            fps: 60,
            height: 1080,
            pyrowave: false,
        },
    }
}

/// The value of `options` nearest `to` (ties to the first, as `reduce` does).
fn nearest(options: &[u32], to: u32) -> u32 {
    options
        .iter()
        .copied()
        .reduce(|a, b| {
            if b.abs_diff(to) < a.abs_diff(to) {
                b
            } else {
                a
            }
        })
        .unwrap_or(to)
}

/// Which column the person just touched: healing keeps it and moves the others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Column {
    Codec,
    Fps,
    Resolution,
}

/// Snap a draft back onto the menu after an edit to `edited` (`heal`). Ultra-low latency
/// (PyroWave) is the caller's to set or clear (`pick_launch_option`: picking it sets it, an
/// ordinary codec clears it); healing carries it through, so a rate or resolution change keeps it.
pub fn heal(space: &OptionSpace, draft: Draft, edited: Column) -> Draft {
    let mut fps = draft.fps;
    let height = draft.height;
    if edited == Column::Resolution {
        let reachable: Vec<u32> = fps_universe(space)
            .into_iter()
            .filter(|&f| {
                available_resolutions(space, draft.codec, f)
                    .iter()
                    .any(|row| row.height == height && row.selectable)
            })
            .collect();
        if !reachable.is_empty() && !reachable.contains(&fps) {
            fps = nearest(&reachable, fps);
        }
        return Draft {
            codec: draft.codec,
            fps,
            height,
            pyrowave: draft.pyrowave,
        };
    }
    let rates = available_fps(space, draft.codec);
    if !rates.is_empty() && !rates.contains(&fps) {
        fps = nearest(&rates, fps);
    }
    let rows = available_resolutions(space, draft.codec, fps);
    if rows
        .iter()
        .any(|row| row.height == height && row.selectable)
    {
        return Draft {
            codec: draft.codec,
            fps,
            height,
            pyrowave: draft.pyrowave,
        };
    }
    // The recommendation, then the tallest row that can actually run.
    let recommended = rows
        .iter()
        .find(|row| row.recommended && row.selectable)
        .map(|row| row.height);
    let fallback = rows
        .iter()
        .find(|row| row.selectable)
        .or_else(|| rows.first())
        .map_or(height, |row| row.height);
    Draft {
        codec: draft.codec,
        fps,
        height: recommended.unwrap_or(fallback),
        pyrowave: draft.pyrowave,
    }
}

// --- words -------------------------------------------------------------------------------------

/// "4K", "1440p", "1080p", "720p", "480p", else the height (`resolutionLabel`).
pub fn resolution_label(height: u32) -> String {
    match height {
        h if h >= 2160 => "4K".to_owned(),
        h if h >= 1440 => "1440p".to_owned(),
        h if h >= 1080 => "1080p".to_owned(),
        h if h >= 720 => "720p".to_owned(),
        h if h >= 480 => "480p".to_owned(),
        h => format!("{h}p"),
    }
}

/// kbps as "12 Mbps" or "800 Kbps", one decimal at most (`formatBitrate`).
pub fn format_bitrate(kbps: u32) -> String {
    if kbps >= 1000 {
        let tenths = (f64::from(kbps) / 100.0).round() / 10.0;
        if tenths.fract() == 0.0 {
            format!("{tenths:.0} Mbps")
        } else {
            format!("{tenths:.1} Mbps")
        }
    } else {
        format!("{kbps} Kbps")
    }
}

/// When a verdict or a row carries no reason at all (`UNEXPLAINED`).
pub const UNEXPLAINED: &str =
    "Your host flagged this option without saying why. If it won't start, pick a lower quality.";
/// What a pinned app's frozen rows say (`PINNED_NOTE`).
pub const PINNED_NOTE: &str = "Fixed by this app, it always launches at its own setting.";

/// Which severity a reason was attached to: picks its wording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Risky,
    Ineligible,
}

/// A reason code in the person's words (`REASON_COPY`): the hard wording, and the risky one when
/// it differs.
fn reason_copy(code: &str) -> Option<(&'static str, Option<&'static str>)> {
    Some(match code {
        "bandwidth_too_low" => (
            "Your connection is slower than this quality needs. Pick a lower resolution or frame rate.",
            Some("Your connection has little room to spare here, so the picture may wobble when the network dips. A lower resolution or frame rate holds steadier."),
        ),
        "rtt_too_high" => (
            "Your connection takes too long to reach the host for this quality, so the controls would feel laggy. Try a wired network, or pick a lower quality.",
            None,
        ),
        "decode_height_too_low" => (
            "This device can't decode a picture this large. Pick a lower resolution.",
            None,
        ),
        "codec_not_supported" => (
            "This device can't decode the video format this option uses. Leave the codec on Auto.",
            Some("This device can't decode the best video format here, so this starts one step lower."),
        ),
        "host_encoder_not_supported" => (
            "No host that can encode this quality is available. Pick a lower quality, or try again once a host frees up.",
            Some("Your host can't encode the best video format here, so this starts one step lower."),
        ),
        "display_refresh_unknown" => (
            "This option needs a high-refresh screen, and Quasar can't read your screen's refresh rate. A lower frame rate is the safe pick.",
            None,
        ),
        "display_refresh_too_low" => (
            "Your screen refreshes slower than this frame rate, so the extra frames never reach you. Pick a frame rate your screen can show.",
            None,
        ),
        "browser_playout_unsupported" => (
            "This option is built for the native client. In a browser it can stutter or fail to play.",
            None,
        ),
        "historical_client_performance_failed" => (
            "This device couldn't keep up with this option last time it ran. Pick a lower quality.",
            None,
        ),
        "probe_missing" => (
            "Quasar hasn't measured your network yet, so these are conservative estimates rather than a measurement.",
            None,
        ),
        "probe_stale" => (
            "Your last network measurement is out of date, so these are estimates rather than a fresh measurement.",
            None,
        ),
        _ => return None,
    })
}

/// Trim, capitalise, end with a full stop (`asSentence`).
fn as_sentence(text: &str) -> String {
    let text = text.trim();
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let head: String = first.to_uppercase().chain(chars).collect();
    if head.ends_with(['.', '!', '?']) {
        head
    } else {
        format!("{head}.")
    }
}

/// One reason as a sentence: its code's copy, else the server's message, else [`UNEXPLAINED`]
/// (`reasonSentence`).
pub fn reason_sentence(reason: &Reason, severity: Severity) -> String {
    if let Some((hard, soft)) = reason_copy(&reason.code) {
        return match severity {
            Severity::Risky => soft.unwrap_or(hard),
            Severity::Ineligible => hard,
        }
        .to_owned();
    }
    let from_server = as_sentence(&reason.message);
    if from_server.is_empty() {
        UNEXPLAINED.to_owned()
    } else {
        from_server
    }
}

/// Every reason as a sentence, one per code (`reasonSentences`).
pub fn reason_sentences(reasons: &[Reason], severity: Severity) -> Vec<String> {
    let mut seen: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for reason in reasons {
        if seen.contains(&reason.code.as_str()) {
            continue;
        }
        seen.push(&reason.code);
        out.push(reason_sentence(reason, severity));
    }
    out
}

fn severity_of(eligibility: Eligibility) -> Severity {
    match eligibility {
        Eligibility::Risky => Severity::Risky,
        _ => Severity::Ineligible,
    }
}

// --- the panel's columns -----------------------------------------------------------------------

/// The value a row carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(
    feature = "automation",
    serde(tag = "column", content = "value", rename_all = "snake_case")
)]
pub enum RowValue {
    Codec(DraftCodec),
    /// Ultra-low latency (PyroWave): selectable when the server offers it and this device
    /// decodes it (`pyrowave_row_for`).
    PyroWave,
    Fps(u32),
    Height(u32),
}

/// The PyroWave entry this menu offers: the profile to launch with and whether the server says
/// it is available (`GET /v1/me/profiles` `pyrowave`, amendment 58).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PyroWaveOffer {
    pub profile_id: String,
    pub available: bool,
    pub reason: Option<String>,
}

/// The menu's PyroWave entry: an available profile first (the recommended one if it is), else
/// the recommended profile's reason, else the first profile that says anything.
pub fn pyrowave_offer(profiles: &[ProfileOption]) -> Option<PyroWaveOffer> {
    let with: Vec<&ProfileOption> = profiles.iter().filter(|p| p.pyrowave.is_some()).collect();
    let available = |p: &&&ProfileOption| p.pyrowave.as_ref().is_some_and(|w| w.available);
    let pick = with
        .iter()
        .find(|p| available(p) && p.recommended)
        .or_else(|| with.iter().find(available))
        .or_else(|| with.iter().find(|p| p.recommended))
        .or_else(|| with.first())?;
    let entry = pick.pyrowave.as_ref()?;
    Some(PyroWaveOffer {
        profile_id: pick.id.clone(),
        available: entry.available,
        reason: entry.reason.clone(),
    })
}

/// The PyroWave row's reason, in this app's words (`control-api.md` §Launch options codes),
/// followed by the server's own code. The words for `device_no_webgpu` and
/// `device_no_webtransport` are the same, and which check failed on the server (the profile's
/// mode or transport, the host's GPU, this device's stored report) is what tells a person where to
/// look, so the code is always shown.
pub fn pyrowave_reason(code: Option<&str>) -> String {
    let words = match code {
        Some("profile_disallows") => "Your host's profiles do not offer it",
        Some("host_no_pyrowave") => "Your host's GPU cannot encode it",
        Some("device_no_webgpu" | "device_no_webtransport") => {
            "This device has not told your host it can play it yet"
        }
        _ => "Not available",
    };
    format!("{words} ({})", code.unwrap_or("no reason given"))
}

/// The PyroWave row's reason when the server's profiles carry no `pyrowave` entry at all (a
/// server from before amendment 58).
pub const PYROWAVE_NOT_OFFERED: &str = "Your host does not offer it (no pyrowave entry)";

/// The PyroWave row for this menu and draft. Without a PyroWave decoder `here` (the platform's,
/// with core's claims switch folded in) it is [`pyrowave_row`].
pub fn pyrowave_row_for(here: bool, offer: Option<&PyroWaveOffer>, selected: bool) -> OptionRow {
    if !here {
        return pyrowave_row();
    }
    let mut row = pyrowave_row();
    match offer {
        Some(offer) if offer.available => {
            row.sub = Some("The lowest latency, on your local network".to_owned());
            row.enabled = true;
            row.title = None;
            row.selected = selected;
        }
        Some(offer) => {
            let why = pyrowave_reason(offer.reason.as_deref());
            row.sub = Some(why.clone());
            row.title = Some(why);
        }
        None => {
            let why = PYROWAVE_NOT_OFFERED.to_owned();
            row.sub = Some(why.clone());
            row.title = Some(why);
        }
    }
    row
}

/// Ultra-low latency (PyroWave) while this device does not play it (no PyroWave decoder, or
/// core's `WEBTRANSPORT_CLAIMS` off): listed, never selectable, its reason on the row (see the module docs).
pub fn pyrowave_row() -> OptionRow {
    OptionRow {
        id: row_id(RowValue::PyroWave),
        value: RowValue::PyroWave,
        label: "Ultra-low latency (PyroWave)".to_owned(),
        // The short reason on the row, the full one in its title (read out with the row): a
        // person on a LAN expects the row to light up, and the network is not what keeps it off.
        sub: Some(
            "Needs WebTransport and a PyroWave decoder, which this app does not have yet"
                .to_owned(),
        ),
        enabled: false,
        title: Some(
            "PyroWave streams over WebTransport and decodes in WebGPU. This app streams over \
         WebRTC and has no PyroWave decoder, so no network makes it available yet."
                .to_owned(),
        ),
        selected: false,
        recommended: false,
        risky: false,
        why: None,
    }
}

/// One row of a column (`OptionRow`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct OptionRow {
    /// Its element id (`game.options.codec.hevc`, `game.options.fps.60`, `game.options.res.1080`).
    pub id: String,
    pub value: RowValue,
    pub label: String,
    /// The line under the label, absent when there is nothing to add.
    pub sub: Option<String>,
    pub enabled: bool,
    /// Why a disabled row cannot be picked.
    pub title: Option<String>,
    pub selected: bool,
    pub recommended: bool,
    pub risky: bool,
    /// A risky row's reason, under its sub-line.
    pub why: Option<String>,
}

/// The three columns for the current draft (`OptionColumns`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct OptionColumns {
    pub codec: Vec<OptionRow>,
    pub fps: Vec<OptionRow>,
    pub resolution: Vec<OptionRow>,
    pub codec_hint: String,
    pub fps_hint: Option<String>,
    pub resolution_hint: Option<String>,
    pub pinned_note: Option<String>,
}

/// A codec row's element id.
pub fn row_id(value: RowValue) -> String {
    match value {
        RowValue::Codec(codec) => format!("game.options.codec.{}", codec.slug()),
        RowValue::PyroWave => "game.options.codec.pyrowave".to_owned(),
        RowValue::Fps(fps) => format!("game.options.fps.{fps}"),
        RowValue::Height(height) => format!("game.options.res.{height}"),
    }
}

/// The row an element id names, if it is one.
pub fn row_value(id: &str) -> Option<RowValue> {
    let rest = id.strip_prefix("game.options.")?;
    if let Some(codec) = rest.strip_prefix("codec.") {
        return if codec == "pyrowave" {
            Some(RowValue::PyroWave)
        } else {
            DraftCodec::from_slug(codec).map(RowValue::Codec)
        };
    }
    if let Some(fps) = rest.strip_prefix("fps.") {
        return fps.parse().ok().map(RowValue::Fps);
    }
    rest.strip_prefix("res.")?
        .parse()
        .ok()
        .map(RowValue::Height)
}

/// The three columns for `draft` (`optionColumns`). `pinned`: the app pins its profile, so the
/// rate and resolution are frozen.
pub fn option_columns(space: &OptionSpace, draft: &Draft, pinned: bool) -> OptionColumns {
    let codec_name = draft.codec.label();
    let auto = draft.codec == DraftCodec::Auto;
    let unavailable = |what: &str| {
        if auto {
            format!("Not available at {what} on this device")
        } else {
            format!("Not available with {codec_name} on this device")
        }
    };
    let rows = available_resolutions(space, draft.codec, draft.fps);
    let rates = available_fps(space, draft.codec);

    let mut codec: Vec<OptionRow> = space
        .codecs
        .iter()
        .map(|&c| OptionRow {
            id: row_id(RowValue::Codec(c)),
            value: RowValue::Codec(c),
            label: c.label().to_owned(),
            sub: None,
            // Live even on a pinned app: a codec-only override is accepted on a forced profile.
            enabled: true,
            title: None,
            selected: draft.codec == c && !draft.pyrowave,
            recommended: false,
            risky: false,
            why: None,
        })
        .collect();
    codec.push(pyrowave_row());

    let fps: Vec<OptionRow> = fps_universe(space)
        .into_iter()
        .map(|value| {
            let has = rates.contains(&value);
            // Each rate priced at its own frame rate, at the drafted resolution.
            let at = available_resolutions(space, draft.codec, value)
                .into_iter()
                .find(|row| row.height == draft.height);
            let sub = if has {
                at.and_then(|row| row.bitrate_kbps).map(|kbps| {
                    format!(
                        "{} at {}",
                        format_bitrate(kbps),
                        resolution_label(draft.height)
                    )
                })
            } else if auto {
                Some("Not available on this device".to_owned())
            } else {
                Some(format!("Not available with {codec_name}"))
            };
            OptionRow {
                id: row_id(RowValue::Fps(value)),
                value: RowValue::Fps(value),
                label: format!("{value} fps"),
                sub,
                enabled: has && !pinned,
                title: if pinned {
                    Some(PINNED_NOTE.to_owned())
                } else if has {
                    None
                } else {
                    Some(unavailable(&format!("{value} fps")))
                },
                selected: draft.fps == value,
                recommended: false,
                risky: false,
                why: None,
            }
        })
        .collect();

    let resolution: Vec<OptionRow> = rows
        .iter()
        .map(|row| {
            let label = resolution_label(row.height);
            let pixels = format!("{}×{}", row.width, row.height);
            let why = row
                .eligibility
                .filter(|e| *e != Eligibility::Eligible)
                .map(|e| {
                    reason_sentences(&row.reasons, severity_of(e))
                        .into_iter()
                        .next()
                        .unwrap_or_else(|| UNEXPLAINED.to_owned())
                });
            let missing = if auto {
                format!("{pixels} · not available at {} fps", draft.fps)
            } else {
                format!(
                    "{pixels} · not available with {codec_name} at {} fps",
                    draft.fps
                )
            };
            let sub = if !row.available {
                missing
            } else if row.eligibility == Some(Eligibility::Ineligible) {
                why.clone().unwrap_or(missing)
            } else {
                format!(
                    "{pixels} · {} at {} fps",
                    format_bitrate(row.bitrate_kbps.unwrap_or(0)),
                    draft.fps
                )
            };
            let risky = row.eligibility == Some(Eligibility::Risky);
            OptionRow {
                id: row_id(RowValue::Height(row.height)),
                value: RowValue::Height(row.height),
                title: if pinned {
                    Some(PINNED_NOTE.to_owned())
                } else if row.selectable {
                    None
                } else {
                    Some(unavailable(&label))
                },
                label,
                sub: Some(sub),
                enabled: row.selectable && !pinned,
                selected: draft.height == row.height,
                recommended: row.recommended,
                risky,
                why: if risky { why } else { None },
            }
        })
        .collect();

    // Auto says what it lands on for the drafted row.
    let landed = rows
        .iter()
        .find(|row| row.height == draft.height)
        .and_then(|row| row.entry_codec);
    let codec_hint = if auto {
        match landed {
            Some(on) => format!("{} Here it lands on {}.", draft.codec.basis(), on.label()),
            None => draft.codec.basis().to_owned(),
        }
    } else {
        draft.codec.basis().to_owned()
    };
    if pinned {
        return OptionColumns {
            codec,
            fps,
            resolution,
            codec_hint,
            fps_hint: Some(PINNED_NOTE.to_owned()),
            resolution_hint: Some(PINNED_NOTE.to_owned()),
            pinned_note: Some(PINNED_NOTE.to_owned()),
        };
    }
    let fps_hint = fps
        .iter()
        .any(|row| !row.enabled)
        .then(|| "A frame rate this codec cannot reach is shown but cannot be picked.".to_owned());
    OptionColumns {
        codec,
        fps,
        resolution,
        codec_hint,
        fps_hint,
        resolution_hint: None,
        pinned_note: None,
    }
}

/// A verdict: its tone and its sentence.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Verdict {
    pub tone: Tone,
    pub text: String,
}

/// The panel's foot sentence for `draft` (`verdict`). `measured`: the server measured this
/// device's network (`confidence: high`).
pub fn verdict(space: &OptionSpace, draft: &Draft, measured: bool) -> Verdict {
    let row = available_resolutions(space, draft.codec, draft.fps)
        .into_iter()
        .find(|row| row.height == draft.height);
    let label = resolution_label(draft.height);
    let Some(row) = row.filter(|row| row.available) else {
        let missing = if draft.codec == DraftCodec::Auto {
            format!(
                "{label} is not available at {} fps on this device.",
                draft.fps
            )
        } else {
            format!(
                "{label} is not available with {} at {} fps.",
                draft.codec.label(),
                draft.fps
            )
        };
        return Verdict {
            tone: Tone::Off,
            text: format!("{missing} Pick a lower resolution or frame rate."),
        };
    };
    match row.eligibility {
        Some(Eligibility::Ineligible) => {
            return Verdict {
                tone: Tone::Off,
                text: reason_sentences(&row.reasons, Severity::Ineligible)
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| UNEXPLAINED.to_owned()),
            }
        }
        Some(Eligibility::Risky) => {
            return Verdict {
                tone: Tone::Risky,
                text: reason_sentences(&row.reasons, Severity::Risky)
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| UNEXPLAINED.to_owned()),
            }
        }
        _ => {}
    }
    if row.recommended {
        return Verdict {
            tone: Tone::Ok,
            text: if measured {
                format!(
                    "Recommended for this device. Your measured network carries {label} at {} fps with room to spare.",
                    draft.fps
                )
            } else {
                "Recommended for this device. Your network has not been measured yet, so that is a conservative estimate.".to_owned()
            },
        };
    }
    let cost = format_bitrate(row.bitrate_kbps.unwrap_or(0));
    Verdict {
        tone: Tone::Ok,
        text: if measured {
            format!(
                "{label} at {} fps needs {cost}, which your measured network carries comfortably.",
                draft.fps
            )
        } else {
            format!(
                "{label} at {} fps needs {cost}. Your network has not been measured yet, so that is an estimate.",
                draft.fps
            )
        },
    }
}

/// The four values the panel's head prints for `draft` (`launchSpec`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct LaunchSpec {
    pub resolution: String,
    pub fps: String,
    pub bitrate: String,
    pub codec: String,
}

pub fn launch_spec(space: &OptionSpace, draft: &Draft) -> LaunchSpec {
    let resolved = resolve(space, draft);
    let (width, height, fps, kbps) = resolved
        .as_ref()
        .map_or((0, 0, 0, 0), |r| (r.width, r.height, r.fps, r.bitrate_kbps));
    // Auto names what it picked: the wire carries no codec, but a person reading it is owed it.
    let codec = match (draft.codec, &resolved) {
        (DraftCodec::Auto, Some(r)) => format!("Auto · {}", r.entry_codec.label()),
        (DraftCodec::Auto, None) => "Auto".to_owned(),
        (codec, _) => codec.label().to_owned(),
    };
    LaunchSpec {
        resolution: format!("{width}×{height}"),
        fps: format!("{fps} fps"),
        bitrate: format_bitrate(kbps),
        codec,
    }
}

// --- the menu as one model ---------------------------------------------------------------------

/// Everything the panel needs from one menu (`LaunchOptionsModel`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchOptionsModel {
    /// The menu's Ultra-low latency (PyroWave) entry.
    pub pyrowave: Option<PyroWaveOffer>,
    /// The profiles whose PyroWave entry is available, so a PyroWave launch can use the profile
    /// the panel's rate and resolution resolve to (`pyrowave_profile`).
    pub pyrowave_profiles: Vec<String>,
    pub space: OptionSpace,
    /// The server measured this device's network (`confidence: high`).
    pub measured: bool,
    /// The profile this app pins (`profile_policy: force`) when the menu can offer it: it freezes
    /// the rate and resolution and is what Play sends.
    pub pinned_profile_id: Option<String>,
    /// The draft the panel opens on.
    pub seed: Draft,
    /// The server's recommendation on this menu, if any.
    pub recommended_id: Option<String>,
}

/// The profile a PyroWave launch of `draft` uses: the app's pinned profile, else the one the
/// draft's rate and resolution resolve to (as Auto), when that profile offers PyroWave; else the
/// menu's PyroWave offer. `None` when nothing offers it.
pub fn pyrowave_profile(model: &LaunchOptionsModel, draft: &Draft) -> Option<String> {
    let offer = model.pyrowave.as_ref().filter(|o| o.available)?;
    let auto = Draft {
        codec: DraftCodec::Auto,
        pyrowave: false,
        ..*draft
    };
    let wanted = model
        .pinned_profile_id
        .clone()
        .or_else(|| resolve(&model.space, &auto).map(|r| r.profile_id));
    Some(
        wanted
            .filter(|id| model.pyrowave_profiles.contains(id))
            .unwrap_or_else(|| offer.profile_id.clone()),
    )
}

/// The model for an app's menu (`optionsFor`), with no admin exemption (this client has no admin
/// flag; the server is the gate either way).
pub fn options_for(
    profiles: &[ProfileOption],
    measured: bool,
    details: &AppDetails,
    caps: CodecMap,
) -> LaunchOptionsModel {
    let space = build_option_space(profiles, caps);
    let recommended_id = profiles
        .iter()
        .find(|profile| profile.recommended)
        .map(|profile| profile.id.clone());
    // The pin must resolve before it freezes anything: a forced app with a profile this menu
    // cannot offer would otherwise lock the panel onto a selection the server refuses.
    let wanted = details
        .profile_forced
        .then(|| details.profile_pin.clone())
        .flatten();
    let pinned_profile_id = wanted.filter(|id| {
        space
            .entries(DraftCodec::Auto)
            .iter()
            .any(|entry| &entry.profile_id == id && entry.eligibility != Eligibility::Ineligible)
    });
    let seed = default_draft(
        &space,
        pinned_profile_id.as_deref().or(recommended_id.as_deref()),
    );
    LaunchOptionsModel {
        pyrowave: pyrowave_offer(profiles),
        pyrowave_profiles: profiles
            .iter()
            .filter(|p| p.pyrowave.as_ref().is_some_and(|w| w.available))
            .map(|p| p.id.clone())
            .collect(),
        space,
        measured,
        pinned_profile_id,
        seed,
        recommended_id,
    }
}

/// Why Change is off (`launchPlan`'s `locked`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lock {
    /// The preferences did not load: the page does not guess.
    Prefs,
    /// The app forces a profile this menu cannot offer.
    Forced,
    /// An admin turned user overrides off.
    Overrides,
}

/// What the game page's Play sends (`LaunchPlan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchPlan {
    /// The profile a launch with no profile starts, or `None` when it falls to the
    /// recommendation.
    pub server_pick: Option<String>,
    /// Play sends no profile and the server picks.
    pub one_click: bool,
    pub locked: Option<Lock>,
    /// The profile the selection opens on; `None` keeps the model's seed.
    pub seed_id: Option<String>,
    /// The server's pick is the account's own default (the person set it).
    pub picks_account_default: bool,
}

/// What Play sends for this menu (`launchPlan`), from what the server starts for a launch with no
/// profile (`ResolveDefaultProfile`). `prefs`: `None` when the read failed. `h264`: this device
/// decodes H.264. `remembered`: this game's own last settings hold the selection.
pub fn launch_plan(
    details: &AppDetails,
    model: &LaunchOptionsModel,
    prefs: Option<&ProfilePreferences>,
    h264: bool,
    remembered: bool,
) -> LaunchPlan {
    let Some(prefs) = prefs else {
        return LaunchPlan {
            server_pick: None,
            one_click: true,
            locked: Some(Lock::Prefs),
            seed_id: None,
            picks_account_default: false,
        };
    };
    let auto = model.space.entries(DraftCodec::Auto);
    let row = |id: Option<&str>| id.and_then(|id| auto.iter().find(|e| e.profile_id == id));
    // The pin is never skipped; a default outside the app's menu is. With overrides off the
    // account default is not honoured.
    let pin = details.profile_pin.clone().filter(|pin| !pin.is_empty());
    let overrides_off = prefs.user_overrides_allowed == Some(false);
    let account_default = if overrides_off {
        None
    } else {
        prefs.default_profile_id.as_deref()
    };
    let from_preferences = [account_default, prefs.global_default_profile_id.as_deref()]
        .into_iter()
        .find(|id| row(*id).is_some())
        .flatten();
    let server_pick = pin.clone().or_else(|| from_preferences.map(str::to_owned));
    let picks_account_default =
        pin.is_none() && account_default.is_some() && from_preferences == account_default;
    let pick = row(server_pick.as_deref());
    let locked = if model.pinned_profile_id.is_some() {
        None
    } else if details.profile_forced {
        Some(Lock::Forced)
    } else if overrides_off {
        Some(Lock::Overrides)
    } else {
        None
    };
    let target = if server_pick.is_some() {
        pick
    } else {
        row(model.recommended_id.as_deref())
    };
    let one_click = locked.is_some()
        || overrides_off
        || (!remembered
            && h264
            && target.is_some_and(|entry| entry.eligibility == Eligibility::Eligible));
    LaunchPlan {
        seed_id: pick
            .filter(|entry| entry.eligibility != Eligibility::Ineligible)
            .and(server_pick.clone()),
        server_pick,
        one_click,
        locked,
        picks_account_default,
    }
}

/// The page's recommendation line for the committed selection (`recommendation`).
pub fn recommendation(
    dead_end: bool,
    selection: Option<&Resolved>,
    codec: DraftCodec,
    recommended: Option<(u32, u32)>,
) -> Verdict {
    if dead_end {
        return Verdict {
            tone: Tone::Off,
            text: "Nothing in this list can stream to this device.".to_owned(),
        };
    }
    if selection.is_some_and(|s| s.eligibility == Eligibility::Risky) {
        return Verdict {
            tone: Tone::Risky,
            text: "This quality may not hold up on this device.".to_owned(),
        };
    }
    if codec == DraftCodec::Auto && selection.is_some_and(|s| s.recommended) {
        return Verdict {
            tone: Tone::Ok,
            text: "Recommended for this device.".to_owned(),
        };
    }
    Verdict {
        tone: Tone::Ok,
        text: match recommended {
            Some((height, fps)) => format!(
                "Custom setting. The recommendation is {} at {fps} fps.",
                resolution_label(height)
            ),
            None => "Custom setting.".to_owned(),
        },
    }
}

/// The recommended Auto row's (height, fps), if the menu has one.
pub fn recommended_shape(space: &OptionSpace) -> Option<(u32, u32)> {
    space
        .entries(DraftCodec::Auto)
        .iter()
        .find(|entry| entry.recommended)
        .map(|entry| (entry.height, entry.fps))
}

/// Whether `draft` names a row the menu has, not ineligible: a remembered pick that still holds.
pub fn holds(space: &OptionSpace, draft: &Draft) -> bool {
    resolve(space, draft).is_some_and(|r| r.eligibility != Eligibility::Ineligible)
}

/// The draft for a remembered (profile, codec) pick, if the menu still offers it.
pub fn draft_for(space: &OptionSpace, profile_id: &str, codec: DraftCodec) -> Option<Draft> {
    space
        .entries(codec)
        .iter()
        .find(|entry| {
            entry.profile_id == profile_id && entry.eligibility != Eligibility::Ineligible
        })
        .map(|entry| Draft {
            codec,
            fps: entry.fps,
            height: entry.height,
            pyrowave: false,
        })
}

#[cfg(test)]
#[path = "launch_options_tests.rs"]
mod tests;
