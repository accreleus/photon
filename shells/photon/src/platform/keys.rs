//! Keyboard shortcuts, owned by the platform layer: every chord is written once against a
//! *primary* modifier (`primary-k`), and [`keystroke`] maps it for an [`Os`]: ⌘ on Apple's systems,
//! Ctrl on Linux and Windows. A short override table ([`convention`]) holds the platform
//! conventions that are not a plain modifier swap (full screen is F11 off the Mac, Back is
//! Alt+Left, Quit on Windows is Alt+F4, and the Mac's app chords are not bound where the system
//! owns them or there is no such thing: iPadOS keeps ⌘H and ⌘Q for itself).
//!
//! Everything the app shows of a chord (the menus' key equivalents, the palette's footer hint,
//! the tooltips, the shortcut sheet, the account page's notes) comes from [`label`] and
//! [`shown`], so a Linux build says `Ctrl+K` where the Mac says `⌘K`.
//!
//! Pure: a function of [`Chord`] and [`Os`], no OS call, compiled on every target, so the mapping
//! for every platform is tested on any one of them (`tests` below), and the model may read labels
//! from it without depending on a platform backend.
//!
//! The README's chord table (`shells/photon/README.md`, "Keyboard shortcuts") is this table, one
//! column per platform; `tests::the_readme_table_is_this_table` holds the two together.

use std::sync::OnceLock;

use crate::model::nav::Destination;

/// The platform a chord is mapped for. iOS and tvOS rows are for a hardware keyboard (an iPad's,
/// or one paired with an Apple TV).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Os {
    MacOs,
    Linux,
    Windows,
    /// iOS and iPadOS.
    IOs,
    TvOs,
}

impl Os {
    pub const ALL: [Os; 5] = [Os::MacOs, Os::Linux, Os::Windows, Os::IOs, Os::TvOs];

    /// The platform this build runs on.
    pub const fn current() -> Os {
        if cfg!(target_os = "windows") {
            Os::Windows
        } else if cfg!(target_os = "ios") {
            Os::IOs
        } else if cfg!(target_os = "tvos") {
            Os::TvOs
        } else if cfg!(target_vendor = "apple") {
            Os::MacOs
        } else {
            Os::Linux
        }
    }

    /// Apple's systems: ⌘ as the primary modifier, and the modifier glyphs in labels.
    pub const fn is_apple(self) -> bool {
        matches!(self, Os::MacOs | Os::IOs | Os::TvOs)
    }

    /// The primary modifier as GPUI spells it in a keystroke.
    pub const fn primary(self) -> &'static str {
        if self.is_apple() {
            "cmd"
        } else {
            "ctrl"
        }
    }

    /// The README column's heading.
    pub const fn name(self) -> &'static str {
        match self {
            Os::MacOs => "macOS",
            Os::Linux => "Linux",
            Os::Windows => "Windows",
            Os::IOs => "iOS / iPadOS",
            Os::TvOs => "tvOS",
        }
    }
}

// In a browser no font has the modifier glyphs, so its hints must be the PC's words, on a Mac too
// (scripts/check/check-web-glyphs.py counts on it).
#[cfg(target_family = "wasm")]
const _: () = assert!(!Os::current().is_apple());

/// Every chord the app binds or shows: the app's own commands, not a control's own key (Return,
/// Escape, the arrows, Tab).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Chord {
    Quit,
    Hide,
    HideOthers,
    Minimize,
    Undo,
    Cut,
    Copy,
    Paste,
    SelectAll,
    Home,
    Library,
    Search,
    Account,
    Palette,
    PalettePlay,
    FindGames,
    Back,
    Forward,
    Settings,
    Fullscreen,
    Couch,
    /// The HUD's summon (core's router reads it while input is captured).
    HudSummon,
    /// Capture or release mouse and keyboard (core's `DeliberateRelease` while captured).
    Release,
    Stats,
}

impl Chord {
    pub const ALL: [Chord; 24] = [
        Chord::Quit,
        Chord::Hide,
        Chord::HideOthers,
        Chord::Minimize,
        Chord::Undo,
        Chord::Cut,
        Chord::Copy,
        Chord::Paste,
        Chord::SelectAll,
        Chord::Home,
        Chord::Library,
        Chord::Search,
        Chord::Account,
        Chord::Palette,
        Chord::PalettePlay,
        Chord::FindGames,
        Chord::Back,
        Chord::Forward,
        Chord::Settings,
        Chord::Fullscreen,
        Chord::Couch,
        Chord::HudSummon,
        Chord::Release,
        Chord::Stats,
    ];

    /// The chord as written once for every platform, against the primary modifier.
    pub const fn written(self) -> &'static str {
        match self {
            Chord::Quit => "primary-q",
            Chord::Hide => "primary-h",
            Chord::HideOthers => "alt-primary-h",
            Chord::Minimize => "primary-m",
            Chord::Undo => "primary-z",
            Chord::Cut => "primary-x",
            Chord::Copy => "primary-c",
            Chord::Paste => "primary-v",
            Chord::SelectAll => "primary-a",
            Chord::Home => "primary-1",
            Chord::Library => "primary-2",
            Chord::Search => "primary-3",
            Chord::Account => "primary-4",
            Chord::Palette => "primary-k",
            Chord::PalettePlay => "primary-enter",
            Chord::FindGames => "primary-f",
            Chord::Back => "primary-[",
            Chord::Forward => "primary-]",
            Chord::Settings => "primary-,",
            Chord::Fullscreen => "ctrl-primary-f",
            Chord::Couch => "ctrl-primary-c",
            // The session's chords are core's, the same on every platform (Ctrl, Alt and Shift
            // together never reach a game as a common key). On Windows, Ctrl+Alt is also AltGr:
            // kept anyway, because core's router reads these chords while input is captured and
            // matches the virtual key, not the character (Moonlight's Ctrl+Alt+Shift+Z/Q on
            // Windows are the same chords). The README's chord table notes the one risk.
            Chord::HudSummon => "ctrl-alt-shift-q",
            Chord::Release => "ctrl-alt-shift-z",
            Chord::Stats => "shift-s",
        }
    }

    /// What the chord does, for the README's table.
    pub const fn does(self) -> &'static str {
        match self {
            Chord::Quit => "Quit (ends the session first)",
            Chord::Hide => "Hide Photon",
            Chord::HideOthers => "Hide others",
            Chord::Minimize => "Minimize",
            Chord::Undo => "Undo (text field)",
            Chord::Cut => "Cut (text field)",
            Chord::Copy => "Copy (text field)",
            Chord::Paste => "Paste (text field)",
            Chord::SelectAll => "Select all (text field)",
            Chord::Home => Destination::Home.label(),
            Chord::Library => Destination::Library.label(),
            Chord::Search => "Focus search",
            Chord::Account => Destination::Account.label(),
            Chord::Palette => "Open or close the palette",
            Chord::PalettePlay => "Palette: play the selected game",
            Chord::FindGames => Destination::Search.label(),
            Chord::Back => "Back",
            Chord::Forward => "Forward",
            Chord::Settings => "Settings (Account)",
            Chord::Fullscreen => "Enter or leave full screen",
            Chord::Couch => "Couch mode",
            Chord::HudSummon => "Session menu (HUD)",
            Chord::Release => "Capture or release mouse and keyboard",
            Chord::Stats => "Stats (session, released)",
        }
    }
}

/// The platform conventions that are not a plain swap of the primary modifier: `Some(Some(keys))`
/// binds `keys` instead, `Some(None)` binds nothing there (the window manager or the OS owns it),
/// `None` takes the written chord with the platform's primary modifier.
pub const fn convention(chord: Chord, os: Os) -> Option<Option<&'static str>> {
    match (chord, os) {
        (_, Os::MacOs) => None,
        // iPadOS owns ⌘H (home) and ⌘Q; an app neither quits, hides nor minimises itself on
        // iOS or tvOS.
        (Chord::Quit | Chord::Hide | Chord::HideOthers | Chord::Minimize, Os::IOs | Os::TvOs) => {
            Some(None)
        }
        // Every other chord as the Mac has it.
        (_, Os::IOs | Os::TvOs) => None,
        // In a browser F11 is the browser's own full screen (a page never gets it, and the
        // picture would not fill it): no key there, the HUD's button is the way.
        (Chord::Fullscreen, _) if cfg!(target_family = "wasm") => Some(None),
        // The PC convention for full screen; Ctrl+Ctrl+F is no chord.
        (Chord::Fullscreen, _) => Some(Some("f11")),
        // Ctrl+Ctrl+C would be Copy.
        (Chord::Couch, _) => Some(Some("ctrl-shift-c")),
        (Chord::Quit, Os::Windows) => Some(Some("alt-f4")),
        // A browser's Back and Forward off the Mac.
        (Chord::Back, _) => Some(Some("alt-left")),
        (Chord::Forward, _) => Some(Some("alt-right")),
        // No app hiding, and minimising is the window manager's.
        (Chord::Hide | Chord::HideOthers | Chord::Minimize, _) => Some(None),
        _ => None,
    }
}

/// `written` with `primary` replaced by `os`'s primary modifier.
pub fn expand(written: &str, os: Os) -> String {
    written
        .split('-')
        .map(|part| {
            if part == "primary" {
                os.primary()
            } else {
                part
            }
        })
        .collect::<Vec<_>>()
        .join("-")
}

/// The keystroke `chord` is bound to on `os`, as GPUI parses it (`cmd-k`, `ctrl-k`, `f11`), or
/// `None` where it is not bound.
pub fn keystroke(chord: Chord, os: Os) -> Option<String> {
    match convention(chord, os) {
        Some(keys) => keys.map(str::to_owned),
        None => Some(expand(chord.written(), os)),
    }
}

/// How `chord` is shown on `os` (`⌘K`, `⌃⌥⇧Z`, `Ctrl+K`, `F11`), or `None` where it is not bound.
pub fn label(chord: Chord, os: Os) -> Option<String> {
    keystroke(chord, os).map(|keys| label_keys(&keys, os))
}

/// How a keystroke GPUI parses (`ctrl-alt-shift-z`) is shown on `os`: the Mac's modifier glyphs
/// in its order (⌃⌥⇧⌘) before the key, or `Ctrl+Alt+Shift+Z` elsewhere.
pub fn label_keys(keys: &str, os: Os) -> String {
    let parts: Vec<&str> = keys.split('-').collect();
    let Some((key, modifiers)) = parts.split_last() else {
        return String::new();
    };
    let held = |name: &str| modifiers.contains(&name);
    match os {
        Os::MacOs | Os::IOs | Os::TvOs => {
            let mut shown = String::new();
            for (modifier, glyph) in [("ctrl", '⌃'), ("alt", '⌥'), ("shift", '⇧'), ("cmd", '⌘')]
            {
                if held(modifier) {
                    shown.push(glyph);
                }
            }
            shown.push_str(&mac_key(key));
            shown
        }
        Os::Linux | Os::Windows => {
            let mut shown: Vec<String> = [("ctrl", "Ctrl"), ("alt", "Alt"), ("shift", "Shift")]
                .into_iter()
                .filter(|(modifier, _)| held(modifier))
                .map(|(_, name)| name.to_owned())
                .collect();
            if held("cmd") {
                shown.push(if os == Os::Windows { "Win" } else { "Super" }.to_owned());
            }
            shown.push(pc_key(key));
            shown.join("+")
        }
    }
}

fn mac_key(key: &str) -> String {
    match key {
        "enter" => "↵".to_owned(),
        "left" => "←".to_owned(),
        "right" => "→".to_owned(),
        "up" => "↑".to_owned(),
        "down" => "↓".to_owned(),
        "escape" => "Esc".to_owned(),
        key => key.to_uppercase(),
    }
}

fn pc_key(key: &str) -> String {
    match key {
        "enter" => "Enter".to_owned(),
        "left" => "Left".to_owned(),
        "right" => "Right".to_owned(),
        "up" => "Up".to_owned(),
        "down" => "Down".to_owned(),
        "escape" => "Esc".to_owned(),
        key => key.to_uppercase(),
    }
}

/// The plain keys that summon the session menu (the HUD) on `os`, besides its chord, and close
/// it again: a TV's remote, whose Menu press arrives as `escape` and Play/Pause as `space`; an
/// iPhone's or iPad's hardware keyboard, Escape. A desktop's Escape stays the game's and its
/// windows' (the chord summons there). Bound in the session only (`screens::key_bindings`), under
/// the HUD's own Escape (which closes the shelf first) and the loader's (which cancels).
pub fn session_menu_keys(os: Os) -> &'static [&'static str] {
    match os {
        Os::TvOs => &["escape", "space"],
        Os::IOs => &["escape"],
        Os::MacOs | Os::Linux | Os::Windows => &[],
    }
}

/// Whether chords are shown beside what they do (`device::Form::shows_chords`): on by default,
/// off for a form with no hardware keyboard to press them on (a TV, a phone, a pad). Set once by
/// the host before the first frame; [`shown`] and [`chord_text!`](crate::chord_text) follow it.
static CHORDS_SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Show chords beside what they do, or not (the device's form says: `Form::shows_chords`).
pub fn show_chords(on: bool) {
    CHORDS_SHOWN.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// Whether chords are shown ([`show_chords`]).
pub fn chords_shown() -> bool {
    CHORDS_SHOWN.load(std::sync::atomic::Ordering::Relaxed)
}

/// `text` as [`chord_text!`](crate::chord_text) made it with no chords shown: every chord's
/// parentheses, left empty, taken out with the space before them ("Menu ()" is "Menu"). A chord
/// written anywhere else in a sentence has no such fallback; its view says what to show instead.
pub fn without_chords(text: &str) -> String {
    let text = text.replace(" ()", "").replace("()", "");
    text.split(' ')
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// How `chord` is shown on this platform ([`Os::current`]), worked out once per run. Empty where
/// it is not bound, and while chords are not shown ([`show_chords`]); the chords the views show
/// are bound everywhere (`tests`).
pub fn shown(chord: Chord) -> &'static str {
    static SHOWN: [OnceLock<String>; Chord::ALL.len()] =
        [const { OnceLock::new() }; Chord::ALL.len()];
    if !chords_shown() {
        return "";
    }
    let index = Chord::ALL
        .iter()
        .position(|known| *known == chord)
        .unwrap_or_default();
    SHOWN[index]
        .get_or_init(|| label(chord, Os::current()).unwrap_or_default())
        .as_str()
}

/// `keystroke` ("shift-tab") as a log may say it: one that moves or presses by name, any other as
/// "key", since it may be typed text.
pub fn loggable(keystroke: &str) -> &str {
    let key = keystroke.rsplit('-').next().unwrap_or_default();
    match key {
        "up" | "down" | "left" | "right" | "home" | "end" | "pageup" | "pagedown" | "tab"
        | "enter" | "escape" | "select" | "menu" => keystroke,
        _ => "key",
    }
}

/// Text with this platform's chord labels in it, made once per call site (a `&'static str`, so a
/// view that held a literal keeps its types): `chord_text!("Menu ({})", HudSummon)`. With chords
/// not shown ([`show_chords`]) a chord in parentheses goes with them ([`without_chords`]).
#[macro_export]
macro_rules! chord_text {
    ($text:literal $(, $chord:ident)+ $(,)?) => {{
        static TEXT: [::std::sync::OnceLock<String>; 2] =
            [const { ::std::sync::OnceLock::new() }; 2];
        let shown = $crate::platform::keys::chords_shown();
        TEXT[usize::from(shown)]
            .get_or_init(|| {
                let text = format!(
                    $text
                    $(, $crate::platform::keys::shown($crate::platform::keys::Chord::$chord))+
                );
                if shown {
                    text
                } else {
                    $crate::platform::keys::without_chords(&text)
                }
            })
            .as_str()
    }};
}

/// The chord table, one column per platform, as the README holds it (Markdown).
pub fn readme_table() -> String {
    let names: Vec<&str> = Os::ALL.iter().map(|os| os.name()).collect();
    let mut table = format!(
        "| Does | {} |\n|---{}|\n",
        names.join(" | "),
        "|---".repeat(Os::ALL.len())
    );
    for chord in Chord::ALL {
        let cells: Vec<String> = Os::ALL
            .iter()
            .map(|os| label(chord, *os).unwrap_or_else(|| "(not bound)".to_owned()))
            .collect();
        table.push_str(&format!("| {} | {} |\n", chord.does(), cells.join(" | ")));
    }
    table
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With no chords shown (a TV, a phone, a pad), a chord in parentheses leaves no trace.
    #[test]
    fn a_hidden_chord_takes_its_parentheses_with_it() {
        assert_eq!(without_chords("Menu ()"), "Menu");
        assert_eq!(without_chords("Performance stats ()"), "Performance stats");
        assert_eq!(
            without_chords("Also View > Couch Mode () or a controller's Home button."),
            "Also View > Couch Mode or a controller's Home button."
        );
        assert_eq!(without_chords("Nothing to take"), "Nothing to take");
    }

    /// What a browser shows ([`Os::Linux`]): plain letters, which every font has (#212).
    #[test]
    fn a_pc_label_is_ascii() {
        for os in [Os::Linux, Os::Windows] {
            for chord in Chord::ALL {
                let label = label(chord, os).unwrap_or_default();
                assert!(label.is_ascii(), "{chord:?} on {os:?}: {label}");
            }
        }
    }

    /// A log names a key that moves, and never one that types.
    #[test]
    fn a_log_names_only_keys_that_type_nothing() {
        for named in ["tab", "shift-tab", "enter", "escape", "down"] {
            assert_eq!(loggable(named), named);
        }
        for typed in ["a", "shift-a", "7", "-", "cmd-v", "space", "\u{e9}", ""] {
            assert_eq!(loggable(typed), "key");
        }
    }

    /// The Mac's chords are exactly what the app bound before the platform layer: no change on
    /// macOS.
    #[test]
    fn the_mac_keeps_its_chords() {
        let want = [
            (Chord::Quit, "cmd-q"),
            (Chord::Hide, "cmd-h"),
            (Chord::HideOthers, "alt-cmd-h"),
            (Chord::Minimize, "cmd-m"),
            (Chord::Undo, "cmd-z"),
            (Chord::Cut, "cmd-x"),
            (Chord::Copy, "cmd-c"),
            (Chord::Paste, "cmd-v"),
            (Chord::SelectAll, "cmd-a"),
            (Chord::Home, "cmd-1"),
            (Chord::Library, "cmd-2"),
            (Chord::Search, "cmd-3"),
            (Chord::Account, "cmd-4"),
            (Chord::Palette, "cmd-k"),
            (Chord::PalettePlay, "cmd-enter"),
            (Chord::FindGames, "cmd-f"),
            (Chord::Back, "cmd-["),
            (Chord::Forward, "cmd-]"),
            (Chord::Settings, "cmd-,"),
            (Chord::Fullscreen, "ctrl-cmd-f"),
            (Chord::Couch, "ctrl-cmd-c"),
            (Chord::HudSummon, "ctrl-alt-shift-q"),
            (Chord::Release, "ctrl-alt-shift-z"),
            (Chord::Stats, "shift-s"),
        ];
        assert_eq!(want.len(), Chord::ALL.len());
        for (chord, keys) in want {
            assert_eq!(
                keystroke(chord, Os::MacOs).as_deref(),
                Some(keys),
                "{chord:?}"
            );
        }
    }

    /// The Mac's labels are the glyphs the views drew before: snapshots stay byte-identical.
    #[test]
    fn the_mac_shows_its_glyphs() {
        for (chord, shown) in [
            (Chord::Palette, "⌘K"),
            (Chord::PalettePlay, "⌘↵"),
            (Chord::Settings, "⌘,"),
            (Chord::Back, "⌘["),
            (Chord::Fullscreen, "⌃⌘F"),
            (Chord::Couch, "⌃⌘C"),
            (Chord::HudSummon, "⌃⌥⇧Q"),
            (Chord::Release, "⌃⌥⇧Z"),
            (Chord::Stats, "⇧S"),
            (Chord::HideOthers, "⌥⌘H"),
            (Chord::Quit, "⌘Q"),
        ] {
            assert_eq!(label(chord, Os::MacOs).as_deref(), Some(shown), "{chord:?}");
        }
    }

    #[test]
    fn linux_and_windows_swap_the_primary_modifier_and_keep_their_conventions() {
        for os in [Os::Linux, Os::Windows] {
            let shown = |chord| label(chord, os);
            assert_eq!(shown(Chord::Palette).as_deref(), Some("Ctrl+K"));
            assert_eq!(shown(Chord::Settings).as_deref(), Some("Ctrl+,"));
            assert_eq!(shown(Chord::PalettePlay).as_deref(), Some("Ctrl+Enter"));
            assert_eq!(shown(Chord::Home).as_deref(), Some("Ctrl+1"));
            assert_eq!(shown(Chord::Fullscreen).as_deref(), Some("F11"));
            assert_eq!(shown(Chord::Back).as_deref(), Some("Alt+Left"));
            assert_eq!(shown(Chord::Forward).as_deref(), Some("Alt+Right"));
            assert_eq!(shown(Chord::Release).as_deref(), Some("Ctrl+Alt+Shift+Z"));
            assert_eq!(shown(Chord::HudSummon).as_deref(), Some("Ctrl+Alt+Shift+Q"));
            assert_eq!(shown(Chord::Stats).as_deref(), Some("Shift+S"));
            assert_eq!(shown(Chord::Couch).as_deref(), Some("Ctrl+Shift+C"));
            assert_eq!(shown(Chord::Hide), None);
            assert_eq!(shown(Chord::HideOthers), None);
            assert_eq!(shown(Chord::Minimize), None);
        }
        assert_eq!(label(Chord::Quit, Os::Linux).as_deref(), Some("Ctrl+Q"));
        assert_eq!(label(Chord::Quit, Os::Windows).as_deref(), Some("Alt+F4"));
    }

    /// Every bound chord parses as GPUI keystrokes, names each modifier once, and no two chords
    /// share a keystroke on one platform (Couch's Ctrl+Ctrl+C would have been Copy).
    #[test]
    fn every_platform_binds_each_keystroke_once() {
        for os in Os::ALL {
            let mut seen: Vec<(String, Chord)> = Vec::new();
            for chord in Chord::ALL {
                let Some(keys) = keystroke(chord, os) else {
                    continue;
                };
                assert!(!keys.contains("primary"), "{keys}");
                gpui::Keystroke::parse(&keys).unwrap_or_else(|_| panic!("{keys} on {os:?}"));
                let parts: Vec<&str> = keys.split('-').collect();
                let (_, modifiers) = parts.split_last().unwrap();
                for modifier in modifiers {
                    assert_eq!(
                        modifiers.iter().filter(|m| *m == modifier).count(),
                        1,
                        "{keys} on {os:?}"
                    );
                }
                if let Some((_, other)) = seen.iter().find(|(known, _)| *known == keys) {
                    panic!("{chord:?} and {other:?} are both {keys} on {os:?}");
                }
                seen.push((keys, chord));
            }
        }
    }

    /// The chords the views name in their text are bound on every platform, so [`shown`] never
    /// leaves a hole in a sentence.
    #[test]
    fn the_chords_the_views_name_are_bound_everywhere() {
        for chord in [
            Chord::Palette,
            Chord::PalettePlay,
            Chord::Settings,
            Chord::Fullscreen,
            Chord::Couch,
            Chord::HudSummon,
            Chord::Release,
            Chord::Stats,
            Chord::Back,
            Chord::Forward,
            Chord::Quit,
        ] {
            for os in Os::ALL {
                // No app quits itself on iOS or tvOS: the views name Quit only in the Mac's menu.
                if chord == Chord::Quit && matches!(os, Os::IOs | Os::TvOs) {
                    continue;
                }
                assert!(label(chord, os).is_some(), "{chord:?} on {os:?}");
            }
        }
    }

    /// In-game passthrough (README, "Keyboard shortcuts"): while a stream holds input, a chord
    /// reaches the UI only if it can never be a game's own key. The session's chords hold Ctrl,
    /// Alt and Shift together on every platform, and Shift-S is the UI's only while released.
    /// Every other Ctrl chord off the Mac (Ctrl+1–4, Ctrl+K, Ctrl+F, Ctrl+C/V/Z/X/A, Ctrl+Q) is
    /// a common game key there, so a port's input monitor must hand them to core's router first,
    /// as the Mac's does.
    #[test]
    fn the_chords_live_while_captured_cannot_be_game_keys() {
        for os in Os::ALL {
            for chord in [Chord::HudSummon, Chord::Release] {
                let keys = keystroke(chord, os).unwrap();
                assert!(keys.starts_with("ctrl-alt-shift-"), "{keys} on {os:?}");
            }
        }
        // The Ctrl chords a game would also see on Linux: the README's list of those that need
        // care, held here.
        let game_facing: Vec<String> = Chord::ALL
            .iter()
            .filter_map(|chord| keystroke(*chord, Os::Linux))
            .filter(|keys| keys.starts_with("ctrl-") && !keys.starts_with("ctrl-alt-shift-"))
            .collect();
        assert_eq!(
            game_facing,
            [
                "ctrl-q",
                "ctrl-z",
                "ctrl-x",
                "ctrl-c",
                "ctrl-v",
                "ctrl-a",
                "ctrl-1",
                "ctrl-2",
                "ctrl-3",
                "ctrl-4",
                "ctrl-k",
                "ctrl-enter",
                "ctrl-f",
                "ctrl-,",
                "ctrl-shift-c",
            ]
        );
    }

    /// iOS and tvOS keep the Mac's chords and glyphs, but not its app chords: iPadOS owns ⌘H
    /// and ⌘Q, and nothing there hides, minimises or quits an app.
    #[test]
    fn ios_and_tvos_keep_the_macs_chords_without_its_app_chords() {
        for os in [Os::IOs, Os::TvOs] {
            for chord in Chord::ALL {
                let unbound = matches!(
                    chord,
                    Chord::Quit | Chord::Hide | Chord::HideOthers | Chord::Minimize
                );
                if unbound {
                    assert_eq!(keystroke(chord, os), None, "{chord:?} on {os:?}");
                } else {
                    assert_eq!(
                        keystroke(chord, os),
                        keystroke(chord, Os::MacOs),
                        "{chord:?} on {os:?}"
                    );
                    assert_eq!(label(chord, os), label(chord, Os::MacOs), "{chord:?}");
                }
            }
        }
    }

    /// Windows keeps the session's Ctrl+Alt+Shift chords (core's router reads them by virtual
    /// key while captured), though Ctrl+Alt is AltGr there: the README says so.
    #[test]
    fn windows_keeps_the_session_chords_and_the_readme_names_the_altgr_risk() {
        assert_eq!(
            keystroke(Chord::Release, Os::Windows).as_deref(),
            Some("ctrl-alt-shift-z")
        );
        assert_eq!(
            keystroke(Chord::HudSummon, Os::Windows).as_deref(),
            Some("ctrl-alt-shift-q")
        );
        assert!(include_str!("../../README.md").contains("AltGr"));
    }

    #[test]
    fn the_readme_table_is_this_table() {
        let readme = include_str!("../../README.md");
        assert!(
            readme.contains(&readme_table()),
            "README.md's chord table is stale; it should read:\n{}",
            readme_table()
        );
    }

    /// The session menu's plain keys: a TV's remote (Menu, Play/Pause) and a tablet keyboard's
    /// Escape; none on the desktop, where Escape stays the game's and the chord summons.
    #[test]
    fn the_session_menu_keys_are_the_remote_s() {
        assert_eq!(session_menu_keys(Os::TvOs), ["escape", "space"]);
        assert_eq!(session_menu_keys(Os::IOs), ["escape"]);
        for os in [Os::MacOs, Os::Linux, Os::Windows] {
            assert!(session_menu_keys(os).is_empty(), "{os:?}");
        }
    }
}
