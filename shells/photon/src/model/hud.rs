//! The in-stream HUD's rules (U8), after the web client's `pages/app/hud/` (`Hud.tsx`,
//! `hudAutoHide.ts`, `hudDock.ts`, `hudItems.ts`, `hudKeys.ts`, the four panes) and
//! `settings/overlayPreferences.ts`. Pure: no GPUI, no player, no clock of its own. The model
//! (`model::session_hud`) holds the state and feeds it; `hud_view.rs` draws what
//! [`HudView`] says.
//!
//! What the HUD is (design language §3.2): a glass pill docked to a screen edge at rest, with the
//! beam's edge form on its screen-edge side and the stream's figures in mono; summoned, a bar
//! (the app, its codec, the figures, the four sections, capture, microphone, full screen, end
//! session); with a section open, the bar plus a shelf. While input is captured nothing of it is
//! drawn over the picture, except the alert banners.

use quasar_client_core::health::ClientHealth;
use quasar_client_core::player::{
    ActiveSession, PlaybackPhase, PlayerCodec, PlayerState, SessionVerdict, StripAutoHide,
    StripItems, StripPosition, StripPreset, UiPreferences, UiPreferencesEdit, UiScale,
};
use uuid::Uuid;

use crate::elements;

/// Idle grace before the pill hides while input is captured (`HUD_IDLE_HIDE_MS`). Captured,
/// this shell draws no chrome over the picture at all (§6), so the grace applies only to the
/// `on_capture` rule's reading when capture is off; it is kept for the rule's parity.
pub const IDLE_HIDE_MS: u64 = 4_000;

/// How often the server's verdict is read while the Stats section is open (`VERDICT_POLL_MS`).
pub const VERDICT_POLL_MS: u64 = 5_000;

/// The interface scale steps the Display section offers (`UI_SCALE_STEPS`), in thousandths.
pub const UI_SCALE_STEPS: [u32; 7] = [1_000, 1_250, 1_500, 1_750, 2_000, 2_500, 3_000];

/// Candidate render sizes, descending (`RENDER_RESOLUTION_LADDER`); offered only below the
/// stream's own size and at its aspect.
pub const RENDER_LADDER: [(u32, u32); 6] = [
    (3840, 2160),
    (2560, 1440),
    (1920, 1080),
    (1600, 900),
    (1280, 720),
    (960, 540),
];

/// Why the microphone cannot be toggled when the session was launched without one (U12:
/// `model::audio` holds the microphone's rules).
pub use super::audio::mic_not_launched;

// --- vocabulary --------------------------------------------------------------------------------

/// The four docks (`StripPosition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum Dock {
    Top,
    #[default]
    Bottom,
    Left,
    Right,
}

impl Dock {
    pub const ALL: [Dock; 4] = [Dock::Top, Dock::Bottom, Dock::Left, Dock::Right];

    pub fn name(self) -> &'static str {
        match self {
            Dock::Top => "top",
            Dock::Bottom => "bottom",
            Dock::Left => "left",
            Dock::Right => "right",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Dock::Top => "Top",
            Dock::Bottom => "Bottom",
            Dock::Left => "Left",
            Dock::Right => "Right",
        }
    }

    /// Top and bottom lay the bar out as a row; left and right as a column.
    pub fn horizontal(self) -> bool {
        matches!(self, Dock::Top | Dock::Bottom)
    }

    fn from_core(position: &StripPosition) -> Option<Dock> {
        match position {
            StripPosition::Top => Some(Dock::Top),
            StripPosition::Bottom => Some(Dock::Bottom),
            StripPosition::Left => Some(Dock::Left),
            StripPosition::Right => Some(Dock::Right),
            StripPosition::Unknown(_) => None,
        }
    }

    fn to_core(self) -> StripPosition {
        match self {
            Dock::Top => StripPosition::Top,
            Dock::Bottom => StripPosition::Bottom,
            Dock::Left => StripPosition::Left,
            Dock::Right => StripPosition::Right,
        }
    }
}

/// When the HUD shows at rest (`StripAutoHide`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum AutoHide {
    /// Shown while released; play hides it.
    #[default]
    OnCapture,
    AlwaysVisible,
    /// Only when summoned.
    NeverVisible,
}

impl AutoHide {
    pub const ALL: [AutoHide; 3] = [
        AutoHide::OnCapture,
        AutoHide::AlwaysVisible,
        AutoHide::NeverVisible,
    ];

    pub fn name(self) -> &'static str {
        match self {
            AutoHide::OnCapture => "on-capture",
            AutoHide::AlwaysVisible => "always",
            AutoHide::NeverVisible => "never",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AutoHide::OnCapture => "Hide while playing",
            AutoHide::AlwaysVisible => "Always show",
            AutoHide::NeverVisible => "Only when summoned",
        }
    }

    fn from_core(mode: &StripAutoHide) -> Option<AutoHide> {
        match mode {
            StripAutoHide::OnCapture => Some(AutoHide::OnCapture),
            StripAutoHide::AlwaysVisible => Some(AutoHide::AlwaysVisible),
            StripAutoHide::NeverVisible => Some(AutoHide::NeverVisible),
            StripAutoHide::Unknown(_) => None,
        }
    }

    fn to_core(self) -> StripAutoHide {
        match self {
            AutoHide::OnCapture => StripAutoHide::OnCapture,
            AutoHide::AlwaysVisible => StripAutoHide::AlwaysVisible,
            AutoHide::NeverVisible => StripAutoHide::NeverVisible,
        }
    }
}

/// The named item sets (`StripPreset`); `Custom` is any other set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum Preset {
    #[default]
    Full,
    Minimal,
    Metrics,
    Custom,
}

impl Preset {
    /// The presets a person picks; `Custom` is what an edited set reads as.
    pub const NAMED: [Preset; 3] = [Preset::Full, Preset::Minimal, Preset::Metrics];

    pub fn name(self) -> &'static str {
        match self {
            Preset::Full => "full",
            Preset::Minimal => "minimal",
            Preset::Metrics => "metrics",
            Preset::Custom => "custom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Preset::Full => "Full",
            Preset::Minimal => "Minimal",
            Preset::Metrics => "Metrics",
            Preset::Custom => "Custom",
        }
    }

    fn to_core(self) -> StripPreset {
        match self {
            Preset::Full => StripPreset::Full,
            Preset::Minimal => StripPreset::Minimal,
            Preset::Metrics => StripPreset::Metrics,
            Preset::Custom => StripPreset::Custom,
        }
    }
}

/// Which parts of the bar show (`strip_items`). The sections, the close control and the shelf are
/// never preference-gated: hiding the only way into the shelf would strand the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Items {
    pub signal: bool,
    /// The app's name.
    pub identity: bool,
    pub codec: bool,
    /// Frame rate, latency, bitrate.
    pub metrics: bool,
    /// The chord reminder.
    pub hint: bool,
    pub capture: bool,
    pub exit: bool,
    pub mic: bool,
    pub fullscreen: bool,
}

impl Items {
    /// A named preset's set (`PRESET_ITEMS`). Actions default on everywhere; Minimal keeps only
    /// signal, capture, mic and exit.
    pub fn of(preset: Preset) -> Items {
        let all = Items {
            signal: true,
            identity: true,
            codec: true,
            metrics: true,
            hint: true,
            capture: true,
            exit: true,
            mic: true,
            fullscreen: true,
        };
        match preset {
            Preset::Full | Preset::Custom => all,
            Preset::Minimal => Items {
                identity: false,
                codec: false,
                metrics: false,
                hint: false,
                fullscreen: false,
                ..all
            },
            Preset::Metrics => Items {
                signal: false,
                identity: false,
                codec: false,
                ..all
            },
        }
    }

    /// The preset this set is, or `Custom` (`presetFor`): undoing an edit gets the name back.
    pub fn preset(&self) -> Preset {
        Preset::NAMED
            .into_iter()
            .find(|preset| Items::of(*preset) == *self)
            .unwrap_or(Preset::Custom)
    }

    /// The server's set; an absent item reads as on (`fromWire`).
    fn from_core(items: &StripItems) -> Items {
        let on = |value: Option<bool>| value.unwrap_or(true);
        Items {
            signal: on(items.signal),
            identity: on(items.identity),
            codec: on(items.codec),
            metrics: on(items.metrics),
            hint: on(items.hint),
            capture: on(items.capture),
            exit: on(items.exit),
            mic: on(items.mic),
            fullscreen: on(items.fullscreen),
        }
    }

    fn to_core(self) -> StripItems {
        StripItems {
            signal: Some(self.signal),
            identity: Some(self.identity),
            codec: Some(self.codec),
            metrics: Some(self.metrics),
            hint: Some(self.hint),
            capture: Some(self.capture),
            exit: Some(self.exit),
            mic: Some(self.mic),
            fullscreen: Some(self.fullscreen),
        }
    }
}

/// The HUD's synced presentation (`/v1/me/ui-preferences` `session_overlay`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct HudPrefs {
    pub preset: Preset,
    pub items: Items,
    pub dock: Dock,
    pub auto_hide: AutoHide,
}

impl Default for HudPrefs {
    fn default() -> Self {
        HudPrefs {
            preset: Preset::Full,
            items: Items::of(Preset::Full),
            dock: Dock::Bottom,
            auto_hide: AutoHide::OnCapture,
        }
    }
}

impl HudPrefs {
    /// The server's preferences, defensively (`fromWire`): an unknown value falls back to the
    /// default, a stored item set wins over the stored preset's name, and a preset with no set
    /// expands to its own.
    pub fn from_core(prefs: &UiPreferences) -> HudPrefs {
        let overlay = &prefs.session_overlay;
        let default = HudPrefs::default();
        let named = match &overlay.strip_preset {
            Some(StripPreset::Full) => Preset::Full,
            Some(StripPreset::Minimal) => Preset::Minimal,
            Some(StripPreset::Metrics) => Preset::Metrics,
            _ => Preset::Full,
        };
        let items = overlay
            .strip_items
            .as_ref()
            .map_or(Items::of(named), Items::from_core);
        HudPrefs {
            preset: items.preset(),
            items,
            dock: overlay
                .strip_position
                .as_ref()
                .and_then(Dock::from_core)
                .unwrap_or(default.dock),
            auto_hide: overlay
                .strip_auto_hide
                .as_ref()
                .and_then(AutoHide::from_core)
                .unwrap_or(default.auto_hide),
        }
    }

    /// The edit that takes the server from anything to `self` (core sends only what differs from
    /// what it last confirmed).
    pub fn edit(&self) -> UiPreferencesEdit {
        UiPreferencesEdit {
            strip_preset: Some(self.preset.to_core()),
            strip_items: Some(self.items.to_core()),
            strip_position: Some(self.dock.to_core()),
            strip_auto_hide: Some(self.auto_hide.to_core()),
        }
    }

    /// `self` with a named preset applied (`applyPreset`).
    pub fn with_preset(self, preset: Preset) -> HudPrefs {
        HudPrefs {
            preset,
            items: Items::of(preset),
            ..self
        }
    }
}

/// The shelf's four sections, in their order (`HUD_TABS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum HudTab {
    #[default]
    Games,
    Input,
    Stats,
    Display,
}

impl HudTab {
    pub const ALL: [HudTab; 4] = [HudTab::Games, HudTab::Input, HudTab::Stats, HudTab::Display];

    pub fn name(self) -> &'static str {
        match self {
            HudTab::Games => "games",
            HudTab::Input => "input",
            HudTab::Stats => "stats",
            HudTab::Display => "display",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            HudTab::Games => "Switch game",
            HudTab::Input => "Controller & input",
            HudTab::Stats => "Stats",
            HudTab::Display => "Display",
        }
    }

    /// The word beside the glyph on a top or bottom bar.
    pub fn short_label(self) -> &'static str {
        match self {
            HudTab::Games => "Games",
            HudTab::Input => "Input",
            HudTab::Stats => "Stats",
            HudTab::Display => "Display",
        }
    }

    pub fn parse(name: &str) -> Option<HudTab> {
        HudTab::ALL.into_iter().find(|tab| tab.name() == name)
    }

    /// The next section in `direction` (1 or -1), wrapping (`stepTab`).
    pub fn step(self, direction: i32) -> HudTab {
        let at = HudTab::ALL.iter().position(|tab| *tab == self).unwrap_or(0) as i32;
        let count = HudTab::ALL.len() as i32;
        HudTab::ALL[(at + direction).rem_euclid(count) as usize]
    }
}

/// What of the HUD is drawn (design language §3.2 states).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum Level {
    /// Nothing (alerts may still show).
    Hidden,
    /// The rest pill: figures only.
    Pill,
    /// Summoned: the bar.
    Bar,
    /// The bar and a section's shelf.
    Shelf,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Hidden => "hidden",
            Level::Pill => "pill",
            Level::Bar => "bar",
            Level::Shelf => "shelf",
        }
    }
}

/// Whether the rest pill shows (`hudVisible`): an open shelf or a swap in flight pin it under
/// every preference; `never` hides it; `always` shows it; `on_capture` hides it once play has
/// been idle for the grace.
pub fn rest_visible(
    mode: AutoHide,
    captured: bool,
    open: bool,
    swapping: bool,
    idle_ms: u64,
) -> bool {
    if open || swapping {
        return true;
    }
    match mode {
        AutoHide::NeverVisible => false,
        AutoHide::AlwaysVisible => true,
        AutoHide::OnCapture => !(captured && idle_ms > IDLE_HIDE_MS),
    }
}

/// What is drawn. Captured, nothing is (zero chrome pixels over the picture, §6), whatever the
/// preference: the release chord is in the title bar instead.
pub fn level(open: Option<Open>, prefs: &HudPrefs, captured: bool, swapping: bool) -> Level {
    if captured {
        return Level::Hidden;
    }
    match open {
        Some(Open::Shelf(_)) => Level::Shelf,
        Some(Open::Bar) => Level::Bar,
        None if rest_visible(prefs.auto_hide, false, false, swapping, 0) => Level::Pill,
        None => Level::Hidden,
    }
}

/// The HUD summoned: the bar alone, or the bar with a section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Open {
    Bar,
    Shelf(HudTab),
}

impl Open {
    pub fn tab(self) -> Option<HudTab> {
        match self {
            Open::Bar => None,
            Open::Shelf(tab) => Some(tab),
        }
    }
}

/// The summon chord (or the bar's own button): rest opens the bar, an open HUD closes.
pub fn summon(open: Option<Open>) -> Option<Open> {
    match open {
        None => Some(Open::Bar),
        Some(_) => None,
    }
}

/// Where focus goes when the summoned HUD closes to rest. Never to End session: the Space,
/// Return or A that comes next is meant for the game, and must not end a session from rest.
/// On the desktop the pill's Menu button, where such a press opens the menu again and harms
/// nothing; a keyboard or a controller has its place there, one step from End session. Off the
/// desktop the picture itself (which holds the session's keys, the remote's Menu and Play/Pause).
///
/// That is for a session the game has not had the input in yet. Once it has, a closing menu
/// rests the focus on the picture on every form, and so does the game taking the input
/// (`AppModel::hud_open`, `AppModel::follow_capture`): two keys from Menu end a session, and
/// keys that follow play are the game's.
pub fn rest_focus(form: crate::device::Form) -> &'static str {
    if form.is_desktop() {
        elements::HUD_MENU
    } else {
        elements::SESSION_VIDEO
    }
}

/// Escape: the shelf closes to the bar, the bar to rest. Never ends a session.
pub fn escape(open: Option<Open>) -> Option<Open> {
    match open {
        Some(Open::Shelf(_)) => Some(Open::Bar),
        _ => None,
    }
}

/// A section's button: opens that section; the section already open collapses to the bar
/// (`openShelf`).
pub fn press_tab(open: Option<Open>, tab: HudTab) -> Option<Open> {
    match open {
        Some(Open::Shelf(current)) if current == tab => Some(Open::Bar),
        _ => Some(Open::Shelf(tab)),
    }
}

// --- figures ---------------------------------------------------------------------------------

/// How many 1 Hz samples a stat card's sparkline holds: the web client's `SERIES_LEN` (44 s).
pub const SERIES_LEN: usize = 44;

/// How often the HUD's history samples the stream (the web client's 1 Hz telemetry tick, and the
/// session summary's [`super::lifecycle::SAMPLE_EVERY_MS`]).
pub const SAMPLE_EVERY_MS: u64 = super::lifecycle::SAMPLE_EVERY_MS;

/// The longest gap between two samples a per-second rate is read across.
pub const MAX_RATE_GAP_S: f64 = 2.0;

/// Loss per second at which the connection reads poor, and fair (`SIGNAL_PACKETS_LOST_POOR`,
/// `SIGNAL_PACKETS_LOST_FAIR`, `webrtc/thresholds.ts`). The poor figure also raises the network
/// alert.
pub const PACKETS_LOST_POOR: f64 = 15.0;
pub const PACKETS_LOST_FAIR: f64 = 3.0;

/// Frame pacing jitter (present σ over the newest second) at which the connection reads poor,
/// fair, and below which (clean, no loss) excellent (`SIGNAL_SD_POOR_MS`, `SIGNAL_SD_FAIR_MS`,
/// `SIGNAL_SD_EXCELLENT_MS`).
pub const SD_POOR_MS: f64 = 18.0;
pub const SD_FAIR_MS: f64 = 12.0;
pub const SD_EXCELLENT_MS: f64 = 6.0;

/// The live readouts the pill, the bar and the Stats section show, each from its true source
/// (owner review 2026-11-26, item 5; the web client's `TelemetrySnapshot` is the definition):
///
/// - `fps`: frames **decoded** over the newest second (`framesPerSecond`), the stream's own rate,
///   never the display's: core's `decoded_fps`. What the panel shows is `presented_fps`.
/// - `latency_ms`: the transport round trip (`rttMs`): the input channel's ping/pong, core's
///   `input_rtt_p50_ms` (a shell's own `ObserveRoundTrip` first, when it sends one).
/// - `bitrate_mbps`: the **received** bitrate over the last stats poll (`bitrateKbps`), core's
///   `bitrate_now_kbps`; never the launch target, which is `target_bitrate_mbps`.
/// - `jitter_ms`: the receive (jitter) buffer held (`jbMs`).
/// - `decode_ms`: the decoder's time per frame, p50 over the window.
/// - `packets_lost`, `frames_dropped`, `freezes`: session totals; the web client shows and judges
///   by the last second's increase, which the 1 Hz history supplies (`*_per_s`).
/// - `width`, `height`: the size being encoded now (the adaptive external size), else the
///   launch size; `stream_fps` is the launch rate.
/// - `present_sigma_ms`: present σ over the newest second (`presentSdMs`), else the window's.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Readout {
    pub fps: Option<f64>,
    pub presented_fps: Option<f64>,
    pub presented_decoded_ratio: Option<f64>,
    pub latency_ms: Option<f64>,
    pub bitrate_mbps: Option<f64>,
    pub target_bitrate_mbps: Option<f64>,
    pub decode_ms: Option<f64>,
    pub packets_lost: Option<i64>,
    pub jitter_ms: Option<f64>,
    pub codec: Option<&'static str>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub stream_fps: Option<u32>,
    pub frames_dropped: Option<u64>,
    pub freezes: Option<u32>,
    pub present_sigma_ms: Option<f64>,
    pub glass_to_glass_ms: Option<f64>,
    /// The last second's increases, from the 1 Hz history ([`StatsHistory::rates`]).
    pub packets_lost_per_s: Option<f64>,
    pub frames_dropped_per_s: Option<f64>,
    pub freezes_per_s: Option<f64>,
    /// The media path is up (the session plays; `mediaPathUp`).
    pub media_up: bool,
    /// The decoder has delivered a frame this session (`hasDeliveredFrames`).
    pub delivered: bool,
    /// The app has drawn its first frame (`appPresented`): before it, a smooth, clean stream is
    /// the compositor's empty scene, and reads good, not excellent.
    pub presented: bool,
}

impl Readout {
    pub fn of(state: &PlayerState, session: &ActiveSession) -> Readout {
        let health = &session.stream_health;
        let stream = session.stream.as_ref();
        Readout {
            fps: health.decoded_fps,
            presented_fps: health.present_fps,
            presented_decoded_ratio: health.effective_presented_decoded_ratio(),
            latency_ms: state.round_trip_ms.or(health.input_rtt_p50_ms),
            bitrate_mbps: health.bitrate_now_kbps.map(|kbps| kbps / 1000.0),
            target_bitrate_mbps: stream.map(|stream| f64::from(stream.bitrate_kbps) / 1000.0),
            decode_ms: health.decode_ms.as_ref().map(|p| p.p50),
            packets_lost: health.packets_lost,
            jitter_ms: health.jitter_held_ms,
            // PyroWave is an overlay on the session's standard codec (amendment 55): the engine's
            // own report says which one is on screen.
            codec: if session.decoded_codec.as_deref() == Some("video/pyrowave") {
                Some("PyroWave")
            } else {
                stream
                    .and_then(|stream| stream.codec.as_ref())
                    .map(codec_name)
            },
            width: stream.map(|stream| stream.external_width.unwrap_or(stream.width)),
            height: stream.map(|stream| stream.external_height.unwrap_or(stream.height)),
            stream_fps: stream.map(|stream| stream.fps),
            frames_dropped: health.frames_dropped_total,
            freezes: health.freeze_count,
            present_sigma_ms: health
                .cadence
                .and_then(|cadence| cadence.sigma_ms)
                .or(health.present_sigma_ms),
            glass_to_glass_ms: health.glass_to_glass_ms.as_ref().map(|p| p.p50),
            packets_lost_per_s: None,
            frames_dropped_per_s: None,
            freezes_per_s: None,
            media_up: session.phase == PlaybackPhase::Playing,
            delivered: health.decoded_fps.is_some() || session.progress.first_frame,
            presented: session.progress.first_frame && session.progress.app_presented,
        }
    }

    /// The readout with the last second's increases from `history`.
    pub fn with_rates(mut self, history: &StatsHistory) -> Readout {
        let rates = history.rates();
        self.packets_lost_per_s = rates.packets_lost;
        self.frames_dropped_per_s = rates.frames_dropped;
        self.freezes_per_s = rates.freezes;
        self
    }
}

/// One 1 Hz sample of the stream: the four charted figures and the three running totals.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Sample {
    at_ms: u64,
    fps: Option<f64>,
    latency_ms: Option<f64>,
    bitrate_mbps: Option<f64>,
    jitter_ms: Option<f64>,
    packets_lost: Option<i64>,
    frames_dropped: Option<u64>,
    freezes: Option<u32>,
}

/// The last second's increases of the running totals, per second.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rates {
    pub packets_lost: Option<f64>,
    pub frames_dropped: Option<f64>,
    pub freezes: Option<f64>,
}

/// What a stat card charts (the web client's `SeriesKey`: `fps`, `lat`, `br`, `jit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum Series {
    FrameRate,
    Latency,
    Bitrate,
    JitterBuffer,
}

/// The stream sampled once a second while it plays (the web client's StatsPane ring): the last
/// [`SERIES_LEN`] samples, for the stat cards' sparklines and the per-second rates. GPUI-free and
/// clock-free: the model feeds it its own clock.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StatsHistory {
    samples: std::collections::VecDeque<Sample>,
}

impl StatsHistory {
    /// Take a sample of `readout` at `now_ms` when a second has passed since the last; whether one
    /// was taken.
    pub fn observe(&mut self, now_ms: u64, readout: &Readout) -> bool {
        if self
            .samples
            .back()
            .is_some_and(|last| now_ms.saturating_sub(last.at_ms) < SAMPLE_EVERY_MS)
        {
            return false;
        }
        if self.samples.len() == SERIES_LEN {
            self.samples.pop_front();
        }
        self.samples.push_back(Sample {
            at_ms: now_ms,
            fps: readout.fps,
            latency_ms: readout.latency_ms,
            bitrate_mbps: readout.bitrate_mbps,
            jitter_ms: readout.jitter_ms,
            packets_lost: readout.packets_lost,
            frames_dropped: readout.frames_dropped,
            freezes: readout.freezes,
        });
        true
    }

    /// How many seconds are held.
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// The samples of `series`, oldest first; a second with no reading is left out (the web
    /// client's `push` skips a null).
    pub fn series(&self, series: Series) -> Vec<f64> {
        self.samples
            .iter()
            .filter_map(|sample| match series {
                Series::FrameRate => sample.fps,
                Series::Latency => sample.latency_ms,
                Series::Bitrate => sample.bitrate_mbps,
                Series::JitterBuffer => sample.jitter_ms,
            })
            .filter(|value| value.is_finite())
            .collect()
    }

    /// The running totals' increase between the last two samples, per second (`packetsLost`,
    /// `framesDropped`, `freezeCount` as the web client's 1 Hz deltas). A total that fell reads 0;
    /// a total not reported reads `None`.
    pub fn rates(&self) -> Rates {
        let n = self.samples.len();
        if n < 2 {
            return Rates::default();
        }
        let (before, last) = (self.samples[n - 2], self.samples[n - 1]);
        let seconds = last.at_ms.saturating_sub(before.at_ms) as f64 / 1000.0;
        // A gap (the session paused, the HUD not followed) is no one second's increase.
        if seconds <= 0.0 || seconds > MAX_RATE_GAP_S {
            return Rates::default();
        }
        // A total seen for the first time is its own baseline: no spike of everything so far.
        let rate = |now: Option<f64>, then: Option<f64>| {
            now.map(|now| (now - then.unwrap_or(now)).max(0.0) / seconds)
        };
        Rates {
            packets_lost: rate(
                last.packets_lost.map(|n| n as f64),
                before.packets_lost.map(|n| n as f64),
            ),
            frames_dropped: rate(
                last.frames_dropped.map(|n| n as f64),
                before.frames_dropped.map(|n| n as f64),
            ),
            freezes: rate(last.freezes.map(f64::from), before.freezes.map(f64::from)),
        }
    }
}

/// A codec's display name (`codecDisplayName`).
pub fn codec_name(codec: &PlayerCodec) -> &'static str {
    match codec {
        PlayerCodec::H264 => "H.264",
        PlayerCodec::H265 => "HEVC",
        PlayerCodec::Av1 => "AV1",
    }
}

/// `value` to `places` decimals, or an en dash for no reading.
pub fn figure(value: Option<f64>, places: usize) -> String {
    match value {
        Some(value) if value.is_finite() => format!("{value:.places$}"),
        _ => "–".to_owned(),
    }
}

/// One figure of the pill and the bar: the number (mono) and its unit.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Figure {
    pub value: String,
    pub unit: &'static str,
}

/// The pill's and the bar's figures: frame rate, latency, bitrate (`metrics`). The pill also
/// carries the actions the item set shows (capture, microphone, full screen, end session), as
/// the web client's collapsed bar does.
pub fn figures(readout: &Readout) -> Vec<Figure> {
    vec![
        Figure {
            value: figure(readout.fps, 0),
            unit: "fps",
        },
        Figure {
            value: figure(readout.latency_ms, 0),
            unit: "ms",
        },
        Figure {
            value: figure(readout.bitrate_mbps, 1),
            unit: "Mbps",
        },
    ]
}

/// The connection glyph's reading (`signalQuality`): four levels, each with its bars lit and its
/// colour (owner review 2026-11-26, item 6: green when full, amber as it degrades, red when bad).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum Signal {
    Excellent,
    Good,
    Fair,
    Poor,
    /// No media path: nothing is measured, so the glyph says so rather than "poor".
    None,
}

/// The colour a signal level's lit bars take: the `success`, `warning` and `danger` tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum SignalTone {
    Success,
    Warning,
    Danger,
}

impl Signal {
    pub fn label(self) -> &'static str {
        match self {
            Signal::Excellent => "Connection is excellent",
            Signal::Good => "Connection is good",
            Signal::Fair => "Connection is fair",
            Signal::Poor => "Connection is poor",
            Signal::None => "No signal",
        }
    }

    /// Bars lit of four, rising: the cue that does not rest on colour.
    pub fn bars(self) -> usize {
        match self {
            Signal::Excellent => 4,
            Signal::Good => 3,
            Signal::Fair => 2,
            Signal::Poor => 1,
            Signal::None => 0,
        }
    }

    pub fn tone(self) -> SignalTone {
        match self {
            Signal::Excellent | Signal::Good => SignalTone::Success,
            Signal::Fair => SignalTone::Warning,
            Signal::Poor | Signal::None => SignalTone::Danger,
        }
    }
}

/// `signalQuality`, with the web client's thresholds: no media path is no signal; a freeze, heavy
/// loss or wide pacing jitter is poor, and so is a stream that delivered frames and now decodes
/// none; some loss or fair jitter is fair; smooth, clean and moving is excellent; else good.
pub fn signal(readout: &Readout) -> Signal {
    if !readout.media_up {
        return Signal::None;
    }
    let lost = readout.packets_lost_per_s.unwrap_or(0.0);
    let sigma = readout.present_sigma_ms;
    let fps = readout.fps.unwrap_or(0.0);
    if readout.freezes_per_s.unwrap_or(0.0) > 0.0
        || lost >= PACKETS_LOST_POOR
        || sigma.is_some_and(|sigma| sigma >= SD_POOR_MS)
        || (readout.fps == Some(0.0) && readout.delivered)
    {
        Signal::Poor
    } else if lost >= PACKETS_LOST_FAIR || sigma.is_some_and(|sigma| sigma >= SD_FAIR_MS) {
        Signal::Fair
    } else if sigma.is_some_and(|sigma| sigma < SD_EXCELLENT_MS) && fps > 0.0 && lost == 0.0 {
        if readout.presented {
            Signal::Excellent
        } else {
            Signal::Good
        }
    } else {
        Signal::Good
    }
}

// --- stats -----------------------------------------------------------------------------------

/// One of the Simple view's cards (`CARDS`): the figure now and its last [`SERIES_LEN`] seconds.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct StatCard {
    pub series: Series,
    pub label: &'static str,
    pub value: String,
    pub unit: &'static str,
    /// The samples behind the sparkline, oldest first.
    pub samples: Vec<f64>,
}

/// The Simple view, as the web client's cards: frame rate, latency, bitrate, jitter buffer, each
/// with its sparkline.
pub fn stat_cards(readout: &Readout, history: &StatsHistory) -> Vec<StatCard> {
    [
        (Series::FrameRate, "Frame rate", readout.fps, 0, "fps"),
        (Series::Latency, "Latency", readout.latency_ms, 0, "ms"),
        (Series::Bitrate, "Bitrate", readout.bitrate_mbps, 1, "Mbps"),
        (
            Series::JitterBuffer,
            "Jitter buffer",
            readout.jitter_ms,
            1,
            "ms",
        ),
    ]
    .into_iter()
    .map(|(series, label, value, places, unit)| StatCard {
        series,
        label,
        value: figure(value, places),
        unit,
        samples: history.series(series),
    })
    .collect()
}

/// A sparkline's points, the web client's `sparkPath`: `samples` spread evenly across the width
/// (0 to 1) and scaled between their own lowest and highest (1 at the top; a flat series sits on
/// the floor of a range of 1), drawn in the band 0.1 to 0.9 of the height as the mock's 24 of 30.
/// Empty under two samples.
pub fn spark_points(samples: &[f64]) -> Vec<(f32, f32)> {
    if samples.len() < 2 {
        return Vec::new();
    }
    let lo = samples.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = samples.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let range = if hi - lo > 0.0 { hi - lo } else { 1.0 };
    let last = (samples.len() - 1) as f64;
    samples
        .iter()
        .enumerate()
        .map(|(index, value)| {
            let x = index as f64 / last;
            let y = 0.9 - (value - lo) / range * 0.8;
            (x as f32, y as f32)
        })
        .collect()
}

/// One row of the Detailed view: what, and its reading (mono).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct StatRow {
    pub label: String,
    pub value: String,
    /// The reading fails its check (a falsifier that does not hold).
    pub warn: bool,
}

fn row(label: &str, value: String) -> StatRow {
    StatRow {
        label: label.to_owned(),
        value,
        warn: false,
    }
}

/// A running total with the last second's increase: "2/s · 41".
fn total_and_rate(total: Option<String>, per_s: Option<f64>) -> String {
    match (total, per_s) {
        (Some(total), Some(rate)) => format!("{rate:.0}/s · {total}"),
        (Some(total), None) => total,
        (None, _) => "–".to_owned(),
    }
}

/// The Detailed view's rows: every figure core has about the stream, each named for what it is.
pub fn stat_rows(readout: &Readout) -> Vec<StatRow> {
    let size = match (readout.width, readout.height, readout.stream_fps) {
        (Some(w), Some(h), Some(fps)) => format!("{w}×{h} @ {fps}"),
        _ => "–".to_owned(),
    };
    vec![
        row("Stream", size),
        row("Codec", readout.codec.unwrap_or("–").to_owned()),
        row("Frame rate", format!("{} fps", figure(readout.fps, 0))),
        // The share of decoded frames presented rides on this row: the Detailed view lays its
        // rows out in fixed columns, and a row of its own would open a column of one.
        row(
            "Presented",
            match readout.presented_decoded_ratio {
                Some(ratio) if ratio.is_finite() => format!(
                    "{} fps ({:.0}%)",
                    figure(readout.presented_fps, 0),
                    ratio * 100.0
                ),
                _ => format!("{} fps", figure(readout.presented_fps, 0)),
            },
        ),
        row(
            "Round trip",
            format!("{} ms", figure(readout.latency_ms, 1)),
        ),
        row(
            "Glass to glass",
            format!("{} ms", figure(readout.glass_to_glass_ms, 1)),
        ),
        row("Decode p50", format!("{} ms", figure(readout.decode_ms, 1))),
        row(
            "Frame pacing jitter",
            format!("{} ms", figure(readout.present_sigma_ms, 1)),
        ),
        row(
            "Jitter buffer",
            format!("{} ms", figure(readout.jitter_ms, 1)),
        ),
        row(
            "Packets lost",
            total_and_rate(
                readout.packets_lost.map(|n| n.to_string()),
                readout.packets_lost_per_s,
            ),
        ),
        row(
            "Drops / freezes",
            match (readout.frames_dropped, readout.freezes) {
                (None, None) => "–".to_owned(),
                (dropped, freezes) => format!(
                    "{} / {}",
                    total_and_rate(
                        Some(dropped.unwrap_or(0).to_string()),
                        readout.frames_dropped_per_s
                    ),
                    freezes.unwrap_or(0)
                ),
            },
        ),
        row(
            "Bitrate",
            format!(
                "{} of {} Mbps",
                figure(readout.bitrate_mbps, 1),
                figure(readout.target_bitrate_mbps, 1)
            ),
        ),
    ]
}

/// The server's verdict as the Stats section shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct VerdictLine {
    /// The word, readable (`likely_network` as "Likely network").
    pub word: String,
    /// The same verdict in a few plain words, for Simple stats ("Smooth", "Network is
    /// struggling"); the word and the reason are Detailed's.
    pub plain: String,
    /// Simple stats' one line: the plain verdict and what was measured ("Smooth · 0 drops · 11
    /// ms").
    pub simple: String,
    pub reason: String,
    /// A `likely_*` verdict: a suspicion, drawn as a warning.
    pub likely: bool,
    /// The measurements the verdict rests on, in a player's words.
    pub rows: Vec<StatRow>,
    /// The same measurements as the server sent them (its names, estimators and sample counts),
    /// behind Details.
    pub raw: Vec<StatRow>,
}

/// Compact number for a falsifier figure: integers stay integral.
fn compact(value: f64) -> String {
    if (value.fract() == 0.0 && value.abs() < 1e12) || value.abs() >= 100.0 {
        format!("{value:.0}")
    } else if value.abs() < 1.0 {
        format!("{value:.3}")
    } else {
        format!("{value:.1}")
    }
}

/// A verdict in a few plain words. The control plane's vocabulary is open: a word not named here
/// is read as it came (`word`), never guessed at.
pub fn plain_verdict(verdict: &str, word: &str) -> String {
    match verdict {
        "healthy" | "nominal" => "Smooth",
        "likely_network" | "likely_network_congestion" => "Network is struggling",
        "likely_encoder_saturation" => "The host is struggling",
        "likely_client_presentation_limit" => "This device is struggling",
        "likely_display_pacing" => "Some stutter",
        "likely_thermal_throttle" => "The host is running hot",
        "indeterminate_client_hidden" => "Can't tell while the window is hidden",
        "unknown" | "insufficient" | "inconclusive" => "Not enough data yet",
        _ => word,
    }
    .to_owned()
}

/// Simple stats' verdict line: the plain verdict and the figures that bear on it, from what the
/// stats already hold: "Smooth · 0 drops · 11 ms". A figure not measured is left out.
pub fn simple_verdict(plain: &str, readout: &Readout) -> String {
    let mut line = plain.to_owned();
    if let Some(dropped) = readout.frames_dropped {
        let noun = if dropped == 1 { "drop" } else { "drops" };
        line.push_str(&format!(" · {dropped} {noun}"));
    }
    if let Some(latency) = readout.latency_ms.filter(|ms| ms.is_finite()) {
        line.push_str(&format!(" · {latency:.0} ms"));
    }
    line
}

/// A measurement's name in a player's words. The control plane's names are an open vocabulary: a
/// name not listed is made readable ("some_new_check" as "Some new check"), never dropped.
pub fn plain_falsifier(name: &str) -> String {
    match name {
        "present_sigma" | "present_interval_p95" => "Frame pacing jitter",
        "packet_loss" => "Packet loss",
        "rtt_ms_p95" | "input_rtt" => "Round-trip delay",
        "jitter_ms" | "jitter_buffer_ms" => "Network jitter",
        "decode_ms" | "decode_display_ms" => "Decode time",
        "encode_ms_p95" => "Host encode time",
        "encoder_saturation" | "encoder_saturated" => "Host encoder load",
        _ => {
            let mut text = name.replace('_', " ");
            if let Some(first) = text.get(..1) {
                text = first.to_uppercase() + &text[1..];
            }
            return text;
        }
    }
    .to_owned()
}

/// The verdict line and its falsifier rows (`falsifierRow`).
pub fn verdict_line(verdict: &SessionVerdict, readout: &Readout) -> VerdictLine {
    let mut word = verdict.verdict.replace('_', " ");
    if let Some(first) = word.get(..1) {
        word = first.to_uppercase() + &word[1..];
    }
    let plain = plain_verdict(&verdict.verdict, &word);
    VerdictLine {
        simple: simple_verdict(&plain, readout),
        plain,
        word,
        reason: verdict.reason.clone(),
        likely: verdict.is_likely(),
        rows: verdict
            .falsifiers
            .iter()
            .map(|f| StatRow {
                label: plain_falsifier(&f.name),
                value: match f.value {
                    None => "no samples".to_owned(),
                    Some(value) => {
                        let unit = match f.unit.as_str() {
                            "" | "ratio" => String::new(),
                            unit => format!(" {unit}"),
                        };
                        format!("{} {} {}{unit}", compact(value), f.op, compact(f.threshold))
                    }
                },
                warn: !f.holds,
            })
            .collect(),
        raw: verdict
            .falsifiers
            .iter()
            .map(|f| StatRow {
                label: format!("{} · {}", f.name, f.estimator),
                value: match f.value {
                    None => format!("no samples · n={}", f.n),
                    Some(value) => format!(
                        "{} {} {} · n={}",
                        compact(value),
                        f.op,
                        compact(f.threshold),
                        f.n
                    ),
                },
                warn: !f.holds,
            })
            .collect(),
    }
}

// --- display ---------------------------------------------------------------------------------

/// One choice of a Display row: its element id, its words, and whether it is the one in force.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub selected: bool,
    pub enabled: bool,
}

/// A display change the Display section asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DisplayChange {
    Stream(u32, u32),
    Render(u32, u32),
    Scale(UiScale),
}

/// The render sizes offered (`renderResolutionOptions`): the stream's own size first ("Match
/// stream"), then the ladder's sizes below it at its aspect.
pub fn render_options(stream_w: u32, stream_h: u32) -> Vec<(u32, u32)> {
    if stream_w == 0 || stream_h == 0 {
        return Vec::new();
    }
    let aspect = f64::from(stream_w) / f64::from(stream_h);
    let mut out = vec![(stream_w, stream_h)];
    out.extend(RENDER_LADDER.iter().copied().filter(|&(w, h)| {
        w <= stream_w
            && h <= stream_h
            && (w, h) != (stream_w, stream_h)
            && (f64::from(w) / f64::from(h) - aspect).abs() <= 0.01
    }));
    out
}

/// The scale steps offered, with the session's own value added in order when it is none of them
/// (`UiScaleControl`).
pub fn scale_options(current: Option<UiScale>) -> Vec<UiScale> {
    let mut steps: Vec<UiScale> = UI_SCALE_STEPS
        .iter()
        .filter_map(|thousandths| UiScale::from_f64(f64::from(*thousandths) / 1000.0))
        .collect();
    if let Some(current) = current {
        if !steps.contains(&current) {
            steps.push(current);
            steps.sort_by(|a, b| a.get().total_cmp(&b.get()));
        }
    }
    steps
}

/// A scale as a percentage, as its label and id say it.
pub fn scale_percent(scale: UiScale) -> u32 {
    (scale.get() * 100.0).round() as u32
}

// --- the games section and the swap ------------------------------------------------------------

// --- alerts ----------------------------------------------------------------------------------

/// What an alert is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum AlertKind {
    Network,
    Decode,
    Server,
    /// The sound output's device went (U12).
    Audio,
    /// The session left WebTransport for WebRTC (OF2-P): said once, the stream carries on.
    Transport,
    /// The game switcher's news (core's `SwitchNote`): "Now playing …", or why the switch did not
    /// happen.
    Switch,
    /// A launch asked for from outside the window did not go (`model::outside`).
    Launch,
}

/// How long the switcher's "Now playing" banner stays (the web client's toast default).
pub const SWITCH_NEWS_MS: u64 = 4_000;

/// How long the switcher's failure or slow-switch banner stays: long enough to read twice.
pub const SWITCH_PROBLEM_MS: u64 = 10_000;

/// The switcher's note as a banner over the picture: on every form, captured or not.
pub fn switch_alert(note: &quasar_client_core::session_view::switch::SwitchNote) -> Alert {
    Alert {
        kind: AlertKind::Switch,
        tone: if note.is_problem() {
            Tone::Warning
        } else {
            Tone::Success
        },
        title: note.title(),
        message: note.body(),
        figure: None,
        dismissable: false,
    }
}

/// How long the transport fallback's note stays over the picture once it plays (model clock).
pub const FALLBACK_NOTE_MS: u64 = 8_000;

/// The note over the picture when the engine left WebTransport for WebRTC (core's
/// `ActiveSession::transport_fallback`, the contract's reason). Warning, never blocking: the
/// stream plays on over WebRTC. No raw reason code is shown.
pub fn transport_fallback_alert(reason: &str) -> Alert {
    let why = match reason {
        "connect_timeout" | "connect_failed" => "Ultra-low latency could not connect",
        "auth_failed" => "Ultra-low latency refused this session",
        "decoder_unsupported" | "decode_error" => "Ultra-low latency could not be decoded here",
        "unsupported_version" => {
            "Your host's ultra-low latency link is a version this app does not speak"
        }
        "stream_lost" => "The ultra-low latency link dropped",
        _ => "Ultra-low latency stopped",
    };
    Alert {
        kind: AlertKind::Transport,
        tone: Tone::Warning,
        title: "Switched to the standard connection".to_owned(),
        message: format!("{why}, so this stream carries on over WebRTC."),
        figure: None,
        dismissable: false,
    }
}

/// How loud it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum Tone {
    /// Good news (a switch landed).
    Success,
    Warning,
    Critical,
}

/// One banner over the picture, shown even while input is captured.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Alert {
    pub kind: AlertKind,
    pub tone: Tone,
    pub title: String,
    pub message: String,
    /// A figure after the sentence, set in mono (the rejoin's time left, U9).
    pub figure: Option<String>,
    /// A tap (or click) on it puts it away for the rest of its episode ([`HealthBanner`]).
    pub dismissable: bool,
}

/// The banners for this session (`healthBanner`, the recovery and server banners of
/// `SessionPage`): recovery and a lost host (network or server), the device's decode health, and
/// heavy packet loss. At most one per kind, the most severe first; the device in `form`'s words.
///
/// `device` is the device-health banner's class ([`HealthBanner::shown`]): core's per-window
/// class after the raise and clear delays and the player's dismissal, so a warning neither
/// flickers on one bad window nor stays up once playback has recovered. Core's hard failure
/// (`client_unsupported`) is read from the session as it is, at once and not dismissable.
pub fn alerts(
    state: &PlayerState,
    session: &ActiveSession,
    readout: &Readout,
    device: Option<ClientHealth>,
    form: crate::device::Form,
) -> Vec<Alert> {
    // The device-health banner goes away when tapped, but not on a TV: the remote cannot focus it
    // there, so it only clears itself (`HealthBanner`).
    let dismissable = form != crate::device::Form::Tv;
    let mut out = Vec::new();
    match session.phase {
        PlaybackPhase::HostLost | PlaybackPhase::Failover => out.push(Alert {
            kind: AlertKind::Server,
            tone: Tone::Critical,
            title: "The host stopped responding".into(),
            message: "Quasar is moving this session to another host. Your game state may be \
                      lost."
                .into(),
            figure: None,
            dismissable: false,
        }),
        PlaybackPhase::Reconnecting | PlaybackPhase::Reattaching => out.push(Alert {
            kind: AlertKind::Network,
            tone: Tone::Warning,
            title: "Recovering connection".into(),
            message: "The stream dropped; Photon is reconnecting.".into(),
            figure: None,
            dismissable: false,
        }),
        _ => {}
    }
    let unsupported = session.stream_health.health_class() == Some(ClientHealth::ClientUnsupported);
    match device {
        _ if unsupported => out.push(Alert {
            kind: AlertKind::Decode,
            tone: Tone::Critical,
            title: form.words("This stream isn't supported on {this}"),
            message: "The video arrives but cannot be decoded. End the session and try a \
                      different stream quality."
                .into(),
            figure: None,
            dismissable: false,
        }),
        Some(ClientHealth::DecodeDegrading) => out.push(Alert {
            kind: AlertKind::Decode,
            tone: Tone::Warning,
            title: form.words("{This} is struggling to decode the stream"),
            message: "Try a lower resolution for smoother playback.".into(),
            figure: None,
            dismissable,
        }),
        Some(ClientHealth::PresentationDegrading) => out.push(Alert {
            kind: AlertKind::Decode,
            tone: Tone::Warning,
            title: form.words("{This} can't keep up with the frame rate"),
            message: "Playback is choppy even though the network is fine. Try a lower \
                      resolution or frame rate."
                .into(),
            figure: None,
            dismissable,
        }),
        _ => {}
    }
    if !out.iter().any(|alert| alert.kind == AlertKind::Network)
        && readout.packets_lost_per_s.unwrap_or(0.0) >= PACKETS_LOST_POOR
    {
        out.push(Alert {
            kind: AlertKind::Network,
            tone: Tone::Warning,
            title: "Reduced stream quality".into(),
            message: "Your network is struggling; packets are being lost.".into(),
            figure: None,
            dismissable: false,
        });
    }
    if let Some(problem) = &state.problem {
        if !out.iter().any(|alert| alert.kind == AlertKind::Server)
            && session.phase == PlaybackPhase::Playing
        {
            if problem.kind == quasar_client_core::player::ProblemKind::Authentication {
                // Mid-stream sign-in expiry or revocation: media keeps playing, so surface one
                // plain, dismissable warning instead of a permanent critical raw-error banner.
                // Keep at most one `dismissable: true` alert on screen (`HUD_ALERT_DISMISS`).
                out.push(Alert {
                    kind: AlertKind::Server,
                    tone: Tone::Warning,
                    title: "Your sign-in has expired".into(),
                    message: "The game goes on; sign in again when you are done.".into(),
                    figure: None,
                    dismissable: dismissable && !out.iter().any(|alert| alert.dismissable),
                });
            } else {
                out.push(Alert {
                    kind: AlertKind::Server,
                    tone: if problem.retryable {
                        Tone::Warning
                    } else {
                        Tone::Critical
                    },
                    title: "The server reported a problem".into(),
                    message: problem.message.clone(),
                    figure: None,
                    dismissable: false,
                });
            }
        }
    }
    out.sort_by_key(|alert| match alert.tone {
        Tone::Critical => 0,
        Tone::Warning => 1,
        Tone::Success => 2,
    });
    out
}

// --- the device-health banner ----------------------------------------------------------------

/// How long the device must keep struggling before its banner goes up (model clock, ms): one bad
/// one-second window is a hiccup, not something to put over the picture.
pub const HEALTH_RAISE_MS: u64 = 3_000;

/// How long playback must stay healthy before a raised banner comes down (model clock, ms). Core
/// classifies each window afresh with no memory (`quasar_client_core::health`), so a figure
/// sitting on a threshold would otherwise take the banner up and down every second.
pub const HEALTH_CLEAR_MS: u64 = 5_000;

/// How long the banner stays before it goes by itself, for the rest of its episode as a dismissal
/// does (#187): a struggle can last the whole session, and captured input leaves no pointer to
/// dismiss it with. As long as the switcher's problem: long enough to read twice.
pub const HEALTH_SHOWN_MS: u64 = SWITCH_PROBLEM_MS;

/// The share of the stream's frame rate the decoder must deliver for a slow decode to count as
/// keeping up ([`device_health`]).
pub const DECODE_KEEPS_UP: f64 = 0.9;

/// The device's health as its banner reads it: core's class for the window, except that a decode
/// verdict is set aside while the decoder still delivers the stream's frame rate.
///
/// Core calls decode degrading when the decoder's median time reaches 85% of one frame's budget
/// (`1000 / fps`). That time is measured from the parser's output to the decoder's, so it is the
/// decoder's latency, not its cost: a hardware decoder that works asynchronously (VideoToolbox on
/// iOS and tvOS) holds several frames in flight and can take longer than one frame interval for
/// each while delivering every frame on time. On a 120 Hz iPhone the stream runs at 120 fps, the
/// budget is about 7 ms, and the banner stood over a stream that played at its full rate. The
/// decoded rate says whether the decoder is falling behind; only then is it struggling.
pub fn device_health(session: &ActiveSession) -> Option<ClientHealth> {
    let class = session.stream_health.health_class()?;
    if class == ClientHealth::DecodeDegrading && decoder_keeps_up(session) {
        return Some(ClientHealth::Smooth);
    }
    Some(class)
}

/// The decoder delivered at least [`DECODE_KEEPS_UP`] of the stream's frame rate over the newest
/// second. Unknown (no rate measured, or no stream rate) is not keeping up: core's verdict
/// stands.
fn decoder_keeps_up(session: &ActiveSession) -> bool {
    let target = session
        .stream
        .as_ref()
        .map(|stream| stream.fps)
        .filter(|fps| *fps > 0);
    match (session.stream_health.decoded_fps, target) {
        (Some(decoded), Some(fps)) => decoded >= f64::from(fps) * DECODE_KEEPS_UP,
        _ => false,
    }
}

/// The device-health banner over time: raised once the device has struggled for
/// [`HEALTH_RAISE_MS`], lowered once it has kept up for [`HEALTH_CLEAR_MS`], and put away for the
/// rest of that episode by the player, or by itself after [`HEALTH_SHOWN_MS`]. An episode runs from the raise to the clear; the next one
/// shows again. The model holds one per session and feeds it every refresh
/// (`AppModel::follow_hud`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HealthBanner {
    /// Since when the device has been struggling, while no episode is up.
    struggling_since: Option<u64>,
    /// The episode up: the latest struggling class, which its banner words.
    episode: Option<ClientHealth>,
    /// Since when the device has kept up, while an episode is up.
    healthy_since: Option<u64>,
    /// When the episode's banner went up.
    raised_at: u64,
    /// The player put this episode's banner away, or its time was up.
    dismissed: bool,
}

impl HealthBanner {
    /// One reading of [`device_health`] at `now` (model clock, ms). `None` (nothing measured) and
    /// every class but the two struggling ones count as keeping up. Whether the banner shown
    /// changed.
    pub fn observe(&mut self, now: u64, health: Option<ClientHealth>) -> bool {
        let before = self.shown();
        let struggling = health.filter(|class| {
            matches!(
                class,
                ClientHealth::DecodeDegrading | ClientHealth::PresentationDegrading
            )
        });
        match (self.episode, struggling) {
            (None, Some(class)) => {
                let since = *self.struggling_since.get_or_insert(now);
                if now.saturating_sub(since) >= HEALTH_RAISE_MS {
                    *self = HealthBanner {
                        episode: Some(class),
                        raised_at: now,
                        ..HealthBanner::default()
                    };
                }
            }
            (None, None) => self.struggling_since = None,
            (Some(_), Some(class)) => {
                self.episode = Some(class);
                self.healthy_since = None;
            }
            (Some(_), None) => {
                let since = *self.healthy_since.get_or_insert(now);
                if now.saturating_sub(since) >= HEALTH_CLEAR_MS {
                    *self = HealthBanner::default();
                }
            }
        }
        self.shown() != before
    }

    /// The class the banner shows now: the episode's, unless the player put it away.
    pub fn shown(&self) -> Option<ClientHealth> {
        self.episode.filter(|_| !self.dismissed)
    }

    /// The player tapped the banner: gone until this episode ends. Whether it was showing.
    pub fn dismiss(&mut self) -> bool {
        let showing = self.shown().is_some();
        self.dismissed |= showing;
        showing
    }

    /// The banner's time is up at `now` (model clock, ms): gone until this episode ends, as if
    /// tapped. Called on every refresh, playing or not: the banner is on screen either way.
    /// Whether it was showing until now.
    pub fn expire(&mut self, now: u64) -> bool {
        now.saturating_sub(self.raised_at) >= HEALTH_SHOWN_MS && self.dismiss()
    }

    /// Playback stopped (reconnecting, reattaching, swapping, backgrounded): the readings pause,
    /// so neither timer runs across the gap. A struggle or a recovery counts again from the next
    /// reading while playing; the episode up, and the player's dismissal of it, stay.
    pub fn pause(&mut self) {
        self.struggling_since = None;
        self.healthy_since = None;
    }
}

// --- what is drawn ---------------------------------------------------------------------------

/// Display's notes, one under each control, in the web client's words (`DisplayPane`,
/// `STREAM_RESOLUTION_NOTE`, `renderResolutionNote`, `UI_SCALE_NOTE`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct DisplayNotes {
    /// The host's ladder owns the size now: "Auto · 1280×720" (`streamRowLabel`).
    pub stream_auto: Option<String>,
    pub stream: String,
    pub render: String,
    pub scale: String,
}

/// The stream row's note: what it changes, or that there is nothing to choose.
pub const STREAM_RESOLUTION_NOTE: &str =
    "Changes what is encoded and sent to you; the app keeps drawing at its own size.";
pub const STREAM_ONE_RESOLUTION_NOTE: &str =
    "This session has one stream resolution, so there is nothing to choose.";
pub const STREAM_RESIZE_UNSUPPORTED_NOTE: &str =
    "This session's encoder can't change stream resolution live.";
pub const UI_SCALE_NOTE: &str = "Scales the host desktop's UI; games ignore it.";

/// The notes for a session encoding `current` (w, h) now, with `choices` stream sizes to pick
/// from; `auto` when the host's ladder owns the size. Render keeps the stream at the size encoded
/// now, not the launch size (the ladder may have moved it).
pub fn display_notes(
    current: (u32, u32),
    choices: usize,
    resizable: bool,
    auto: bool,
) -> DisplayNotes {
    let stream = if !resizable {
        STREAM_RESIZE_UNSUPPORTED_NOTE
    } else if choices > 1 {
        STREAM_RESOLUTION_NOTE
    } else {
        STREAM_ONE_RESOLUTION_NOTE
    };
    DisplayNotes {
        stream_auto: auto.then(|| format!("Auto · {}×{}", current.0, current.1)),
        stream: stream.to_owned(),
        render: format!(
            "Keeps the stream at {}×{}. Desktops redraw at the new size; some launchers (Steam \
             Big Picture) keep their launch resolution.",
            current.0, current.1
        ),
        scale: UI_SCALE_NOTE.to_owned(),
    }
}

/// A game the Switch game section offers.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct GameRow {
    pub app_id: Uuid,
    pub name: String,
    /// The app playing now: listed first, not pickable.
    pub current: bool,
    /// Its cover (the library tile's crop), drawn through the library's artwork cache; `None`
    /// draws the placeholder with its initials.
    #[cfg_attr(feature = "automation", serde(skip))]
    pub art: Option<quasar_client_core::artwork::ArtAsset>,
}

impl GameRow {
    pub fn id(&self) -> String {
        elements::hud_game(self.app_id)
    }
}

/// The microphone control (U12, `model::audio`): core's state and macOS's permission.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Mic {
    pub on: bool,
    pub state: super::audio::MicState,
    /// Why a press does not simply toggle it, when it does not.
    pub unavailable: Option<&'static str>,
    /// A press asked for on (`true`) or off and core has not said it is in effect yet: the
    /// control shows that state, pending, at once (CF-3). `on` and `state` stay core's.
    pub pending: Option<bool>,
}

impl Mic {
    /// The control in `state`, its reasons in `form`'s words.
    pub fn of(state: super::audio::MicState, form: crate::device::Form) -> Mic {
        Mic {
            on: state == super::audio::MicState::On,
            state,
            unavailable: state.reason(form),
            pending: None,
        }
    }

    /// The same, switching to `pending`.
    pub fn pending(self, pending: Option<bool>) -> Mic {
        Mic { pending, ..self }
    }

    /// What the control shows: the state asked for while it is on its way, else core's.
    pub fn shown_on(&self) -> bool {
        self.pending.unwrap_or(self.on)
    }
}

/// The game switcher's scene: core's `session_view::switch::SwitchView` (stage, words, timing).
pub type SwapView = quasar_client_core::session_view::switch::SwitchView;

/// What an open shelf's content depth is remembered by (`room::hud_depth_fit`): the section, how
/// it is shown, the dock, the region's width (to [`SHELF_WIDTH_STEP`]) and what it holds (the
/// counts and notes that change its depth). `hud_view` measures the content each frame and the
/// model keeps the last depth for each, so going back to a section opens it at its own depth at
/// once, and a resize or a change of content is a key of its own, never a stale depth (PR #389
/// review).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShelfKey {
    pub tab: HudTab,
    pub dock: Dock,
    pub stats_detailed: bool,
    pub stats_details_open: bool,
    /// The region's width in steps of [`SHELF_WIDTH_STEP`] points (0 while it is not known).
    pub width: u32,
    /// A signature of the content that changes the section's depth.
    pub content: u64,
}

impl ShelfKey {
    /// The same section on the same dock, shown the same way (its width or content aside): a
    /// change of this is a new section, which opens scrolled to its top.
    pub fn same_section(&self, other: &ShelfKey) -> bool {
        (
            self.tab,
            self.dock,
            self.stats_detailed,
            self.stats_details_open,
        ) == (
            other.tab,
            other.dock,
            other.stats_detailed,
            other.stats_details_open,
        )
    }
}

/// The width steps a shelf's remembered depth is kept in (points): narrower than a line of the
/// shelf's controls rewraps.
pub const SHELF_WIDTH_STEP: f64 = 8.0;

/// The HUD's props: everything `hud_view.rs` draws, nothing it decides.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct HudView {
    pub level: Level,
    /// The section open in the shelf.
    pub tab: Option<HudTab>,
    pub prefs: HudPrefs,
    pub title: String,
    pub codec: Option<&'static str>,
    pub signal: Signal,
    pub figures: Vec<Figure>,
    pub captured: bool,
    pub mic: Mic,
    /// The preference change in flight has not been answered.
    pub prefs_saving: bool,
    /// A refused change, in words (the shown value was put back).
    pub notice: Option<String>,
    pub alerts: Vec<Alert>,
    pub swap: Option<SwapView>,
    // The sections.
    pub games: Vec<GameRow>,
    pub stats_detailed: bool,
    /// Detailed stats' Details disclosure: the server's own lines.
    pub stats_details_open: bool,
    pub cards: Vec<StatCard>,
    pub rows: Vec<StatRow>,
    /// Detailed stats' connection details, a line each (`session_view::connection::lines`).
    pub connection: Vec<String>,
    pub verdict: Option<VerdictLine>,
    pub stream_choices: Vec<Choice>,
    pub render_choices: Vec<Choice>,
    pub scale_choices: Vec<Choice>,
    pub display_busy: bool,
    /// Why the display controls are missing or limited, when they are.
    pub display_note: Option<String>,
    /// What each Display control does, under it (`DisplayPane`'s notes).
    pub display_notes: DisplayNotes,
    pub pads: usize,
    pub swap_ab: bool,
    /// The sound outputs (U12): System default and each device, the one in use selected.
    pub outputs: Vec<Choice>,
    /// The video region's width in points, when it is known: on a narrow window the bar drops
    /// the app's name and then the codec chip ([`HudView::bar_shows`]). `None`: the whole bar.
    pub region_w: Option<f64>,
    /// The actions this device can offer at all, whatever the item set asks for.
    pub controls: HudControls,
    /// Drawn in the on-screen pad's pane, not over the picture: the split layout (a screen half
    /// folded on a table, or the person's split setting; `touch::SessionSplit`). It lies on the
    /// pane's top edge then, whatever the person's dock ([`HudView::dock`]), and the picture
    /// makes no room for it.
    pub below: bool,
}

impl HudView {
    /// The edge the HUD is drawn on: the person's dock, or the top edge of the pad's pane while
    /// it is drawn there ([`HudView::below`]). The Display section still shows the person's.
    pub fn dock(&self) -> Dock {
        if self.below {
            Dock::Top
        } else {
            self.prefs.dock
        }
    }
}

/// The HUD actions a device offers ([`HudControls::of`]). The item set (`HudPrefs`) is the
/// account's and the same on every device; this is what the device itself has, and an action it
/// lacks is never drawn, whatever the item set says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct HudControls {
    /// Capture or release the mouse and keyboard: a pointer to capture.
    pub capture: bool,
    /// The microphone switch.
    pub mic: bool,
    /// Full screen: a window that is not always full screen.
    pub fullscreen: bool,
    /// Swap A and B in Photon's menus. Not on a TV: tvOS turns a controller's A and B into the
    /// remote's Select and Menu in every menu itself, so the app never sees them there.
    pub swap_ab: bool,
}

impl HudControls {
    /// Every action: the desktop's set.
    pub const ALL: HudControls = HudControls {
        capture: true,
        mic: true,
        fullscreen: true,
        swap_ab: true,
    };

    /// What `form` offers. A desktop window has a pointer to capture and a window to make full
    /// screen, and shows the microphone even when this build cannot capture (the switch says
    /// why). A phone, a pad or a TV is always full screen and has no pointer to capture, and
    /// shows the microphone only when the platform can capture sound (`Audio::can_capture`):
    /// an Apple TV has no microphone to offer.
    pub fn of(form: crate::device::Form, can_capture: bool) -> HudControls {
        if form.is_desktop() {
            return HudControls::ALL;
        }
        HudControls {
            capture: false,
            mic: can_capture,
            fullscreen: false,
            swap_ab: form != crate::device::Form::Tv,
        }
    }
}

/// Whether a session draws the transparent strip that drags its window (macOS, no title bar):
/// only released and windowed (`bar_hidden`: captured, full screen or the handoff's fade), over
/// the picture and not over the loader's or a card's stage. It lies under the HUD (on any dock)
/// and its alerts, so those keep their presses.
pub fn title_drag(captured: bool, bar_hidden: bool, loader: bool, card: bool) -> bool {
    !captured && !bar_hidden && !loader && !card
}

/// The bar's widths as laid out (measured off `hud-bar-w720`), in points, for what it has room
/// for: its padding and gaps; a 28 pt icon button and the gap after it; the connection glyph; a
/// figure's mono digit and its unit's letter (`t-sm`, `t-xs`); a hint letter (`t-xs`); the codec
/// chip; a letter of the app's name (`t-sm` semibold, at most a shelf column).
const BAR_FRAME_W: f64 = 55.0;
const BAR_BUTTON_W: f64 = 32.0;
const BAR_DIVIDER_W: f64 = 5.0;
const BAR_SIGNAL_W: f64 = 24.0;
const BAR_DIGIT_W: f64 = 8.0;
const BAR_UNIT_CHAR_W: f64 = 6.5;
const BAR_FIGURE_GAP: f64 = 12.0;
const BAR_HINT_CHAR_W: f64 = 6.0;
const BAR_CODEC_W: f64 = 43.0;
const BAR_TITLE_CHAR_W: f64 = 7.5;
const BAR_TITLE_MAX_W: f64 = 180.0;
/// The longest focused control's name and chord the hint slot must keep whole ("Capture or
/// release input (⌃⌥⇧Z)"): reserved whatever is focused, so focus moving does not reflow the bar.
const BAR_HINT_CHARS: usize = 32;

/// What a top or bottom bar has room for at its region's width.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BarFit {
    pub title: bool,
    pub codec: bool,
}

/// Below this region width (points) a shelf's sections stack their heading over their body and
/// their cards over each other (a phone's width), whatever the dock.
pub const SHELF_STACK_BELOW: f64 = 600.0;

impl HudView {
    /// The shelf is laid out for a narrow region ([`SHELF_STACK_BELOW`]).
    pub fn compact(&self) -> bool {
        self.region_w.is_some_and(|width| width < SHELF_STACK_BELOW)
    }

    /// The open shelf's key, on a top or bottom dock (a side shelf keeps its token width); `None`
    /// with no shelf open.
    pub fn shelf_key(&self) -> Option<ShelfKey> {
        if self.level != Level::Shelf || !self.dock().horizontal() {
            return None;
        }
        use std::hash::{Hash as _, Hasher as _};
        let mut content = std::collections::hash_map::DefaultHasher::new();
        (
            self.games.len(),
            self.cards.len(),
            self.rows.len(),
            self.verdict.as_ref().map(|verdict| {
                (
                    verdict.rows.len(),
                    verdict.raw.len(),
                    verdict.reason.len(),
                    verdict.simple.len(),
                )
            }),
        )
            .hash(&mut content);
        (
            self.stream_choices.len(),
            self.render_choices.len(),
            self.scale_choices.len(),
            self.display_busy,
            self.display_note.is_some(),
            self.prefs_saving,
            self.outputs.len(),
            self.mic.unavailable.is_some(),
            self.pads,
        )
            .hash(&mut content);
        let width = self
            .region_w
            .filter(|width| width.is_finite() && *width > 0.0)
            .map_or(0, |width| (width / SHELF_WIDTH_STEP).round() as u32);
        self.tab.map(|tab| ShelfKey {
            tab,
            dock: self.dock(),
            stats_detailed: self.stats_detailed,
            stats_details_open: self.stats_details_open,
            width,
            content: content.finish(),
        })
    }

    /// The width a top or bottom bar needs without the app's name and the codec chip: its
    /// controls (the sections when summoned, the actions, the chevron), the connection glyph and
    /// the figures it shows, and the hint slot kept whole for the longest focused name, or the
    /// notice holding it.
    pub fn bar_base_w(&self) -> f64 {
        let summoned = matches!(self.level, Level::Bar | Level::Shelf);
        let tabs = if summoned { HudTab::ALL.len() } else { 0 };
        let buttons = tabs + self.action_ids().len() + 1;
        let mut width = BAR_FRAME_W + buttons as f64 * BAR_BUTTON_W;
        if summoned {
            width += BAR_DIVIDER_W;
        }
        let items = &self.prefs.items;
        if items.signal {
            width += BAR_SIGNAL_W;
        }
        if items.metrics {
            width += self
                .figures
                .iter()
                .map(|figure| {
                    figure.value.chars().count() as f64 * BAR_DIGIT_W
                        + figure.unit.chars().count() as f64 * BAR_UNIT_CHAR_W
                        + BAR_FIGURE_GAP
                })
                .sum::<f64>();
        }
        let hint = self.notice.as_ref().map_or(BAR_HINT_CHARS, |notice| {
            notice.chars().count().max(BAR_HINT_CHARS)
        });
        width + hint as f64 * BAR_HINT_CHAR_W
    }

    /// What the bar shows of the readout's optional parts in the width it has (the region's,
    /// after its own controls, figures and the hint slot or notice): the app's name goes first,
    /// then the codec chip. A side bar draws neither by this (its shelf heading carries the
    /// name). An unknown width keeps the whole bar.
    pub fn bar_shows(&self) -> BarFit {
        let Some(width) = self.region_w else {
            return BarFit {
                title: self.prefs.items.identity,
                codec: self.prefs.items.codec,
            };
        };
        let codec_w = if self.prefs.items.codec && self.codec.is_some() {
            BAR_CODEC_W
        } else {
            0.0
        };
        let title_w = (self.title.chars().count() as f64 * BAR_TITLE_CHAR_W + BAR_FIGURE_GAP)
            .min(BAR_TITLE_MAX_W);
        let base = self.bar_base_w();
        BarFit {
            codec: self.prefs.items.codec && base + codec_w <= width,
            title: self.prefs.items.identity && base + codec_w + title_w <= width,
        }
    }

    /// The actions the item set shows, in their order: capture, microphone, full screen, end
    /// session. They are on the pill too, so a released session can always be ended.
    pub fn action_ids(&self) -> Vec<String> {
        let items = &self.prefs.items;
        let has = self.controls;
        let mut out = Vec::new();
        if items.capture && has.capture {
            out.push(elements::HUD_CAPTURE.to_owned());
        }
        if items.mic && has.mic {
            out.push(elements::HUD_MIC.to_owned());
        }
        if items.fullscreen && has.fullscreen {
            out.push(elements::HUD_FULLSCREEN.to_owned());
        }
        if items.exit {
            out.push(elements::HUD_EXIT.to_owned());
        }
        out
    }

    /// The controls drawn on the HUD's first line, in their order: on the pill the actions and
    /// the chevron that opens the bar; on the bar the four sections, the actions and the chevron
    /// that closes it.
    pub fn bar_ids(&self) -> Vec<String> {
        match self.level {
            Level::Hidden => Vec::new(),
            Level::Pill => {
                let mut out = self.action_ids();
                out.push(elements::HUD_MENU.to_owned());
                out
            }
            Level::Bar | Level::Shelf => {
                let mut out: Vec<String> = HudTab::ALL
                    .iter()
                    .map(|tab| elements::hud_tab(*tab))
                    .collect();
                out.extend(self.action_ids());
                out.push(elements::HUD_CLOSE.to_owned());
                out
            }
        }
    }

    /// The shelf's controls, row by row (a row is one line of choices).
    pub fn shelf_rows(&self) -> Vec<Vec<String>> {
        let ids = |choices: &[Choice]| choices.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
        if self.level != Level::Shelf {
            return Vec::new();
        }
        match self.tab {
            None => Vec::new(),
            Some(HudTab::Games) => vec![self.games.iter().map(GameRow::id).collect()],
            Some(HudTab::Input) => {
                let mut rows = Vec::new();
                if self.controls.capture {
                    rows.push(vec![elements::HUD_INPUT_CAPTURE.to_owned()]);
                }
                if self.controls.swap_ab {
                    rows.push(vec![elements::HUD_INPUT_SWAP_AB.to_owned()]);
                }
                if self.mic.state.offers_settings() {
                    rows.push(vec![elements::HUD_MIC_SETTINGS.to_owned()]);
                }
                if !self.outputs.is_empty() {
                    rows.push(ids(&self.outputs));
                }
                rows
            }
            Some(HudTab::Stats) => {
                let mut rows = vec![vec![
                    elements::HUD_STATS_SIMPLE.to_owned(),
                    elements::HUD_STATS_DETAILED.to_owned(),
                ]];
                if self.stats_detailed && self.verdict.is_some() {
                    rows.push(vec![elements::HUD_STATS_DETAILS.to_owned()]);
                }
                rows
            }
            Some(HudTab::Display) => {
                let mut rows = vec![
                    ids(&self.stream_choices),
                    ids(&self.render_choices),
                    ids(&self.scale_choices),
                ];
                rows.push(
                    Preset::NAMED
                        .iter()
                        .map(|preset| elements::hud_preset(*preset))
                        .collect(),
                );
                rows.push(
                    Dock::ALL
                        .iter()
                        .map(|dock| elements::hud_dock(*dock))
                        .collect(),
                );
                rows.push(
                    AutoHide::ALL
                        .iter()
                        .map(|mode| elements::hud_auto_hide(*mode))
                        .collect(),
                );
                rows.retain(|row| !row.is_empty());
                rows
            }
        }
    }

    /// Whether a Display choice may be pressed now.
    pub fn choice_enabled(&self, id: &str) -> Option<bool> {
        self.stream_choices
            .iter()
            .chain(&self.render_choices)
            .chain(&self.scale_choices)
            .chain(&self.outputs)
            .find(|choice| choice.id == id)
            .map(|choice| choice.enabled)
    }
}

#[cfg(test)]
#[path = "hud_tests.rs"]
mod tests;
