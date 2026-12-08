//! The Account page (U10): the web client's account area (`pages/app/account/`, its one-page
//! layout `onepage/`), as rules and a page built from core's account state. GPUI-free: the view
//! (`account_view.rs`) only draws what [`account_page`] decided, and the model's calls
//! (`model::account_ui`) only change [`AccountUi`].
//!
//! The page is one section at a time: a list of the ten sections on the left, the selected
//! section's level-1 card on the right. A card is a column of [`Block`]s, each one row of the
//! focus map (its controls are that row's columns), so the view, the element list and the focus
//! map all walk the same data.

use quasar_client_core::player::{
    AccountState, AccountStatus, DeviceRecord, FieldUpdate, KeyboardLayout, LibraryState,
    MatchCursor, PlayerProblem, ProfilesState, RegionInput, RegionInputField, RegionInputPatch,
    ServerSessionState, SessionRecord, SettingBinding, SteamDialogs,
};
use quasar_client_core::ui::{ActionId, LabelContext};
use uuid::Uuid;

#[path = "account_described.rs"]
pub mod described;

use super::audio::SavedOutput;
use super::hud::{AutoHide, Dock, HudPrefs, Items, Preset};
use super::window::SavedWindow;
use crate::device::Form;
use crate::screens::Masked;

// --- sections ----------------------------------------------------------------------------------

/// The page's sections, in the web client's one-page order (`onepage/sections.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum Section {
    #[default]
    Profile,
    Streaming,
    Region,
    Input,
    Audio,
    Overlay,
    Appearance,
    Devices,
    Password,
    Storage,
    Sessions,
}

impl Section {
    pub const ALL: [Section; 11] = [
        Section::Profile,
        Section::Streaming,
        Section::Region,
        Section::Input,
        Section::Audio,
        Section::Overlay,
        Section::Appearance,
        Section::Devices,
        Section::Password,
        Section::Storage,
        Section::Sessions,
    ];

    /// The section's name in element ids (`account.section.<name>`).
    pub fn name(self) -> &'static str {
        match self {
            Section::Profile => "profile",
            Section::Streaming => "streaming",
            Section::Region => "region",
            Section::Input => "input",
            Section::Audio => "audio",
            Section::Overlay => "overlay",
            Section::Appearance => "appearance",
            Section::Devices => "devices",
            Section::Password => "password",
            Section::Storage => "storage",
            Section::Sessions => "sessions",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Section::Profile => "Profile",
            Section::Streaming => "Stream quality",
            Section::Region => "Region",
            Section::Input => "Input",
            Section::Audio => "Audio",
            Section::Overlay => "In-session overlay",
            Section::Appearance => "Appearance",
            Section::Devices => "Devices",
            Section::Password => "Password",
            Section::Storage => "Storage",
            Section::Sessions => "My sessions",
        }
    }

    /// The web client's sub-line, where it holds here; Appearance and Input say what differs.
    /// The device in `form`'s words.
    pub fn sub_line(self, form: Form) -> &'static str {
        match self {
            Section::Profile => "Who you are signed in as.",
            Section::Streaming => "What a launch from the library asks for.",
            Section::Region => {
                "The clock, language and formats your games and desktops start with. Follows you \
                 to every device and applies from your next launch."
            }
            Section::Input => {
                "Keyboard, mouse and controller. Follows you to every device and applies from \
                 your next launch."
            }
            Section::Audio => crate::form_text!(
                form,
                "The microphone and where a stream's sound plays, on {this}."
            ),
            Section::Overlay => "The strip over a running session. Follows you to every device.",
            Section::Appearance => crate::form_text!(form, "How Photon looks on {this}."),
            Section::Devices => "Everything signed in to your account.",
            Section::Password => "Changing it signs out every device.",
            Section::Storage => "Save data kept for your apps.",
            Section::Sessions => "What is running under your account now.",
        }
    }

    pub fn parse(name: &str) -> Option<Section> {
        Section::ALL
            .into_iter()
            .find(|section| section.name() == name)
    }

    /// The section row's element id.
    pub fn id(self) -> String {
        format!("account.section.{}", self.name())
    }
}

// --- kept on this Mac --------------------------------------------------------------------------

/// The theme the browse surfaces are drawn in (Account > Appearance): the design module's own
/// choice, so the view sets it with no mapping. Session surfaces are dark whatever it says.
pub use crate::design::ThemeChoice;

/// The text size (Account > Appearance), kept on this Mac beside the theme.
pub use crate::design::TextSize;

/// Appearance's text size choice, `account.appearance.text.<name>`.
pub const APPEARANCE_TEXT: &str = "account.appearance.text.";

/// What this Mac keeps for the person, whoever is signed in: the theme (Dark until another is
/// picked), the menus' A/B swap, whether a launch goes full screen (on until turned off), and the
/// window's frame (U11). The web client keeps its theme and `launchImmersive` on the device too
/// (`localStorage`).
#[derive(Debug, Clone, PartialEq)]
pub struct LocalPrefs {
    pub theme: ThemeChoice,
    pub text_size: TextSize,
    pub swap_ab: bool,
    pub launch_fullscreen: bool,
    pub window: Option<SavedWindow>,
    /// Where a stream's sound plays (U12, Account › Audio); `None` is System default.
    pub audio_output: Option<SavedOutput>,
    /// A phone's or a tablet's touch settings (`model::touch`): the on-screen pad's Auto, On or
    /// Off, and the split layout.
    pub touch: super::touch::TouchPrefs,
}

impl Default for LocalPrefs {
    fn default() -> Self {
        LocalPrefs {
            theme: ThemeChoice::default(),
            text_size: TextSize::default(),
            swap_ab: false,
            launch_fullscreen: true,
            window: None,
            audio_output: None,
            touch: super::touch::TouchPrefs::default(),
        }
    }
}

impl LocalPrefs {
    /// `key=value` lines: nothing to parse wrongly, and an unknown line is ignored.
    pub fn encode(&self) -> Vec<u8> {
        let mut text = format!(
            "theme={}\ntext_size={}\nswap_ab={}\nlaunch_fullscreen={}\ntouch_pad={}\ntouch_split={}\n",
            self.theme.name(),
            self.text_size.name(),
            self.swap_ab,
            self.launch_fullscreen,
            self.touch.pad.key(),
            self.touch.split
        );
        if let Some(window) = &self.window {
            text.push_str(&window.encode());
        }
        if let Some(output) = &self.audio_output {
            // One line each: a line break inside a name would end its value early.
            let line = |value: &str| value.replace(['\n', '\r'], " ");
            text.push_str(&format!(
                "audio_output={}\naudio_output_name={}\n",
                line(&output.uid),
                line(&output.name)
            ));
        }
        text.into_bytes()
    }

    /// The preferences in `bytes`; anything unreadable is the default.
    pub fn decode(bytes: &[u8]) -> LocalPrefs {
        let mut prefs = LocalPrefs::default();
        let Ok(text) = std::str::from_utf8(bytes) else {
            return prefs;
        };
        let (mut fullscreen, mut display) = (false, None);
        let (mut output_uid, mut output_name) = (None, None);
        for line in text.lines() {
            match line.split_once('=') {
                Some(("theme", value)) => {
                    prefs.theme = ThemeChoice::from_name(value.trim()).unwrap_or_default();
                }
                Some(("text_size", value)) => {
                    prefs.text_size = TextSize::from_name(value.trim()).unwrap_or_default();
                }
                Some(("swap_ab", value)) => prefs.swap_ab = value.trim() == "true",
                Some(("touch_pad", value)) => {
                    prefs.touch.pad =
                        super::touch::PadChoice::parse(value.trim()).unwrap_or_default();
                }
                Some(("touch_split", value)) => prefs.touch.split = value.trim() == "true",
                Some(("launch_fullscreen", value)) => {
                    prefs.launch_fullscreen = value.trim() != "false";
                }
                Some(("window", value)) => prefs.window = SavedWindow::decode_frame(value),
                Some(("window_fullscreen", value)) => fullscreen = value.trim() == "true",
                Some(("window_display", value)) => display = SavedWindow::decode_display(value),
                Some(("audio_output", value)) if !value.trim().is_empty() => {
                    output_uid = Some(value.trim().to_owned());
                }
                Some(("audio_output_name", value)) => output_name = Some(value.trim().to_owned()),
                _ => {}
            }
        }
        prefs.audio_output = output_uid.map(|uid| SavedOutput {
            name: output_name
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| uid.clone()),
            uid,
        });
        if let Some(window) = prefs.window.as_mut() {
            window.fullscreen = fullscreen;
            window.display = display;
        }
        prefs
    }
}

// --- the page's props --------------------------------------------------------------------------

/// The Account page: the section list, the selected section's card, and a dialog over it.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Account {
    pub selected: Section,
    pub sections: Vec<SectionRow>,
    pub card: Card,
    pub dialog: Option<Dialog>,
    /// How the section list and the card share the window ([`account_layout`]).
    pub layout: AccountLayout,
}

/// The Account card's way back to the section list where the two are not side by side
/// ([`AccountLayout::Card`]).
pub const ACCOUNT_BACK: &str = "account.back";

/// How the Account page lays out its section list and the selected section's card.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub enum AccountLayout {
    /// Side by side: the list leading, the card beside it (a regular width).
    #[default]
    Split,
    /// A compact width, nothing chosen yet: the section list alone (a drill-in list).
    List,
    /// A compact width, a section chosen: its card alone, with a way back to the list.
    Card,
    /// Half folded with the fold top to bottom (an iPhone Duo held as a book): the list in the
    /// leading half and the card in the trailing one, the band between them empty. Window
    /// points from the leading edge.
    Beside { fold_left: f32, fold_right: f32 },
    /// Half folded across (an iPhone Duo on a table): the card above the band, the section list
    /// below it (the HIG's content above, controls below), nothing in the band. Window points
    /// from the top.
    Across { fold_top: f32, fold_bottom: f32 },
}

impl AccountLayout {
    /// The section list is drawn.
    pub fn shows_sections(self) -> bool {
        self != AccountLayout::Card
    }

    /// The selected section's card is drawn.
    pub fn shows_card(self) -> bool {
        self != AccountLayout::List
    }

    /// Half folded: the list and the card each on one side of the fold band.
    pub fn folded(self) -> bool {
        matches!(
            self,
            AccountLayout::Beside { .. } | AccountLayout::Across { .. }
        )
    }
}

/// The Account page's layout in a window `width` token points wide (window points over the
/// frame's layout scale, `design::applied_layout_scale`; `None`: not laid out yet), at the
/// screen's fold `posture`, with a section `drilled` into on a compact width. A fold wins over
/// the width: each half has room for one of the two. Below `account-split-min-w` the list and
/// the card take turns (the list, then the card a row opens); at or above it they sit side by
/// side, as on every desktop window (whose minimum is wider).
pub fn account_layout(
    width: Option<f64>,
    posture: crate::model::touch::Posture,
    drilled: bool,
) -> AccountLayout {
    if let Some((fold_top, fold_bottom)) = posture.across_band() {
        return AccountLayout::Across {
            fold_top: fold_top as f32,
            fold_bottom: fold_bottom as f32,
        };
    }
    if let Some((fold_left, fold_right)) = posture.upright_band() {
        return AccountLayout::Beside {
            fold_left: fold_left as f32,
            fold_right: fold_right as f32,
        };
    }
    match width {
        Some(width) if width < f64::from(crate::design::tokens::ACCOUNT_SPLIT_MIN_W) => {
            if drilled {
                AccountLayout::Card
            } else {
                AccountLayout::List
            }
        }
        _ => AccountLayout::Split,
    }
}

impl Account {
    /// Every element id the card draws that takes a press, a toggle or text, in drawing order.
    pub fn card_ids(&self) -> Vec<String> {
        self.card
            .blocks
            .iter()
            .flat_map(|block| block.controls().into_iter().map(|c| c.id))
            .collect()
    }

    /// The card's first control that can take focus, if any.
    pub fn first_control(&self) -> Option<String> {
        self.card
            .blocks
            .iter()
            .flat_map(Block::controls)
            .find(|control| control.enabled)
            .map(|control| control.id)
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct SectionRow {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// One level-1 card: its head and its blocks.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Card {
    pub title: String,
    pub sub: String,
    pub blocks: Vec<Block>,
}

/// How a line of words reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum Tone {
    /// Secondary text.
    Muted,
    /// A warning (amber).
    Warn,
    /// An error (red, assertive).
    Error,
    /// A save that went through.
    Ok,
}

/// A button's weight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum ButtonKind {
    /// The neutral Play pair: the card's one main action.
    Primary,
    /// A quiet button.
    Quiet,
}

impl ButtonKind {
    /// The tone the kit draws it in.
    pub fn tone(self) -> quasar_client_core::ui::Tone {
        use quasar_client_core::ui::Tone;
        match self {
            ButtonKind::Primary => Tone::Primary,
            ButtonKind::Quiet => Tone::Secondary,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Btn {
    pub id: String,
    pub label: String,
    pub kind: ButtonKind,
    pub enabled: bool,
    /// The registry action this button is, when it is one: its role, tone and words are the
    /// registry's (`kit::action_button`), not `kind`'s.
    pub action: Option<ActionId>,
    /// Which of the action's labels it shows.
    #[cfg_attr(feature = "automation", serde(skip))]
    pub words: LabelContext,
    /// The device it acts on, for an action on a device row.
    #[cfg_attr(feature = "automation", serde(skip))]
    pub row: Option<Uuid>,
}

impl Btn {
    fn new(id: impl Into<String>, label: impl Into<String>, kind: ButtonKind) -> Btn {
        Btn {
            id: id.into(),
            label: label.into(),
            kind,
            enabled: true,
            action: None,
            words: LabelContext::Default,
            row: None,
        }
    }

    /// A button that is registry action `action`, in `words`: its label is the registry's.
    fn action(id: impl Into<String>, action: ActionId, words: LabelContext, form: Form) -> Btn {
        Btn {
            action: Some(action),
            words,
            ..Btn::new(id, action_label(action, words, form), ButtonKind::Quiet)
        }
    }

    /// Acting on the device row `device`.
    fn on_device(mut self, device: Uuid) -> Btn {
        self.row = Some(device);
        self
    }

    fn enabled(mut self, enabled: bool) -> Btn {
        self.enabled = enabled;
        self
    }
}

/// An action's words in `words`, with `{this}` filled in for the form ("this Mac").
fn action_label(action: ActionId, words: LabelContext, form: Form) -> String {
    action.spec().label_in(words).replace("{this}", form.noun())
}

/// One choice of a segmented control or a picker's list.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Opt {
    pub id: String,
    pub label: String,
    pub selected: bool,
    pub enabled: bool,
}

/// A text field: its words, or a password's (length only, `Masked`).
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Field {
    pub id: String,
    pub label: String,
    pub placeholder: String,
    /// The text (empty for a password field).
    pub text: String,
    /// A password field's text, never shown.
    pub secret: Option<Masked>,
    pub enabled: bool,
}

/// A row of a device list or a session list: a name, small tags, lines under it, a mono line,
/// a switch, and its buttons.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Item {
    pub title: String,
    pub tags: Vec<String>,
    pub mono: Option<String>,
    pub lines: Vec<String>,
    pub switch: Option<Switch>,
    pub buttons: Vec<Btn>,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Switch {
    pub id: String,
    pub label: String,
    pub on: bool,
    pub enabled: bool,
}

/// One storage row: the app, its share of the largest (0–1), its size and when last used.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct StorageRow {
    pub app: String,
    pub share: f32,
    pub size: String,
    pub last_used: String,
}

/// One row of a card.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(
    feature = "automation",
    serde(tag = "block", rename_all = "snake_case")
)]
pub enum Block {
    /// The profile's identity: the initials, the name, a hint beside it, a line under it.
    Identity {
        initials: String,
        name: String,
        hint: String,
        line: String,
    },
    /// Label and value pairs in a row.
    Facts { facts: Vec<(String, String)> },
    /// A small uppercase group heading.
    Kicker { text: String },
    /// A line of words. `live`: a status line (Saving…, a save's answer, a refusal), which
    /// VoiceOver announces when it changes (an error assertively, the rest politely); a hint or
    /// Details is plain text.
    Note {
        text: String,
        tone: Tone,
        live: bool,
    },
    /// A labelled text field.
    Field { field: Field, hint: Option<String> },
    /// A labelled switch.
    Switch {
        switch: Switch,
        hint: Option<String>,
    },
    /// A labelled segmented control.
    Choice {
        label: String,
        options: Vec<Opt>,
        hint: Option<String>,
    },
    /// A labelled value whose button opens a list to pick from (a long list).
    Picker {
        id: String,
        label: String,
        value: String,
        enabled: bool,
        hint: Option<String>,
    },
    /// A value with a step down and a step up.
    Stepper {
        label: String,
        value: String,
        down: Btn,
        up: Btn,
    },
    /// Buttons in a row.
    Buttons { buttons: Vec<Btn> },
    /// Big figures with their labels.
    Stats { stats: Vec<(String, String)> },
    /// A list of devices or sessions.
    Item { item: Item },
    /// The storage table.
    Storage { rows: Vec<StorageRow> },
    /// Nothing to show, and why.
    Empty { title: String, text: String },
}

/// One control a block draws: its id, its kind, its label and whether it takes a press.
#[derive(Debug, Clone, PartialEq)]
pub struct Control {
    pub id: String,
    pub kind: ControlKind,
    pub label: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlKind {
    Button,
    TextField,
    SecureField,
}

impl Control {
    fn button(id: &str, label: &str, enabled: bool) -> Control {
        Control {
            id: id.to_owned(),
            kind: ControlKind::Button,
            label: label.to_owned(),
            enabled,
        }
    }
}

impl Block {
    /// The block's controls, left to right: one row of the focus map.
    pub fn controls(&self) -> Vec<Control> {
        match self {
            Block::Field { field, .. } => vec![Control {
                id: field.id.clone(),
                kind: if field.secret.is_some() {
                    ControlKind::SecureField
                } else {
                    ControlKind::TextField
                },
                label: field.label.clone(),
                enabled: field.enabled,
            }],
            Block::Switch { switch, .. } => {
                vec![Control::button(&switch.id, &switch.label, switch.enabled)]
            }
            Block::Choice { options, .. } => options
                .iter()
                .map(|opt| Control::button(&opt.id, &opt.label, opt.enabled))
                .collect(),
            Block::Picker {
                id, label, enabled, ..
            } => vec![Control::button(id, label, *enabled)],
            Block::Stepper { down, up, .. } => [down, up]
                .into_iter()
                .map(|b| Control::button(&b.id, &b.label, b.enabled))
                .collect(),
            Block::Buttons { buttons } => buttons
                .iter()
                .map(|b| Control::button(&b.id, &b.label, b.enabled))
                .collect(),
            Block::Item { item } => item
                .switch
                .iter()
                .map(|s| Control::button(&s.id, &s.label, s.enabled))
                .chain(
                    item.buttons
                        .iter()
                        .map(|b| Control::button(&b.id, &b.label, b.enabled)),
                )
                .collect(),
            Block::Identity { .. }
            | Block::Facts { .. }
            | Block::Kicker { .. }
            | Block::Note { .. }
            | Block::Stats { .. }
            | Block::Storage { .. }
            | Block::Empty { .. } => Vec::new(),
        }
    }
}

/// A dialog over the page: a confirmation, the rename field, or a list to pick from. Modal: only
/// its controls are listed and reachable, Escape and B cancel it.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Dialog {
    pub title: String,
    pub body: Vec<String>,
    pub field: Option<Field>,
    pub list: Vec<Opt>,
    pub buttons: Vec<Btn>,
    /// The control focus goes to when it opens (Cancel for a destructive confirmation).
    pub focus: String,
}

impl Dialog {
    pub fn controls(&self) -> Vec<Control> {
        let mut out = Vec::new();
        if let Some(field) = &self.field {
            out.push(Control {
                id: field.id.clone(),
                kind: ControlKind::TextField,
                label: field.label.clone(),
                enabled: field.enabled,
            });
        }
        out.extend(
            self.list
                .iter()
                .map(|opt| Control::button(&opt.id, &opt.label, opt.enabled)),
        );
        out.extend(
            self.buttons
                .iter()
                .map(|b| Control::button(&b.id, &b.label, b.enabled)),
        );
        out
    }
}

// --- element ids -------------------------------------------------------------------------------

pub const CONFIRM_OK: &str = "account.confirm.ok";
pub const CONFIRM_CANCEL: &str = "account.confirm.cancel";
pub const RENAME_FIELD: &str = "account.rename.field";
pub const RENAME_SAVE: &str = "account.rename.save";
pub const RENAME_CANCEL: &str = "account.rename.cancel";
pub const PICK_CANCEL: &str = "account.pick.cancel";
pub const PASSWORD_CURRENT: &str = "account.password.current";
pub const PASSWORD_NEW: &str = "account.password.new";
pub const PASSWORD_CONFIRM: &str = "account.password.confirm";
pub const PASSWORD_SUBMIT: &str = "account.password.submit";
pub const STREAMING_DEFAULT: &str = "account.streaming.default";
pub const STREAMING_SAVE: &str = "account.streaming.save";
/// Appearance's "Couch mode" (this run; `model::couch`).
pub const APPEARANCE_COUCH: &str = "account.appearance.couch";
/// Stream quality's "Launch in full screen" (this Mac, U11).
pub const STREAMING_FULLSCREEN: &str = "account.streaming.fullscreen";
pub const REGION_TIMEZONE: &str = "account.region.timezone";
pub const REGION_LANGUAGE: &str = "account.region.language";
pub const REGION_FORMAT: &str = "account.region.format";
pub const INPUT_LAYOUT: &str = "account.input.layout";
/// Audio's sound output: opens its list (U12).
pub const AUDIO_OUTPUT: &str = "account.audio.output";
/// Audio's Open System Settings, while macOS has the microphone denied (U12).
pub const AUDIO_MIC_SETTINGS: &str = "account.audio.mic-settings";
pub const INPUT_VARIANT: &str = "account.input.variant";
pub const INPUT_SENSITIVITY_DOWN: &str = "account.input.sensitivity.down";
pub const INPUT_SENSITIVITY_UP: &str = "account.input.sensitivity.up";
pub const INPUT_RAW_MOUSE: &str = "account.input.raw-mouse";
pub const INPUT_FLIP_SCROLL: &str = "account.input.flip-scroll";
pub const INPUT_NINTENDO: &str = "account.input.nintendo";
pub const INPUT_SWAP_AB: &str = "account.input.swap-ab";

/// A picker's n-th row.
pub fn pick_id(index: usize) -> String {
    format!("account.pick.{index}")
}

/// A device's control (`rename`, `trusted`, and `revoke`, or `sign-out` on this device's own
/// card).
pub fn device_id(device: Uuid, what: &str) -> String {
    format!("account.devices.{device}.{what}")
}

/// A live session's control (`resume`, `end`).
pub fn session_id(session: Uuid, what: &str) -> String {
    format!("account.sessions.{session}.{what}")
}

/// Whether `id` is one of the Account page's.
pub fn is_account_id(id: &str) -> bool {
    id.starts_with("account.")
}

// --- formats -----------------------------------------------------------------------------------

/// A byte count as the web client's `bytes()` writes it: B, KB, MB, GB, TB (powers of 1024), one
/// decimal below 10.
pub fn bytes(count: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if count < 1024 {
        return format!("{count} B");
    }
    let mut value = count as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if value < 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

/// When `then` was, from `now` (both UNIX ms): "just now", "5 minutes ago", "3 hours ago",
/// "yesterday", "4 days ago", else the date.
pub fn relative_time(now_ms: i64, then_ms: i64) -> String {
    let seconds = (now_ms - then_ms).max(0) / 1000;
    let minutes = seconds / 60;
    let hours = minutes / 60;
    let days = hours / 24;
    let plural = |n: i64, unit: &str| {
        if n == 1 {
            format!("1 {unit} ago")
        } else {
            format!("{n} {unit}s ago")
        }
    };
    match () {
        _ if minutes < 1 => "just now".to_owned(),
        _ if hours < 1 => plural(minutes, "minute"),
        _ if days < 1 => plural(hours, "hour"),
        _ if days == 1 => "yesterday".to_owned(),
        _ if days < 30 => plural(days, "day"),
        _ => date(then_ms),
    }
}

/// A date as "1 Feb 2026".
pub fn date(unix_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(unix_ms)
        .map(|at| at.format("%-d %b %Y").to_string())
        .unwrap_or_default()
}

/// How long a session has run: "24 min", "1 h 12 min"; "—" before it started.
pub fn duration(now_ms: i64, started_ms: Option<i64>) -> String {
    let Some(started) = started_ms else {
        return "—".to_owned();
    };
    let minutes = (now_ms - started).max(0) / 60_000;
    if minutes < 60 {
        format!("{minutes} min")
    } else {
        format!("{} h {} min", minutes / 60, minutes % 60)
    }
}

/// The two-letter initials of a name, upper case (the web client's `username.slice(0, 2)`).
pub fn initials(name: &str) -> String {
    name.chars().take(2).collect::<String>().to_uppercase()
}

/// A device's readable name: its own, else "Device" and the first 8 of its key (the web client's
/// `deviceLabel`), else of its id.
pub fn device_label(device: &DeviceRecord) -> String {
    if let Some(name) = device.name.as_ref().filter(|name| !name.trim().is_empty()) {
        return name.clone();
    }
    let key = device
        .device_key
        .clone()
        .unwrap_or_else(|| device.id.to_string());
    format!("Device {}", key.chars().take(8).collect::<String>())
}

// --- the password form -------------------------------------------------------------------------

/// The web client's minimum (`PasswordCard`: "Use at least 12 characters.").
/// This device's card's control, and its confirmation's title, in `form`'s words.
pub fn sign_out_here(form: Form) -> String {
    action_label(ActionId::AccountSignOut, LabelContext::Here, form)
}

pub const PASSWORD_MIN: usize = 12;

pub const PASSWORD_MISMATCH: &str = "New passwords do not match.";
pub const PASSWORD_WEAK: &str = "New password is too short or weak (minimum 12 characters).";
pub const PASSWORD_WRONG: &str = "Current password is incorrect.";
pub const PASSWORD_DONE: &str =
    "Password updated. You have been signed out of all devices. Please sign in again.";

/// What the form says before anything is sent: `None` when it may go.
pub fn password_problem(current: &str, new: &str, confirm: &str) -> Option<&'static str> {
    if current.is_empty() || new.is_empty() || confirm.is_empty() {
        return Some("Enter your current password and the new one twice.");
    }
    if new != confirm {
        return Some(PASSWORD_MISMATCH);
    }
    if new.chars().count() < PASSWORD_MIN {
        return Some(PASSWORD_WEAK);
    }
    None
}

/// The three fields' text. Each is wiped in place before it takes new text
/// ([`PasswordDraft::set`]) and when it is forgotten ([`PasswordDraft::clear`]); a drop wipes it
/// too (`Zeroizing`). Never assign a field directly: the `String` it held would go unwiped.
#[derive(Default)]
pub struct PasswordDraft {
    pub current: zeroize::Zeroizing<String>,
    pub new: zeroize::Zeroizing<String>,
    pub confirm: zeroize::Zeroizing<String>,
    pub error: Option<String>,
    /// A change is out (its sequence number).
    pub busy: Option<u64>,
}

impl std::fmt::Debug for PasswordDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PasswordDraft { .. }")
    }
}

impl PasswordDraft {
    /// Forget what was typed, wiping each field in place: after an answer, entering or leaving
    /// Account, a session starting, a sign-out.
    pub fn clear(&mut self) {
        use zeroize::Zeroize;
        self.current.zeroize();
        self.new.zeroize();
        self.confirm.zeroize();
    }

    /// `field` now holds `text`: what it held is wiped in place first, and the new text
    /// goes into the same (wiped) buffer.
    pub fn set(field: &mut zeroize::Zeroizing<String>, text: &str) {
        use zeroize::Zeroize;
        field.zeroize();
        field.push_str(text);
    }

    /// Forget what was typed and what was said about it (entering or leaving Account).
    pub fn forget(&mut self) {
        self.clear();
        self.error = None;
    }
}

// --- the model's state -------------------------------------------------------------------------

/// A dialog open over the page.
#[derive(Debug, Clone, PartialEq)]
pub enum DialogState {
    /// Revoke another device.
    Revoke(Uuid),
    /// Sign out of this Mac: core never revokes the device in use, so its own card offers the
    /// sign-out instead (the device record stays).
    SignOutHere,
    EndSession(Uuid),
    Rename {
        device: Uuid,
        draft: String,
    },
    Picker(PickerKind),
}

/// Which long list a picker shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerKind {
    DefaultProfile,
    Timezone,
    Language,
    RegionFormat,
    KeyboardLayout,
    KeyboardVariant,
    /// Account › Audio's sound output (U12): System default and this Mac's devices.
    AudioOutput,
    /// A server-described field's list (#17): its options, else the client's own list.
    Described(SettingBinding),
}

/// What a save in flight changes, shown at once until its answer (and the publish after it).
#[derive(Debug, Clone, PartialEq)]
pub enum Shown {
    Region(RegionInputPatch),
    Default(Option<String>),
    Steam(SteamDialogs),
    Trusted(Uuid, bool),
    Name(Uuid, String),
}

/// One save in flight: what it shows, its sequence number, and once answered, the publish count
/// then (it gives way to core's value at the next publish).
#[derive(Debug, Clone, PartialEq)]
pub struct Pending {
    pub seq: u64,
    pub section: Section,
    pub shown: Shown,
    pub ok_text: String,
    pub fail_text: String,
    pub answered_at: Option<u64>,
    /// The server refused it: the attempted choice stays shown, with Retry and the cause under
    /// Details, until a retry, another save in its section or the next visit.
    pub failed: Option<SaveFailure>,
}

/// Why a save was refused: core's typed reading of it in plain words, and the server's own
/// message for Details.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveFailure {
    pub cause: String,
    pub details: String,
    /// A Retry can cure it (not a dead sign-in, plain HTTP, an old client): Retry is offered.
    pub retry: bool,
}

/// The ids of a refused save's Retry and Details in `section`.
pub fn save_retry_id(section: Section) -> String {
    format!("account.save.{}.retry", section.name())
}

pub fn save_details_id(section: Section) -> String {
    format!("account.save.{}.details", section.name())
}

/// A section's status line.
#[derive(Debug, Clone, PartialEq)]
pub struct Notice {
    pub section: Section,
    pub tone: Tone,
    pub text: String,
}

/// The Account page's state on the model.
#[derive(Debug, Default)]
pub struct AccountUi {
    pub section: Section,
    /// On a compact width, the selected section's card is open over the list
    /// (`AccountLayout::Card`); the list again when false.
    pub drilled: bool,
    pub dialog: Option<DialogState>,
    /// The control a dialog was opened from: focus goes back to it.
    pub opener: Option<String>,
    pub password: PasswordDraft,
    pub seq: u64,
    pub pending: Vec<Pending>,
    pub notices: Vec<Notice>,
    /// The section whose refused save shows its Details.
    pub details: Option<Section>,
    /// Each save's job by sequence number, until it is taken: a Retry sends it again.
    pub jobs: Vec<(u64, super::account_ui::SaveJob)>,
    /// The default profile picked but not saved yet (`Some(None)`: Use recommendation).
    pub stream_pick: Option<Option<String>>,
    /// Sessions whose End is out.
    pub ending: Vec<Uuid>,
    /// A device whose revoke is out.
    pub revoking: Option<Uuid>,
    pub theme: ThemeChoice,
    /// This Mac's text size, kept across sign-ins as the theme is.
    pub text_size: TextSize,
    /// The account epoch: bumped by every [`AccountUi::reset`]. Each worker answer carries the
    /// epoch it was sent in, and one from an earlier epoch is dropped unread.
    pub epoch: u64,
}

impl AccountUi {
    /// A new sign-in's page (a sign-out, a server change, another server, a sign-in): nothing
    /// of the last one survives (its saves, notices, dialogs, password draft, sequence numbers)
    /// but this Mac's theme, and the epoch moves on so its answers still out are dropped.
    pub fn reset(&mut self) {
        self.password.clear();
        *self = AccountUi {
            theme: self.theme,
            text_size: self.text_size,
            epoch: self.epoch + 1,
            ..AccountUi::default()
        };
    }

    /// The status line of `section`, if any.
    pub fn notice(&self, section: Section) -> Option<&Notice> {
        self.notices.iter().find(|n| n.section == section)
    }

    /// Say `text` on `section`'s status line (replacing its last).
    pub fn say(&mut self, section: Section, tone: Tone, text: impl Into<String>) {
        self.notices.retain(|n| n.section != section);
        self.notices.push(Notice {
            section,
            tone,
            text: text.into(),
        });
    }

    /// The save of `section` still unanswered, if any (one at a time, as the web client).
    pub fn unanswered(&self, section: Section) -> bool {
        self.pending
            .iter()
            .any(|p| p.section == section && p.answered_at.is_none() && p.failed.is_none())
    }

    /// The refused saves of `section`, oldest first.
    pub fn failed(&self, section: Section) -> impl Iterator<Item = &Pending> {
        self.pending
            .iter()
            .filter(move |p| p.section == section && p.failed.is_some())
    }

    /// The region-and-input patch shown on top of core's value: every one in flight, oldest first.
    fn region_patches(&self) -> impl Iterator<Item = &RegionInputPatch> {
        self.pending.iter().filter_map(|p| match &p.shown {
            Shown::Region(patch) => Some(patch),
            _ => None,
        })
    }

    fn shown_default(&self) -> Option<&Option<String>> {
        self.pending.iter().rev().find_map(|p| match &p.shown {
            Shown::Default(id) => Some(id),
            _ => None,
        })
    }

    fn shown_steam(&self) -> Option<&SteamDialogs> {
        self.pending.iter().rev().find_map(|p| match &p.shown {
            Shown::Steam(value) => Some(value),
            _ => None,
        })
    }

    fn shown_trusted(&self, device: Uuid) -> Option<bool> {
        self.pending.iter().rev().find_map(|p| match p.shown {
            Shown::Trusted(id, on) if id == device => Some(on),
            _ => None,
        })
    }

    fn shown_name(&self, device: Uuid) -> Option<&str> {
        self.pending.iter().rev().find_map(|p| match &p.shown {
            Shown::Name(id, name) if *id == device => Some(name.as_str()),
            _ => None,
        })
    }
}

/// `value` with `patch` applied: what the page shows while the patch is out.
pub fn apply_region(value: &RegionInput, patch: &RegionInputPatch) -> RegionInput {
    fn set<T: Clone>(slot: &mut Option<T>, update: &Option<FieldUpdate<T>>) {
        match update {
            Some(FieldUpdate::Set(v)) => *slot = Some(v.clone()),
            Some(FieldUpdate::Clear) => *slot = None,
            None => {}
        }
    }
    let mut out = value.clone();
    set(&mut out.region.timezone, &patch.timezone);
    set(&mut out.region.language, &patch.language);
    set(&mut out.region.region_format, &patch.region_format);
    set(&mut out.input.keyboard, &patch.keyboard);
    set(&mut out.input.match_cursor, &patch.match_cursor);
    set(&mut out.input.mouse_sensitivity, &patch.mouse_sensitivity);
    set(&mut out.input.raw_mouse, &patch.raw_mouse);
    set(&mut out.input.flip_scroll, &patch.flip_scroll);
    set(&mut out.input.nintendo_layout, &patch.nintendo_layout);
    out
}

// --- lists (the web client's `lib/region/options.ts`, and a curated list of zones) -------------

/// [language tag, name in that language].
pub const LANGUAGES: &[(&str, &str)] = &[
    ("en-GB", "English (UK)"),
    ("en-US", "English (US)"),
    ("de-DE", "Deutsch"),
    ("fr-FR", "Français"),
    ("es-ES", "Español"),
    ("it-IT", "Italiano"),
    ("nl-NL", "Nederlands"),
    ("pl-PL", "Polski"),
    ("pt-BR", "Português (Brasil)"),
    ("sv-SE", "Svenska"),
    ("ru-RU", "Русский"),
    ("ja-JP", "日本語"),
    ("ko-KR", "한국어"),
    ("zh-CN", "简体中文"),
];

/// [locale tag, name], for dates, numbers and time.
pub const REGION_FORMATS: &[(&str, &str)] = &[
    ("en-GB", "English (United Kingdom)"),
    ("en-US", "English (United States)"),
    ("en-AU", "English (Australia)"),
    ("de-DE", "Deutsch (Deutschland)"),
    ("fr-FR", "Français (France)"),
    ("es-ES", "Español (España)"),
    ("nl-NL", "Nederlands (Nederland)"),
    ("sv-SE", "Svenska (Sverige)"),
    ("ja-JP", "日本語 (日本)"),
];

/// An xkeyboard-config layout, its name and its variants ("" is the basic one).
pub struct KeyboardOption {
    pub layout: &'static str,
    pub label: &'static str,
    pub variants: &'static [(&'static str, &'static str)],
}

pub const KEYBOARDS: &[KeyboardOption] = &[
    KeyboardOption {
        layout: "gb",
        label: "English (UK)",
        variants: &[
            ("", "Default"),
            ("extd", "Extended (Windows keys)"),
            ("dvorak", "Dvorak"),
            ("colemak", "Colemak"),
        ],
    },
    KeyboardOption {
        layout: "us",
        label: "English (US)",
        variants: &[
            ("", "Default"),
            ("intl", "International (dead keys)"),
            ("dvorak", "Dvorak"),
            ("colemak", "Colemak"),
        ],
    },
    KeyboardOption {
        layout: "de",
        label: "German",
        variants: &[
            ("", "Default"),
            ("nodeadkeys", "No dead keys"),
            ("dvorak", "Dvorak"),
            ("neo", "Neo 2"),
        ],
    },
    KeyboardOption {
        layout: "fr",
        label: "French",
        variants: &[
            ("", "Default (AZERTY)"),
            ("bepo", "BÉPO"),
            ("afnor", "AFNOR"),
        ],
    },
    KeyboardOption {
        layout: "es",
        label: "Spanish",
        variants: &[("", "Default")],
    },
    KeyboardOption {
        layout: "latam",
        label: "Spanish (Latin American)",
        variants: &[("", "Default")],
    },
    KeyboardOption {
        layout: "it",
        label: "Italian",
        variants: &[("", "Default")],
    },
    KeyboardOption {
        layout: "se",
        label: "Swedish",
        variants: &[("", "Default"), ("dvorak", "Dvorak")],
    },
    KeyboardOption {
        layout: "jp",
        label: "Japanese",
        variants: &[("", "Default (106 keys)")],
    },
];

/// The zones offered (IANA names). The web client lists every zone with a world map; here a
/// curated list covers each region's main zones, and a saved zone outside it shows as itself.
pub const TIMEZONES: &[&str] = &[
    "UTC",
    "Pacific/Honolulu",
    "America/Anchorage",
    "America/Los_Angeles",
    "America/Denver",
    "America/Chicago",
    "America/New_York",
    "America/Sao_Paulo",
    "Europe/London",
    "Europe/Dublin",
    "Europe/Lisbon",
    "Europe/Paris",
    "Europe/Berlin",
    "Europe/Madrid",
    "Europe/Rome",
    "Europe/Amsterdam",
    "Europe/Stockholm",
    "Europe/Warsaw",
    "Europe/Athens",
    "Europe/Helsinki",
    "Europe/Moscow",
    "Africa/Johannesburg",
    "Asia/Dubai",
    "Asia/Kolkata",
    "Asia/Singapore",
    "Asia/Shanghai",
    "Asia/Seoul",
    "Asia/Tokyo",
    "Australia/Sydney",
    "Pacific/Auckland",
];

/// A zone as a person reads it: its city, then the IANA name ("New York (America/New_York)").
pub fn zone_label(tz: &str) -> String {
    match tz.rsplit_once('/') {
        Some((_, city)) => format!("{} ({tz})", city.replace('_', " ")),
        None => tz.to_owned(),
    }
}

fn name_of(list: &[(&str, &str)], tag: &str) -> String {
    list.iter()
        .find(|(value, _)| *value == tag)
        .map_or_else(|| tag.to_owned(), |(_, name)| (*name).to_owned())
}

fn layout_name(layout: &str) -> String {
    KEYBOARDS
        .iter()
        .find(|k| k.layout == layout)
        .map_or_else(|| layout.to_owned(), |k| k.label.to_owned())
}

/// A layout's variants, plus the saved one as itself when the list lacks it.
pub fn variants_of(layout: &str, variant: &str) -> Vec<(String, String)> {
    let mut listed: Vec<(String, String)> = KEYBOARDS
        .iter()
        .find(|k| k.layout == layout)
        .map(|k| {
            k.variants
                .iter()
                .map(|(v, n)| ((*v).to_owned(), (*n).to_owned()))
                .collect()
        })
        .unwrap_or_else(|| vec![(String::new(), "Default".to_owned())]);
    if !listed.iter().any(|(v, _)| v == variant) {
        listed.push((variant.to_owned(), variant.to_owned()));
    }
    listed
}

/// What a picker offers: (value, label) rows, `None` the "unset" row, and which is current.
pub struct PickerRows {
    pub title: String,
    pub rows: Vec<(Option<String>, String)>,
    pub current: Option<String>,
}

/// The picker `kind`'s rows over the shown values.
pub fn picker_rows(kind: PickerKind, input: &AccountInput) -> PickerRows {
    let region = input.region();
    let defaults = region.as_ref();
    match kind {
        PickerKind::Described(binding) => {
            let field = input
                .account
                .described_settings()
                .and_then(|d| d.field(binding));
            match field {
                Some(field) => described::picker_rows(field, region.as_ref()),
                None => PickerRows {
                    title: String::new(),
                    rows: Vec::new(),
                    current: None,
                },
            }
        }
        PickerKind::DefaultProfile => {
            let mut rows = vec![(None, "Use recommendation".to_owned())];
            if let ProfilesState::Ready(profiles) = input.profiles {
                rows.extend(
                    profiles
                        .iter()
                        .map(|p| (Some(p.id.clone()), p.name.clone())),
                );
            }
            PickerRows {
                title: "Default profile".into(),
                rows,
                current: input.shown_default(),
            }
        }
        PickerKind::Timezone => {
            let current = defaults.and_then(|r| r.region.timezone.clone());
            let install = defaults
                .and_then(|r| r.default_region.timezone.clone())
                .unwrap_or_else(|| "UTC".to_owned());
            let mut rows = vec![(None, format!("Install default ({})", zone_label(&install)))];
            rows.extend(
                TIMEZONES
                    .iter()
                    .map(|tz| (Some((*tz).to_owned()), zone_label(tz))),
            );
            with_saved(&mut rows, current.as_deref(), zone_label);
            PickerRows {
                title: "Timezone".into(),
                rows,
                current,
            }
        }
        PickerKind::Language => {
            let current = defaults.and_then(|r| r.region.language.clone());
            let install = defaults
                .and_then(|r| r.default_region.language.clone())
                .unwrap_or_else(|| "en-US".to_owned());
            let mut rows = vec![(
                None,
                format!("Install default ({})", name_of(LANGUAGES, &install)),
            )];
            rows.extend(
                LANGUAGES
                    .iter()
                    .map(|(v, n)| (Some((*v).to_owned()), (*n).to_owned())),
            );
            with_saved(&mut rows, current.as_deref(), |v| v.to_owned());
            PickerRows {
                title: "Language".into(),
                rows,
                current,
            }
        }
        PickerKind::RegionFormat => {
            let current = defaults.and_then(|r| r.region.region_format.clone());
            let unset = match defaults.and_then(|r| r.default_region.region_format.clone()) {
                Some(install) => format!("Install default ({})", name_of(REGION_FORMATS, &install)),
                None => "Same as language".to_owned(),
            };
            let mut rows = vec![(None, unset)];
            rows.extend(
                REGION_FORMATS
                    .iter()
                    .map(|(v, n)| (Some((*v).to_owned()), (*n).to_owned())),
            );
            with_saved(&mut rows, current.as_deref(), |v| v.to_owned());
            PickerRows {
                title: "Region format".into(),
                rows,
                current,
            }
        }
        PickerKind::KeyboardLayout => {
            let current =
                defaults.and_then(|r| r.input.keyboard.as_ref().map(|k| k.layout.clone()));
            let install = defaults
                .and_then(|r| r.default_input.keyboard.as_ref().map(|k| k.layout.clone()))
                .unwrap_or_default();
            let mut rows = vec![(
                None,
                format!("Same as the install ({})", layout_name(&install)),
            )];
            rows.extend(
                KEYBOARDS
                    .iter()
                    .map(|k| (Some(k.layout.to_owned()), k.label.to_owned())),
            );
            with_saved(&mut rows, current.as_deref(), |v| v.to_owned());
            PickerRows {
                title: "Keyboard layout".into(),
                rows,
                current,
            }
        }
        PickerKind::KeyboardVariant => {
            let keyboard = defaults.and_then(|r| r.input.keyboard.clone());
            let (layout, variant) = keyboard.map(|k| (k.layout, k.variant)).unwrap_or_default();
            let rows = variants_of(&layout, &variant)
                .into_iter()
                .map(|(v, n)| (Some(v), n))
                .collect();
            PickerRows {
                title: "Keyboard variant".into(),
                rows,
                current: Some(variant),
            }
        }
        PickerKind::AudioOutput => PickerRows {
            title: "Sound output".into(),
            rows: input
                .audio
                .rows
                .iter()
                .map(|row| (row.uid.clone(), row.label.clone()))
                .collect(),
            current: input
                .audio
                .rows
                .iter()
                .find(|row| row.selected)
                .and_then(|row| row.uid.clone()),
        },
    }
}

fn with_saved(
    rows: &mut Vec<(Option<String>, String)>,
    saved: Option<&str>,
    label: impl Fn(&str) -> String,
) {
    if let Some(saved) = saved {
        if !rows.iter().any(|(v, _)| v.as_deref() == Some(saved)) {
            rows.push((Some(saved.to_owned()), label(saved)));
        }
    }
}

// --- building the page -------------------------------------------------------------------------

/// What the page is built from.
pub struct AccountInput<'a> {
    pub account: &'a AccountState,
    pub profiles: &'a ProfilesState,
    pub library: &'a LibraryState,
    /// The account's live sessions this player has not seen end, newest first.
    pub sessions: Vec<SessionRecord>,
    pub ui: &'a AccountUi,
    /// The in-session overlay as shown (a change in flight, else core's, else the defaults).
    pub hud: HudPrefs,
    /// The overlay's refusal notice.
    pub hud_notice: Option<String>,
    /// The menus' A/B swap on this Mac.
    pub swap_ab: bool,
    /// A launch goes full screen on this Mac (U11).
    pub launch_fullscreen: bool,
    /// What the device is called (`Form::noun`): the cards' "Kept on this Mac".
    pub form: Form,
    /// Couch mode is on (Appearance's switch; `model::couch`).
    pub couch: bool,
    pub now_ms: i64,
    /// A stream is live on this Mac (a password change is refused then).
    pub stream_live: bool,
    /// A Continue playing may start now (this build plays, no launch out).
    pub can_resume: bool,
    /// The signed-in e-mail (the profile's, until it has loaded).
    pub email: String,
    /// The microphone's permission and the sound outputs (U12).
    pub audio: AudioInput,
}

/// What Account › Audio shows: macOS's microphone permission and the output list.
#[derive(Debug, Clone, Default)]
pub struct AudioInput {
    /// The platform captures a microphone at all (`Audio::can_capture`): else the section says
    /// there is none to switch or ask for.
    pub can_capture: bool,
    /// The platform lets Photon pick the output device (`Audio::picks_output`): else the system
    /// routes the sound and there is no Output picker.
    pub picks_output: bool,
    pub permission: super::audio::MicPermission,
    pub rows: Vec<super::audio::OutputRow>,
    pub note: String,
}

impl AccountInput<'_> {
    /// Region and input as shown: core's value with every save in flight applied.
    pub fn region(&self) -> Option<RegionInput> {
        let value = self.account.region_input.value.as_ref()?;
        Some(
            self.ui
                .region_patches()
                .fold(value.clone(), |shown, patch| apply_region(&shown, patch)),
        )
    }

    /// The default profile as shown: the unsaved pick, a save in flight, else core's.
    pub fn shown_default(&self) -> Option<String> {
        if let Some(pick) = &self.ui.stream_pick {
            return pick.clone();
        }
        if let Some(saving) = self.ui.shown_default() {
            return saving.clone();
        }
        self.account
            .profile_preferences
            .value
            .as_ref()
            .and_then(|p| p.default_profile_id.clone())
    }

    fn app_name(&self, app_id: Uuid) -> String {
        if let LibraryState::Ready { items, .. } = self.library {
            if let Some(item) = items.iter().find(|item| item.id == app_id) {
                return item.name.clone();
            }
        }
        app_id.to_string().chars().take(8).collect()
    }
}

/// The Account page for `input`.
pub fn account_page(input: &AccountInput) -> Account {
    let selected = input.ui.section;
    let sections = Section::ALL
        .into_iter()
        .map(|section| SectionRow {
            id: section.id(),
            label: section.label().to_owned(),
            selected: section == selected,
        })
        .collect();
    let blocks = match selected {
        Section::Profile => profile(input),
        Section::Streaming => streaming(input),
        Section::Region => region(input),
        Section::Input => input_section(input),
        Section::Audio => audio_section(input),
        Section::Overlay => overlay(input),
        Section::Appearance => appearance(input),
        Section::Devices => devices(input),
        Section::Password => password(input),
        Section::Storage => storage(input),
        Section::Sessions => sessions(input),
    };
    Account {
        selected,
        sections,
        card: Card {
            title: selected.label().to_owned(),
            sub: card_sub(input, selected),
            blocks,
        },
        dialog: dialog(input),
        layout: AccountLayout::Split,
    }
}

/// The card's sub-line: the built-in one, or for Region and Input the description of the group
/// the server describes the card with, which the card then draws once (#41).
fn card_sub(input: &AccountInput, selected: Section) -> String {
    let group = match selected {
        Section::Region => Some("region"),
        Section::Input => Some("input"),
        _ => None,
    };
    let described = group
        .and_then(|id| input.account.described_settings()?.group(id))
        .and_then(described::card_sub);
    described.map_or_else(|| selected.sub_line(input.form).to_owned(), str::to_owned)
}

fn note(text: impl Into<String>, tone: Tone) -> Block {
    Block::Note {
        text: text.into(),
        tone,
        live: false,
    }
}

/// A status line: Saving…, a save's answer, a refusal (announced, `Block::Note::live`).
fn status_line(text: impl Into<String>, tone: Tone) -> Block {
    Block::Note {
        text: text.into(),
        tone,
        live: true,
    }
}

/// A section's status line: its notice, else `idle` (muted) when given.
fn status(input: &AccountInput, section: Section, idle: Option<&str>) -> Vec<Block> {
    if input.ui.unanswered(section) {
        return vec![status_line("Saving…", Tone::Muted)];
    }
    let failed = save_failure(input, section);
    if !failed.is_empty() {
        return failed;
    }
    match input.ui.notice(section) {
        Some(notice) => vec![status_line(notice.text.clone(), notice.tone)],
        None => idle
            .map(|text| note(text, Tone::Muted))
            .into_iter()
            .collect(),
    }
}

/// A refused save's lines (§6, errors and recovery): what failed and why in plain words, Retry
/// and Details, and under Details the server's own message. The attempted choice stays shown
/// above it. Nothing when no save of `section` was refused.
fn save_failure(input: &AccountInput, section: Section) -> Vec<Block> {
    let Some(last) = input.ui.failed(section).last() else {
        return Vec::new();
    };
    let Some(failure) = &last.failed else {
        return Vec::new();
    };
    let open = input.ui.details == Some(section);
    let mut blocks = vec![
        status_line(
            [
                last.fail_text.as_str(),
                failure.cause.as_str(),
                "Your choice is kept.",
            ]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
            Tone::Error,
        ),
        Block::Buttons {
            buttons: failure
                .retry
                .then(|| Btn::new(save_retry_id(section), "Retry", ButtonKind::Primary))
                .into_iter()
                .chain([Btn::new(
                    save_details_id(section),
                    if open { "Hide details" } else { "Details" },
                    ButtonKind::Quiet,
                )])
                .collect(),
        },
    ];
    if open {
        let details: Vec<&str> = input
            .ui
            .failed(section)
            .filter_map(|p| p.failed.as_ref())
            .map(|f| f.details.as_str())
            .collect();
        blocks.push(note(details.join("\n"), Tone::Muted));
    }
    blocks
}

/// A resource's loading or failure line, when it has no value to show.
fn resource_state<T>(
    status: AccountStatus,
    value: Option<&T>,
    failure: Option<&PlayerProblem>,
    what: &str,
) -> Option<Block> {
    if value.is_some() {
        return None;
    }
    match status {
        AccountStatus::Failed => Some(note(
            failure.map_or_else(
                || format!("Couldn't load {what}."),
                |problem| format!("Couldn't load {what}: {}", problem.message),
            ),
            Tone::Error,
        )),
        _ => Some(note(format!("Loading {what}…"), Tone::Muted)),
    }
}

fn profile(input: &AccountInput) -> Vec<Block> {
    let account = input.account;
    let profile = account.profile.value.as_ref();
    let mut blocks = Vec::new();
    let name = profile
        .map(|p| p.username.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| input.email.clone());
    let role = profile.map(|p| if p.role == "admin" { "Admin" } else { "User" });
    let email = profile.map_or_else(|| input.email.clone(), |p| p.email.clone());
    let joined = profile
        .and_then(|p| p.created_at_unix_ms)
        .map(|at| format!(" · joined {}", date(at)))
        .unwrap_or_default();
    blocks.push(Block::Identity {
        initials: initials(&name),
        name,
        hint: role.map(|r| format!("{r} · active")).unwrap_or_default(),
        line: format!("{email}{joined}"),
    });
    let devices = account.devices.value.as_ref();
    let this = devices.and_then(|list| list.iter().find(|d| d.current));
    let home = account
        .storage
        .value
        .as_ref()
        .map(|items| bytes(items.iter().map(|i| i.bytes_used).sum()));
    blocks.push(Block::Facts {
        facts: vec![
            ("Role".into(), role.unwrap_or("—").to_owned()),
            (
                "Last sign-in".into(),
                this.map_or_else(
                    || "—".to_owned(),
                    |d| relative_time(input.now_ms, d.first_seen_at_unix_ms),
                ),
            ),
            (
                "Devices".into(),
                devices.map_or_else(|| "—".to_owned(), |list| list.len().to_string()),
            ),
            ("Managed home".into(), home.unwrap_or_else(|| "—".into())),
        ],
    });
    if let Some(state) = resource_state(
        account.profile.status,
        profile,
        account.profile.failure.as_ref(),
        "your profile",
    ) {
        blocks.push(state);
    }
    blocks
}

fn streaming(input: &AccountInput) -> Vec<Block> {
    let prefs = input.account.profile_preferences.value.as_ref();
    let overrides = prefs.and_then(|p| p.user_overrides_allowed).unwrap_or(true);
    let profiles = match input.profiles {
        ProfilesState::Ready(profiles) => Some(profiles),
        _ => None,
    };
    let name_of = |id: &str| {
        profiles
            .and_then(|list| list.iter().find(|p| p.id == id))
            .map_or_else(|| id.to_owned(), |p| p.name.clone())
    };
    let shown = input.shown_default();
    let global = prefs.and_then(|p| p.global_default_profile_id.as_deref());
    let mut blocks = Vec::new();
    if let Some(state) = resource_state(
        input.account.profile_preferences.status,
        prefs,
        input.account.profile_preferences.failure.as_ref(),
        "your stream preferences",
    ) {
        blocks.push(state);
    }
    blocks.push(Block::Picker {
        id: STREAMING_DEFAULT.into(),
        label: "Default profile".into(),
        value: shown
            .as_deref()
            .map_or_else(|| "Use recommendation".to_owned(), name_of),
        enabled: prefs.is_some() && overrides,
        hint: Some(match global {
            Some(id) => format!("Admin default: {}", name_of(id)),
            None => "Recommendation is used when no default is set.".to_owned(),
        }),
    });
    if prefs.is_some() && !overrides {
        blocks.push(note(
            "An admin has disabled user profile overrides.",
            Tone::Muted,
        ));
    }
    blocks.push(note(
        "Your device is measured at sign-in, and a launch never exceeds what it can decode. A \
         profile you pick here is the ceiling, not a guarantee. See Devices.",
        Tone::Muted,
    ));
    let saving = input.ui.pending.iter().any(|p| {
        matches!(p.shown, Shown::Default(_)) && p.answered_at.is_none() && p.failed.is_none()
    });
    let failed = save_failure(input, Section::Streaming);
    if !failed.is_empty() {
        blocks.extend(failed);
    } else if let Some(notice) = input.ui.notice(Section::Streaming) {
        blocks.push(status_line(notice.text.clone(), notice.tone));
    }
    blocks.push(Block::Buttons {
        buttons: vec![Btn::new(
            STREAMING_SAVE,
            if saving {
                "Saving…"
            } else {
                "Save stream default"
            },
            ButtonKind::Primary,
        )
        .enabled(!saving && prefs.is_some() && overrides)],
    });
    let steam = input
        .ui
        .shown_steam()
        .cloned()
        .or_else(|| prefs.and_then(|p| p.steam_dialogs.clone()))
        .unwrap_or(SteamDialogs::Show);
    let steam_saving = input.ui.pending.iter().any(|p| {
        matches!(p.shown, Shown::Steam(_)) && p.answered_at.is_none() && p.failed.is_none()
    });
    blocks.push(Block::Choice {
        label: "Steam dialogs".into(),
        options: [
            (SteamDialogs::Show, "show", "Show Steam's dialogs"),
            (
                SteamDialogs::DismissSafe,
                "dismiss-safe",
                "Dismiss safe ones automatically",
            ),
        ]
        .into_iter()
        .map(|(value, name, label)| Opt {
            id: format!("account.streaming.steam.{name}"),
            label: label.into(),
            selected: steam == value,
            enabled: prefs.is_some() && !steam_saving,
        })
        .collect(),
        hint: Some(
            "Answers only Steam's controller notice. Sign-in, Steam Guard, cloud conflicts and \
             installs are always shown. A change takes effect at the next Steam start."
                .into(),
        ),
    });
    // The web client's "Launch in full screen and capture input", kept on the device: here the
    // window's native full screen (capture is the session's own). Only a desktop window has one:
    // an iPhone, an iPad and an Apple TV are always full screen and have no chord to name.
    if !input.form.is_desktop() {
        return blocks;
    }
    blocks.push(switch_block(
        STREAMING_FULLSCREEN,
        "Launch in full screen",
        input.launch_fullscreen,
        true,
        Some(crate::form_text!(
            input.form,
            "Play goes straight into full screen; leaving the session puts the window back. {} \
             switches at any time. Kept on {{this}}.",
            Fullscreen
        )),
    ));
    blocks
}

fn region(input: &AccountInput) -> Vec<Block> {
    let account = input.account;
    let mut blocks = Vec::new();
    let Some(shown) = input.region() else {
        blocks.extend(resource_state(
            account.region_input.status,
            None::<&RegionInput>,
            account.region_input.failure.as_ref(),
            "your region settings",
        ));
        return blocks;
    };
    let busy = input.ui.unanswered(Section::Region);
    let described = input.account.described_settings();
    // A value the descriptor lists is drawn by its described control (client rule 5).
    let built_in =
        |field| !described.is_some_and(|d| d.describes(SettingBinding::RegionInput(field)));
    if let Some(group) = described.and_then(|d| d.group("region")) {
        blocks.extend(described::group_blocks(group, Some(&shown), busy, false));
    }
    let install_tz = shown
        .default_region
        .timezone
        .clone()
        .unwrap_or_else(|| "UTC".into());
    let install_lang = shown
        .default_region
        .language
        .clone()
        .unwrap_or_else(|| "en-US".into());
    if built_in(RegionInputField::Timezone) {
        blocks.push(Block::Picker {
            id: REGION_TIMEZONE.into(),
            label: "Timezone".into(),
            value: shown.region.timezone.as_deref().map_or_else(
                || format!("Install default ({})", zone_label(&install_tz)),
                zone_label,
            ),
            enabled: !busy,
            hint: None,
        });
    }
    if built_in(RegionInputField::Language) {
        blocks.push(Block::Picker {
            id: REGION_LANGUAGE.into(),
            label: "Language".into(),
            value: shown.region.language.as_deref().map_or_else(
                || format!("Install default ({})", name_of(LANGUAGES, &install_lang)),
                |tag| name_of(LANGUAGES, tag),
            ),
            enabled: !busy,
            hint: Some("Games and Steam start in this language where they have it.".into()),
        });
    }
    if built_in(RegionInputField::RegionFormat) {
        blocks.push(Block::Picker {
            id: REGION_FORMAT.into(),
            label: "Region format".into(),
            value: match (
                &shown.region.region_format,
                &shown.default_region.region_format,
            ) {
                (Some(tag), _) => name_of(REGION_FORMATS, tag),
                (None, Some(install)) => {
                    format!("Install default ({})", name_of(REGION_FORMATS, install))
                }
                (None, None) => "Same as language".to_owned(),
            },
            enabled: !busy,
            hint: Some("For dates, numbers and time.".into()),
        });
    }
    blocks.extend(status(input, Section::Region, Some("Saved as you pick.")));
    blocks
}

/// Mouse sensitivity's steps: powers of two in eighths, 0.25× to 4× (the web client's slider).
pub const SENSITIVITY_STEP: f64 = 0.125;

/// One step from `value` (`up` or down), clamped to 0.25×–4×, rounded as the web client's.
pub fn sensitivity_step(value: f64, up: bool) -> f64 {
    let position = value.max(0.25).log2();
    let next = if up {
        position + SENSITIVITY_STEP
    } else {
        position - SENSITIVITY_STEP
    };
    let next = next.clamp(-2.0, 2.0);
    (2f64.powf(next) * 1000.0).round() / 1000.0
}

/// A sensitivity as the web client shows it ("1×", "1.09×").
pub fn show_sensitivity(value: f64) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    let text = format!("{rounded:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    format!("{text}×")
}

fn match_hint(value: &MatchCursor) -> &'static str {
    match value {
        MatchCursor::On => {
            "On for every launch, games included. Some games that lock the cursor feel slower \
             with it on."
        }
        MatchCursor::Off => {
            "Off for every launch. The stream gets your mouse movement as it is, so the cursor \
             can run ahead of your pointer when the stream is bigger than your window."
        }
        _ => {
            "Auto turns this on for desktops and off for games. On, the cursor stays under your \
             pointer when the stream is bigger or smaller than your window."
        }
    }
}

fn switch_block(id: &str, label: &str, on: bool, enabled: bool, hint: Option<&str>) -> Block {
    Block::Switch {
        switch: Switch {
            id: id.into(),
            label: label.into(),
            on,
            enabled,
        },
        hint: hint.map(str::to_owned),
    }
}

fn input_section(input: &AccountInput) -> Vec<Block> {
    let account = input.account;
    let mut blocks = Vec::new();
    let shown = input.region();
    let busy = input.ui.unanswered(Section::Input) || shown.is_none();
    if shown.is_none() {
        blocks.extend(resource_state(
            account.region_input.status,
            None::<&RegionInput>,
            account.region_input.failure.as_ref(),
            "your input settings",
        ));
    }
    let described = input.account.described_settings();
    // The card's own group first, right under the card's title and sub-line, which say its title
    // and description (#41, `card_sub`); every built-in part after it keeps its own heading.
    if let Some(group) = described.and_then(|d| d.group("input")) {
        blocks.extend(described::group_blocks(group, shown.as_ref(), busy, false));
    }
    if let Some(shown) = &shown {
        if let Some(install) = &shown.default_input.keyboard {
            blocks.push(Block::Kicker {
                text: "Keyboard".into(),
            });
            let mine = shown.input.keyboard.as_ref();
            let showing = mine.unwrap_or(install);
            blocks.push(Block::Picker {
                id: INPUT_LAYOUT.into(),
                label: "Layout".into(),
                value: mine.map_or_else(
                    || format!("Same as the install ({})", layout_name(&install.layout)),
                    |k| layout_name(&k.layout),
                ),
                enabled: !busy,
                hint: None,
            });
            let variant = variants_of(&showing.layout, &showing.variant)
                .into_iter()
                .find(|(v, _)| *v == showing.variant)
                .map(|(_, n)| n)
                .unwrap_or_default();
            blocks.push(Block::Picker {
                id: INPUT_VARIANT.into(),
                label: "Variant".into(),
                value: variant,
                enabled: !busy && mine.is_some(),
                hint: Some(
                    "Desktops are set to this layout at every launch, over their own keyboard \
                     setting."
                        .into(),
                ),
            });
        }
    }
    // A value the descriptor lists is drawn by its described control (client rule 5).
    let built_in =
        |field| !described.is_some_and(|d| d.describes(SettingBinding::RegionInput(field)));
    let value = |pick: fn(&RegionInput) -> Option<bool>| shown.as_ref().and_then(pick);
    let mouse = [
        RegionInputField::MatchCursor,
        RegionInputField::MouseSensitivity,
        RegionInputField::RawMouse,
        RegionInputField::FlipScroll,
    ];
    if mouse.into_iter().any(built_in) {
        blocks.push(Block::Kicker {
            text: "Mouse".into(),
        });
    }
    let matching = shown
        .as_ref()
        .and_then(|s| {
            s.input
                .match_cursor
                .clone()
                .or_else(|| s.default_input.match_cursor.clone())
        })
        .unwrap_or(MatchCursor::Auto);
    if built_in(RegionInputField::MatchCursor) {
        blocks.push(Block::Choice {
            label: "Match cursor to my window".into(),
            options: [
                (MatchCursor::Auto, "auto", "Auto"),
                (MatchCursor::On, "on", "Always on"),
                (MatchCursor::Off, "off", "Off"),
            ]
            .into_iter()
            .map(|(value, name, label)| Opt {
                id: format!("account.input.match.{name}"),
                label: label.into(),
                selected: matching == value,
                enabled: !busy,
            })
            .collect(),
            hint: Some(match_hint(&matching).into()),
        });
    }
    let sensitivity = shown
        .as_ref()
        .and_then(|s| {
            s.input
                .mouse_sensitivity
                .or(s.default_input.mouse_sensitivity)
        })
        .unwrap_or(1.0);
    if built_in(RegionInputField::MouseSensitivity) {
        blocks.push(Block::Stepper {
            label: "Sensitivity".into(),
            value: show_sensitivity(sensitivity),
            down: Btn::new(INPUT_SENSITIVITY_DOWN, "Slower", ButtonKind::Quiet)
                .enabled(!busy && sensitivity > 0.25),
            up: Btn::new(INPUT_SENSITIVITY_UP, "Faster", ButtonKind::Quiet)
                .enabled(!busy && sensitivity < 4.0),
        });
    }
    if built_in(RegionInputField::RawMouse) {
        blocks.push(switch_block(
            INPUT_RAW_MOUSE,
            "Raw mouse input (no acceleration)",
            value(|s| s.input.raw_mouse.or(s.default_input.raw_mouse)).unwrap_or(false),
            !busy,
            Some(
                "Moves the cursor exactly as your mouse does, with your system's acceleration off.",
            ),
        ));
    }
    if built_in(RegionInputField::FlipScroll) {
        blocks.push(switch_block(
            INPUT_FLIP_SCROLL,
            "Flip scroll direction",
            value(|s| s.input.flip_scroll.or(s.default_input.flip_scroll)).unwrap_or(false),
            !busy,
            None,
        ));
    }
    // Not on a TV: tvOS turns a controller's A and B into Select and Menu in every menu itself.
    let tv = input.form == crate::device::Form::Tv;
    let nintendo = built_in(RegionInputField::NintendoLayout);
    if nintendo || !tv {
        blocks.push(Block::Kicker {
            text: "Gamepad".into(),
        });
    }
    if nintendo {
        blocks.push(switch_block(
            INPUT_NINTENDO,
            "Nintendo layout (swap A/B and X/Y)",
            value(|s| s.input.nintendo_layout.or(s.default_input.nintendo_layout)).unwrap_or(false),
            !busy,
            Some("For Switch-style controllers: the button printed A acts as A in games."),
        ));
    }
    if tv {
        blocks.extend(unknown_groups(described, shown.as_ref(), busy));
        blocks.extend(status(input, Section::Input, Some("Saved as you pick.")));
        return blocks;
    }
    blocks.push(switch_block(
        INPUT_SWAP_AB,
        crate::form_text!(input.form, "Swap A and B in menus ({this})"),
        input.swap_ab,
        true,
        Some(crate::form_text!(
            input.form,
            "B presses and A goes back in Photon's own menus. Kept on {this}."
        )),
    ));
    blocks.extend(unknown_groups(described, shown.as_ref(), busy));
    blocks.extend(status(input, Section::Input, Some("Saved as you pick.")));
    blocks
}

/// The described groups this build has no place for, after the Input card's own controls, each
/// under its title (the generic host, #17).
fn unknown_groups(
    described: Option<&quasar_client_core::player::SettingsDescriptor>,
    shown: Option<&RegionInput>,
    busy: bool,
) -> Vec<Block> {
    described
        .into_iter()
        .flat_map(|d| &d.groups)
        .filter(|g| !described::KNOWN_GROUPS.contains(&g.id.as_str()))
        .flat_map(|g| described::group_blocks(g, shown, busy, true))
        .collect()
}

/// The overlay's item switches: id part, label, and whether it acts on the stream (Controls).
const ITEMS: [(&str, &str, bool); 9] = [
    ("signal", "Connection signal", false),
    ("identity", "App name and quality", false),
    ("codec", "Codec", false),
    ("metrics", "FPS, latency, bitrate", false),
    ("hint", "Menu shortcut hint", false),
    ("mic", "Microphone", false),
    ("fullscreen", "Fullscreen", false),
    ("capture", "Capture input", true),
    ("exit", "Exit session", true),
];

/// An item's switch in `items`.
pub fn item_on(items: &Items, name: &str) -> Option<bool> {
    Some(match name {
        "signal" => items.signal,
        "identity" => items.identity,
        "codec" => items.codec,
        "metrics" => items.metrics,
        "hint" => items.hint,
        "mic" => items.mic,
        "fullscreen" => items.fullscreen,
        "capture" => items.capture,
        "exit" => items.exit,
        _ => return None,
    })
}

/// `prefs` with item `name` flipped; the preset follows the set (Custom when it matches none).
pub fn toggle_item(prefs: HudPrefs, name: &str) -> Option<HudPrefs> {
    let mut items = prefs.items;
    let slot = match name {
        "signal" => &mut items.signal,
        "identity" => &mut items.identity,
        "codec" => &mut items.codec,
        "metrics" => &mut items.metrics,
        "hint" => &mut items.hint,
        "mic" => &mut items.mic,
        "fullscreen" => &mut items.fullscreen,
        "capture" => &mut items.capture,
        "exit" => &mut items.exit,
        _ => return None,
    };
    *slot = !*slot;
    Some(HudPrefs {
        preset: items.preset(),
        items,
        ..prefs
    })
}

/// The web client's Account labels for auto-hide (the HUD's own are shorter).
pub fn auto_hide_label(mode: AutoHide) -> &'static str {
    match mode {
        AutoHide::OnCapture => "After 4 seconds",
        AutoHide::AlwaysVisible => "Always visible",
        AutoHide::NeverVisible => "Never show the overlay",
    }
}

fn overlay(input: &AccountInput) -> Vec<Block> {
    let prefs = input.hud;
    let loaded = input.account.ui_preferences.value.is_some()
        || input.account.ui_preferences.status == AccountStatus::Failed;
    let mut blocks = Vec::new();
    if !loaded {
        blocks.push(note("Loading your overlay settings…", Tone::Muted));
    }
    let mut presets: Vec<Opt> = Preset::NAMED
        .into_iter()
        .map(|preset| Opt {
            id: format!("account.overlay.preset.{}", preset.name()),
            label: preset.label().into(),
            selected: prefs.preset == preset,
            enabled: loaded,
        })
        .collect();
    presets.push(Opt {
        id: "account.overlay.preset.custom".into(),
        label: "Custom".into(),
        selected: prefs.preset == Preset::Custom,
        enabled: false,
    });
    blocks.push(Block::Choice {
        label: "Content".into(),
        options: presets,
        hint: Some(
            "Presets are a starting point. Turning any item on or off below keeps your choice and \
             moves this to Custom, which is why Custom cannot be picked here."
                .into(),
        ),
    });
    for (group, controls) in [("Readouts", false), ("Controls", true)] {
        blocks.push(Block::Kicker { text: group.into() });
        for (name, label, acts) in ITEMS {
            if acts != controls {
                continue;
            }
            blocks.push(switch_block(
                &format!("account.overlay.item.{name}"),
                label,
                item_on(&prefs.items, name).unwrap_or(false),
                loaded,
                None,
            ));
        }
    }
    blocks.push(Block::Choice {
        label: "Position".into(),
        options: Dock::ALL
            .into_iter()
            .map(|dock| Opt {
                id: format!("account.overlay.dock.{}", dock.name()),
                label: dock.label().into(),
                selected: prefs.dock == dock,
                enabled: loaded,
            })
            .collect(),
        hint: None,
    });
    blocks.push(Block::Choice {
        label: "Auto-hide".into(),
        options: AutoHide::ALL
            .into_iter()
            .map(|mode| Opt {
                id: format!("account.overlay.autohide.{}", mode.name()),
                label: auto_hide_label(mode).into(),
                selected: prefs.auto_hide == mode,
                enabled: loaded,
            })
            .collect(),
        hint: (prefs.auto_hide == AutoHide::NeverVisible).then(|| {
            if crate::platform::keys::chords_shown() {
                crate::chord_text!(
                    "With the overlay off, the microphone indicator is the only thing drawn over \
                     your session. Open it with {} for connection details.",
                    HudSummon
                )
            } else {
                "With the overlay off, the microphone indicator is the only thing drawn over your \
                 session. Hold a controller's Start button to open it for connection details."
            }
            .to_owned()
        }),
    });
    if let Some(notice) = &input.hud_notice {
        blocks.push(status_line(notice.clone(), Tone::Error));
    }
    blocks
}

fn audio_section(input: &AccountInput) -> Vec<Block> {
    use super::audio::{mic_restricted, MicPermission, MIC_DENIED, OPEN_SETTINGS};
    let audio = &input.audio;
    let tv = input.form == crate::device::Form::Tv;
    let mut blocks = vec![Block::Kicker {
        text: "Microphone".into(),
    }];
    if !audio.can_capture {
        // The platform gives Photon no microphone (tvOS has none; iOS not yet): nothing to
        // switch or ask for.
        blocks.push(note(
            if tv {
                "An Apple TV has no microphone for Photon to use, so a session never sends \
                 sound from the room."
            } else {
                crate::form_text!(
                    input.form,
                    "Photon does not use the microphone on {this} yet, so a session never sends \
                     sound from the room."
                )
            },
            Tone::Muted,
        ));
    } else {
        blocks.push(note(
            crate::form_text!(
                input.form,
                "Every session starts with the microphone off. Turn it on from the session \
                 menu's microphone button; {os} asks for permission the first time."
            ),
            Tone::Muted,
        ));
        match audio.permission {
            MicPermission::Granted => blocks.push(note(
                crate::form_text!(input.form, "{OS} lets Photon use the microphone."),
                Tone::Ok,
            )),
            MicPermission::NotDetermined => blocks.push(note(
                crate::form_text!(
                    input.form,
                    "{OS} has not been asked yet: it asks the first time you turn the microphone \
                     on."
                ),
                Tone::Muted,
            )),
            MicPermission::Denied => {
                blocks.push(note(MIC_DENIED, Tone::Warn));
                blocks.push(Block::Buttons {
                    buttons: vec![Btn::new(
                        AUDIO_MIC_SETTINGS,
                        OPEN_SETTINGS,
                        ButtonKind::Quiet,
                    )],
                });
            }
            MicPermission::Restricted => blocks.push(note(mic_restricted(input.form), Tone::Warn)),
        }
    }
    blocks.push(Block::Kicker {
        text: "Sound output".into(),
    });
    if !audio.picks_output {
        // The system routes the sound (an iPhone's, an iPad's, an Apple TV's own settings):
        // no device to pick here.
        blocks.push(note(
            if tv {
                "Sound plays where this Apple TV sends it: choose the speakers or AirPlay in \
                 tvOS's own settings."
            } else {
                crate::form_text!(
                    input.form,
                    "Sound plays where {this} sends it: choose the speaker, headphones or AirPlay \
                     in {os}'s Control Center."
                )
            },
            Tone::Muted,
        ));
        return blocks;
    }
    let value = audio
        .rows
        .iter()
        .find(|row| row.selected)
        .map_or_else(|| "System default".to_owned(), |row| row.label.clone());
    blocks.push(Block::Picker {
        id: AUDIO_OUTPUT.into(),
        label: "Output".into(),
        value,
        enabled: true,
        hint: Some(audio.note.clone()),
    });
    blocks
}

fn appearance(input: &AccountInput) -> Vec<Block> {
    // An Apple TV is the TV form itself: dark only, its own type scale, and no Couch mode to
    // enter (design language §3.1, §7.4).
    let tv = input.form == crate::device::Form::Tv;
    let theme_hint = if tv {
        "This Apple TV draws everything dark, as the TV form does."
    } else if input.couch {
        crate::form_text!(
            input.form,
            "Couch mode draws everything dark, as a TV does; your choice comes back when it \
             ends. Kept on {this}."
        )
    } else {
        crate::form_text!(
            input.form,
            "Home, the library, game pages and Account follow it; the loader, the stream and its \
             menu stay dark. Match system follows {os}'s appearance. Kept on {this}."
        )
    };
    let mut blocks = vec![
        Block::Choice {
            label: "Theme".into(),
            options: ThemeChoice::ALL
                .into_iter()
                .map(|choice| Opt {
                    id: format!("account.appearance.theme.{}", choice.name()),
                    label: choice.label().into(),
                    selected: input.ui.theme == choice,
                    enabled: !tv,
                })
                .collect(),
            hint: Some(theme_hint.into()),
        },
        Block::Choice {
            label: "Text size".into(),
            options: TextSize::ALL
                .into_iter()
                .map(|size| Opt {
                    id: format!("{APPEARANCE_TEXT}{}", size.name()),
                    label: size.label().into(),
                    selected: input.ui.text_size == size,
                    // The TV form has its own type scale (an Apple TV, Couch mode).
                    enabled: !input.couch && !tv,
                })
                .collect(),
            hint: Some(
                if tv {
                    "This Apple TV draws text at the TV form's own size, for reading from the \
                     sofa."
                } else if input.couch {
                    "Couch mode draws text at the TV's own size; your choice comes back when it \
                     ends."
                } else {
                    crate::form_text!(
                        input.form,
                        "Every title, label and line of text in Photon, the in-session menu's \
                         included. Match system is 100 % unless {os} reports a larger body text \
                         size. Kept on {this}."
                    )
                }
                .into(),
            ),
        },
    ];
    // Couch mode is the desktop's way into the TV layout: an Apple TV is the TV form already,
    // and an iPhone or an iPad has no TV layout to take (`model::couch`).
    if input.form.is_desktop() {
        blocks.push(switch_block(
            APPEARANCE_COUCH,
            "Couch mode",
            input.couch,
            true,
            Some(crate::chord_text!(
                "The TV layout, full screen and dark, for a controller from the sofa. Also \
                     View > Couch Mode ({}) or a controller's Home button. Back on Home leaves \
                     it.",
                Couch
            )),
        ));
    }
    blocks
}

fn devices(input: &AccountInput) -> Vec<Block> {
    let resource = &input.account.devices;
    let mut blocks = Vec::new();
    if let Some(state) = resource_state(
        resource.status,
        resource.value.as_ref(),
        resource.failure.as_ref(),
        "your devices",
    ) {
        blocks.push(state);
    }
    let list = resource.value.as_deref().unwrap_or_default();
    if resource.value.is_some() && list.is_empty() {
        blocks.push(Block::Empty {
            title: "No devices".into(),
            text: "No device record yet. Capabilities are measured the first time you sign in."
                .into(),
        });
    }
    for device in list {
        let mut tags = Vec::new();
        if device.current {
            tags.push("this device".to_owned());
        }
        if device.active_session_id.is_some() {
            tags.push("streaming now".to_owned());
        }
        let name = input
            .ui
            .shown_name(device.id)
            .map_or_else(|| device_label(device), str::to_owned);
        let trusted = input.ui.shown_trusted(device.id).unwrap_or(device.trusted);
        let busy = input.ui.revoking == Some(device.id);
        // Core never revokes the device in use: its card offers what it can do, the sign-out.
        let leave = if device.current {
            Btn::action(
                device_id(device.id, "sign-out"),
                ActionId::AccountSignOut,
                LabelContext::Here,
                input.form,
            )
        } else {
            Btn::action(
                device_id(device.id, "revoke"),
                ActionId::DeviceRevoke,
                if busy {
                    LabelContext::Pending
                } else {
                    LabelContext::Default
                },
                input.form,
            )
            .on_device(device.id)
            .enabled(!busy)
        };
        blocks.push(Block::Item {
            item: Item {
                title: name,
                tags,
                mono: device.device_key.clone(),
                lines: vec![
                    format!(
                        "Last seen {}",
                        relative_time(input.now_ms, device.last_seen_at_unix_ms)
                    ),
                    format!("First seen {}", date(device.first_seen_at_unix_ms)),
                ],
                switch: Some(Switch {
                    id: device_id(device.id, "trusted"),
                    label: "Trusted device".into(),
                    on: trusted,
                    enabled: !busy,
                }),
                buttons: vec![
                    Btn::new(device_id(device.id, "rename"), "Rename", ButtonKind::Quiet)
                        .enabled(!busy),
                    leave,
                ],
            },
        });
    }
    blocks.push(note(
        "Revoking signs that device out immediately and ends any session it is running.",
        Tone::Muted,
    ));
    let failed = save_failure(input, Section::Devices);
    if !failed.is_empty() {
        blocks.extend(failed);
    } else if let Some(notice) = input.ui.notice(Section::Devices) {
        blocks.push(status_line(notice.text.clone(), notice.tone));
    }
    blocks
}

fn password(input: &AccountInput) -> Vec<Block> {
    let draft = &input.ui.password;
    let busy = draft.busy.is_some();
    let field = |id: &str, label: &str, text: &str| Block::Field {
        field: Field {
            id: id.into(),
            label: label.into(),
            placeholder: "••••••••••••".into(),
            text: String::new(),
            secret: Some(Masked::new(text)),
            enabled: !busy,
        },
        hint: None,
    };
    let mut blocks = vec![
        note("Use at least 12 characters.", Tone::Muted),
        field(PASSWORD_CURRENT, "Current password", &draft.current),
        field(PASSWORD_NEW, "New password", &draft.new),
        field(PASSWORD_CONFIRM, "Confirm new password", &draft.confirm),
    ];
    if let Some(error) = &draft.error {
        blocks.push(status_line(error.clone(), Tone::Error));
    }
    blocks.push(note(
        "Changing your password signs you out of every device, including this one, and ends any \
         session you have running.",
        Tone::Warn,
    ));
    if input.stream_live {
        blocks.push(note(
            crate::form_text!(
                input.form,
                "End the session on {this} before changing your password."
            ),
            Tone::Muted,
        ));
    }
    blocks.push(Block::Buttons {
        buttons: vec![Btn::new(
            PASSWORD_SUBMIT,
            if busy {
                "Updating…"
            } else {
                "Update password"
            },
            ButtonKind::Primary,
        )
        .enabled(!busy && !input.stream_live)],
    });
    blocks
}

fn storage(input: &AccountInput) -> Vec<Block> {
    let resource = &input.account.storage;
    let mut blocks = Vec::new();
    if let Some(state) = resource_state(
        resource.status,
        resource.value.as_ref(),
        resource.failure.as_ref(),
        "your storage",
    ) {
        blocks.push(state);
        return blocks;
    }
    let items = resource.value.as_deref().unwrap_or_default();
    let total: u64 = items.iter().map(|i| i.bytes_used).sum();
    let largest = items.iter().map(|i| i.bytes_used).max().unwrap_or(0);
    blocks.push(Block::Stats {
        stats: vec![
            ("Apps with storage".into(), items.len().to_string()),
            ("Total used".into(), bytes(total)),
            ("Largest app".into(), bytes(largest)),
        ],
    });
    if items.is_empty() {
        blocks.push(Block::Empty {
            title: "No managed storage yet".into(),
            text: "A home is provisioned the first time you launch an app that keeps save data."
                .into(),
        });
        return blocks;
    }
    blocks.push(Block::Storage {
        rows: items
            .iter()
            .map(|item| StorageRow {
                app: item.app_name.clone(),
                share: if largest > 0 {
                    (item.bytes_used as f64 / largest as f64) as f32
                } else {
                    0.0
                },
                size: bytes(item.bytes_used),
                last_used: item
                    .last_used_at_unix_ms
                    .map_or_else(|| "—".to_owned(), |at| relative_time(input.now_ms, at)),
            })
            .collect(),
    });
    blocks
}

/// A session state the web client still offers to end (`pending`, `assigned`, `starting`,
/// `running`).
pub fn is_live(state: &ServerSessionState) -> bool {
    matches!(
        state,
        ServerSessionState::Pending
            | ServerSessionState::Assigned
            | ServerSessionState::Starting
            | ServerSessionState::Running
    )
}

fn sessions(input: &AccountInput) -> Vec<Block> {
    let mut blocks = Vec::new();
    let live: Vec<&SessionRecord> = input
        .sessions
        .iter()
        .filter(|s| is_live(&s.state))
        .collect();
    if live.is_empty() {
        blocks.push(Block::Empty {
            title: "Nothing running".into(),
            text: "Sessions you start from the library appear here while they are live.".into(),
        });
    }
    for session in live {
        let ending = input.ui.ending.contains(&session.id);
        let mut buttons = Vec::new();
        if session.state == ServerSessionState::Running {
            buttons.push(
                Btn::new(
                    session_id(session.id, "resume"),
                    "Resume",
                    ButtonKind::Quiet,
                )
                .enabled(input.can_resume && !ending),
            );
        }
        buttons.push(
            Btn::action(
                session_id(session.id, "end"),
                ActionId::AccountSessionEnd,
                if ending {
                    LabelContext::Pending
                } else {
                    LabelContext::Default
                },
                input.form,
            )
            .enabled(!ending),
        );
        let host = session.host_id.map_or_else(
            || "—".to_owned(),
            |id| id.to_string().chars().take(8).collect(),
        );
        blocks.push(Block::Item {
            item: Item {
                title: input.app_name(session.app_id),
                tags: Vec::new(),
                mono: Some(format!(
                    "Host {host} · {}",
                    duration(input.now_ms, session.started_at_unix_ms)
                )),
                lines: Vec::new(),
                switch: None,
                buttons,
            },
        });
    }
    if let Some(notice) = input.ui.notice(Section::Sessions) {
        blocks.push(status_line(notice.text.clone(), notice.tone));
    }
    blocks
}

/// Rename device's example name, in this device's words.
fn rename_placeholder(form: Form) -> &'static str {
    match form {
        Form::Mac => "Living-room Mac",
        Form::Desktop => "Living-room PC",
        Form::Phone => "My iPhone",
        Form::Pad => "My iPad",
        Form::Tv => "Living-room Apple TV",
    }
}

fn dialog(input: &AccountInput) -> Option<Dialog> {
    let state = input.ui.dialog.as_ref()?;
    Some(match state {
        DialogState::Revoke(id) => {
            let device = input
                .account
                .devices
                .value
                .as_ref()
                .and_then(|list| list.iter().find(|d| d.id == *id));
            let label = device.map_or_else(|| "this device".to_owned(), device_label);
            let mut body = vec![format!(
                "This signs {label} out immediately and revokes its access."
            )];
            if device.is_some_and(|d| d.active_session_id.is_some()) {
                body.push("It has a live streaming session, which will end.".to_owned());
            }
            Dialog {
                title: "Revoke device".into(),
                body,
                field: None,
                list: Vec::new(),
                buttons: vec![
                    Btn::new(CONFIRM_CANCEL, "Cancel", ButtonKind::Quiet),
                    Btn::action(
                        CONFIRM_OK,
                        ActionId::DeviceRevoke,
                        LabelContext::Confirm,
                        input.form,
                    )
                    .on_device(*id),
                ],
                focus: CONFIRM_CANCEL.into(),
            }
        }
        DialogState::SignOutHere => Dialog {
            title: sign_out_here(input.form),
            body: vec![
                input.form.words(
                    "This signs {this} out and forgets its sign-in here. Signing in again needs \
                     your password.",
                ),
                input.form.words(
                    "{This} stays in your device list; revoke it from another device to remove it.",
                ),
            ],
            field: None,
            list: Vec::new(),
            buttons: vec![
                Btn::new(CONFIRM_CANCEL, "Cancel", ButtonKind::Quiet),
                Btn::action(
                    CONFIRM_OK,
                    ActionId::AccountSignOut,
                    LabelContext::Default,
                    input.form,
                ),
            ],
            focus: CONFIRM_CANCEL.into(),
        },
        DialogState::EndSession(id) => {
            let name = input
                .sessions
                .iter()
                .find(|s| s.id == *id)
                .map_or_else(|| "this session".to_owned(), |s| input.app_name(s.app_id));
            Dialog {
                title: "End session".into(),
                body: vec![format!(
                    "This ends {name} on your server, on whichever device is playing it. \
                     Anything not saved in the game is lost."
                )],
                field: None,
                list: Vec::new(),
                buttons: vec![
                    Btn::new(CONFIRM_CANCEL, "Cancel", ButtonKind::Quiet),
                    Btn::action(
                        CONFIRM_OK,
                        ActionId::AccountSessionEnd,
                        LabelContext::Confirm,
                        input.form,
                    ),
                ],
                focus: CONFIRM_CANCEL.into(),
            }
        }
        DialogState::Rename { draft, .. } => Dialog {
            title: "Rename device".into(),
            body: Vec::new(),
            field: Some(Field {
                id: RENAME_FIELD.into(),
                label: "Device name".into(),
                placeholder: rename_placeholder(input.form).into(),
                text: draft.clone(),
                secret: None,
                enabled: true,
            }),
            list: Vec::new(),
            buttons: vec![
                Btn::new(RENAME_CANCEL, "Cancel", ButtonKind::Quiet),
                Btn::new(RENAME_SAVE, "Save", ButtonKind::Primary)
                    .enabled(!draft.trim().is_empty()),
            ],
            focus: RENAME_FIELD.into(),
        },
        DialogState::Picker(kind) => {
            let rows = picker_rows(*kind, input);
            let list: Vec<Opt> = rows
                .rows
                .iter()
                .enumerate()
                .map(|(index, (value, label))| Opt {
                    id: pick_id(index),
                    label: label.clone(),
                    selected: *value == rows.current,
                    enabled: true,
                })
                .collect();
            let focus = list
                .iter()
                .find(|opt| opt.selected)
                .or(list.first())
                .map_or_else(|| PICK_CANCEL.to_owned(), |opt| opt.id.clone());
            Dialog {
                title: rows.title,
                body: Vec::new(),
                field: None,
                list,
                buttons: vec![Btn::new(PICK_CANCEL, "Cancel", ButtonKind::Quiet)],
                focus,
            }
        }
    })
}

/// The keyboard a layout pick saves: the layout with its basic variant (`None`: the install's).
pub fn keyboard_for(layout: Option<String>) -> Option<KeyboardLayout> {
    layout.map(|layout| KeyboardLayout {
        layout,
        variant: String::new(),
    })
}
