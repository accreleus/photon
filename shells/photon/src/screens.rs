//! The screens as pure functions of props: the saved servers, add a server, sign in, the library,
//! the session.
//!
//! Nothing here knows about the player, the network or the video layer. [`Screen`] carries what
//! is drawn (strings and a few ids), [`Actions`] carries what a click or a key does, and
//! [`render`] turns the pair into elements out of `gpui-ui-kit` components. The live view
//! (`app.rs`) maps `core`'s `PlayerState` to a [`Screen`] and wires real actions; the snapshot
//! renderer (`snapshot.rs`) feeds fixed [`Screen`]s with inert actions, so the PNGs are the same
//! element tree the app draws.
//!
//! Hand-built on purpose, because the kit has nothing that fits: the type scale (the kit's `Text`
//! sizes are not the repo's `t-*` tokens), the monospace fingerprint block (the kit's `Code` uses
//! the theme's UI font family, not a monospace one), the title bar clearing the traffic lights,
//! and the library's scroll container (the kit's `ScrollArea` needs a fixed `max_height`).

use crate::model::lifecycle::CardKindUi;
use crate::theme::Elevation as _;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    actions, canvas, div, prelude::*, px, AnimationExt as _, AnyElement, App, Bounds, Edges,
    FocusHandle, KeyBinding, MouseButton, Pixels, RenderImage, SharedString, Window,
};
use gpui_ui_kit::{
    AccessibilityExt as _, AccessibilityNode, AriaProps, AriaRole, Button, Card, Checkbox,
    FocusTrap, KeyboardShortcutLabel,
};
use quasar_client_core::ui::{ActionId, Tone};
use uuid::Uuid;

use crate::device::Form;
use crate::elements;
use crate::model::nav::{Destination, Route};
use crate::model::spatial::Direction;
use crate::platform::keys::{self, Chord, Os};
use crate::theme::{self, color, len, metrics, text_len, tokens};
use setup_view::{centered, heard, in_view};
pub use setup_view::{out_of_sight, SetupScroll};

#[path = "account_view.rs"]
mod account_view;
#[path = "game_view.rs"]
mod game_view;
#[path = "home_view.rs"]
mod home_view;
#[path = "hud_view.rs"]
mod hud_view;
#[path = "keyboard_view.rs"]
mod keyboard_view;
#[path = "kit.rs"]
pub mod kit;
#[path = "library_view.rs"]
mod library_view;
#[path = "loader_view.rs"]
mod loader_view;
#[path = "play_view.rs"]
mod play_view;
#[path = "seen_ring.rs"]
pub mod seen_ring;
#[path = "setup_view.rs"]
mod setup_view;
#[path = "touch_view.rs"]
mod touch_view;
pub use home_view::rail_viewport;
pub use library_view::{default_grid_width, laid_out_width, GridFrame, INDEX_W};

actions!(
    photon,
    [
        /// Return in a form: submit it.
        Submit,
        /// Escape in a dialog (trust, remove): back out.
        Cancel,
        /// Cmd-Q, or Photon > Quit Photon: quit the app (which ends any session first).
        Quit,
        /// ⌘1: the frame's Home.
        GoHome,
        /// ⌘2: the frame's Library.
        GoLibrary,
        /// ⌘3: the frame's Search, which is the strip's search field: it opens the palette, as
        /// ⌘K does (⌘K also closes it).
        GoSearch,
        /// Go > Search Page: the Search route's page (no chord).
        GoSearchPage,
        /// The Stream menu's "No session" note: disabled, bound to nothing, so it shows no key.
        NoSessionNote,
        /// ⌘4: the frame's Account.
        GoAccount,
        /// ⌘[ or Escape in the frame: back one route.
        GoBack,
        /// ⌘]: forward one route.
        GoForward,
        /// An arrow in the frame: focus moves by the screen's focus map.
        FocusUp,
        FocusDown,
        FocusLeft,
        FocusRight,
        /// ⌘K in the frame: open the palette, or close it.
        TogglePalette,
        /// The palette's arrows, Return, ⌘Return and Escape.
        PaletteUp,
        PaletteDown,
        PaletteRun,
        PalettePlay,
        PaletteClose,
        /// Escape in the library's search field: clear it.
        ClearSearch,
        /// ⌃⌥⇧Q, or Stream > Show Session Menu: the HUD (U8). While captured core's router has
        /// the chord first and the model opens the HUD from its request.
        HudSummon,
        /// ⌃⌥⇧Z while released, or Stream > Capture Mouse and Keyboard: capture; the button and
        /// the menu item release while captured.
        HudCapture,
        /// ⇧S while released, or Stream > Show Stats: the HUD's Stats section.
        HudStats,
        /// Stream > End Session.
        HudEndSession,
        /// Stream > Turn Microphone On / Off: the HUD's microphone button (U12).
        ToggleMicrophone,
        /// Stream > Continue Playing: the page's Continue playing, while it offers one (U9).
        ContinuePlaying,
        /// ⌃⌘F, or View > Enter or Leave Full Screen: the window's full screen.
        ToggleFullscreen,
        /// ⌘, or Photon > Settings…: the frame's Account (U11; design language §4).
        OpenSettings,
        /// ⌘F, or File > Search…: the strip's search field, as ⌘3 (U11).
        FindGames,
        /// View > Launch Games in Full Screen: Account > Stream quality's switch (U11).
        ToggleLaunchFullscreen,
        /// ⌃⌘C, or View > Couch Mode: the TV layout, full screen and dark (`model::couch`).
        ToggleCouch,
        /// Couch mode's on-screen keyboard (`model::keyboard`): the cursor's moves, the key
        /// under it, closing it, deleting and Done, from a hardware keyboard.
        KeyboardUp,
        KeyboardDown,
        KeyboardLeft,
        KeyboardRight,
        KeyboardPress,
        KeyboardClose,
        KeyboardDelete,
        KeyboardDone,
        /// ⌘M, or Window > Minimize.
        Minimize,
        /// Window > Zoom.
        Zoom,
        /// ⌘H, or Photon > Hide Photon.
        Hide,
        /// ⌥⌘H, or Photon > Hide Others.
        HideOthers,
        /// Photon > Show All.
        ShowAll,
        /// Help > Keyboard Shortcuts: every shortcut in a sheet.
        ShowShortcuts,
        /// The Go menu's note outside the frame (why its items are greyed out): disabled, bound to
        /// nothing.
        NoFrameNote,
        /// The Edit menu (Undo, Cut, Copy, Paste, Select All): each sends its key to the focused
        /// text field (`EDIT_ITEMS`), which does the edit itself.
        EditUndo,
        EditCut,
        EditCopy,
        EditPaste,
        EditSelectAll,
    ]
);

/// Key context of the in-stream HUD while it is summoned (U8).
const HUD_CONTEXT: &str = "PhotonHud";
/// Key context of the session screen (the picture and the HUD at rest).
pub const SESSION_CONTEXT: &str = "PhotonSession";

/// Every shortcut the session has, with its menu bar item (Stream menu): (the chord, the item's
/// name). `tests` hold the two lists together.
pub const STREAM_SHORTCUTS: &[(Chord, &str)] = &[
    (Chord::HudSummon, "Show Session Menu"),
    (Chord::Release, "Capture or Release Mouse and Keyboard"),
    (Chord::Stats, "Show Stats"),
    (Chord::Fullscreen, "Enter or Leave Full Screen"),
];

/// The frame's navigation shortcuts, with their Go menu items (design language §4): (the chord,
/// the item's name). A menu item shows the key of its action's first binding; the test beside
/// `menus` holds the two lists together.
pub const GO_SHORTCUTS: &[(Chord, &str)] = &[
    (Chord::Home, Destination::Home.label()),
    (Chord::Library, Destination::Library.label()),
    (Chord::Search, "Focus Search"),
    (Chord::Account, Destination::Account.label()),
    (Chord::Palette, SEARCH_ITEM),
    (Chord::Back, "Back"),
    (Chord::Forward, "Forward"),
];

/// Key context of the signed-in frame.
const FRAME_CONTEXT: &str = "PhotonFrame";

/// Key context of a form (the add-server and sign-in panels).
const FORM_CONTEXT: &str = "PhotonForm";
/// Key context of the dialogs (trust, remove).
const DIALOG_CONTEXT: &str = "PhotonDialog";
/// Key context of a text field inside the frame (the library's search): its arrows move the
/// caret, not focus.
const TEXT_CONTEXT: &str = "PhotonText";
/// Key context of the open ⌘K palette.
const PALETTE_CONTEXT: &str = "PhotonPalette";
/// Where Left and Right move focus in the frame: outside its text fields.
const ACROSS_CONTEXT: &str = "PhotonFrame && !PhotonText && !PhotonPalette";
/// Key context of Couch mode's on-screen keyboard (modal over any screen).
const KEYBOARD_CONTEXT: &str = "PhotonKeyboard";
/// The Edit menu's bindings' context: no element carries it (`bind_keys`).
const EDIT_MENU_CONTEXT: &str = "PhotonEditMenu";

/// The Edit menu (macOS standard, between File and View): (item, the chord it sends to the
/// focused text field, the OS action that names it to AppKit).
pub const EDIT_ITEMS: &[(&str, Chord, gpui::OsAction)] = &[
    ("Undo", Chord::Undo, gpui::OsAction::Undo),
    ("Cut", Chord::Cut, gpui::OsAction::Cut),
    ("Copy", Chord::Copy, gpui::OsAction::Copy),
    ("Paste", Chord::Paste, gpui::OsAction::Paste),
    ("Select All", Chord::SelectAll, gpui::OsAction::SelectAll),
];

/// Key context of the launch loader and its failure card.
const LOADER_CONTEXT: &str = "PhotonLoader";

/// Where a key goes on `screen` when nothing has the focus.
pub(crate) struct Keys {
    /// The control that takes the focus for it.
    pub control: SharedString,
    /// The key contexts that control is in, outermost first.
    contexts: &'static [&'static str],
    /// Tab goes to that control.
    pub tab: bool,
}

impl Keys {
    /// None on a form, whose controls have the window's tab order.
    pub(crate) fn of(screen: &Screen) -> Option<Self> {
        use crate::model::hud::{HudTab, Level};
        let on = |control: &str, contexts: &'static [&'static str], tab: bool| {
            Some(Keys {
                control: SharedString::from(control.to_owned()),
                contexts,
                tab,
            })
        };
        // Not the session's chords, which have nothing to do there.
        const LOADER: &[&str] = &[LOADER_CONTEXT];
        match screen {
            Screen::Frame(frame) => on(
                elements::nav_item(frame.route.destination()),
                &[FRAME_CONTEXT],
                true,
            ),
            Screen::Session(session) => match (&session.failure, &session.loader, &session.hud) {
                (Some(card), ..) => on(card.actions()[0].0, LOADER, true),
                (None, Some(_), _) => on(elements::LOADER_CANCEL, LOADER, true),
                // The menu: its first control, or the open section's. Not drawn during a swap.
                (None, None, Some(hud))
                    if hud.swap.is_none() && matches!(hud.level, Level::Bar | Level::Shelf) =>
                {
                    on(
                        &elements::hud_tab(hud.tab.unwrap_or(HudTab::Games)),
                        &[SESSION_CONTEXT, HUD_CONTEXT],
                        true,
                    )
                }
                // The picture, which holds the session's chords.
                (None, None, _) => on(elements::SESSION_VIDEO, &[SESSION_CONTEXT], false),
            },
            Screen::Servers(_) | Screen::AddServer(_) | Screen::SignIn(_) => None,
        }
    }

    /// The control that takes the focus on a session's frame which draws nothing the focus is on
    /// (`view::ring`). With the menu open, its control; at rest the picture ([`Keys::of`]).
    ///
    /// Never the bar's Menu button, though a menu that a person closes rests the focus there
    /// (`hud::rest_focus`). A focus that was lost is given to nothing that Tab, Space or Return
    /// act from: End session is one step from Menu, and a session whose menu nobody opened is not
    /// ended by two keys that were meant for the game. From the picture those keys do nothing,
    /// and the session's shortcuts work.
    ///
    /// None under a loader or a card, whose Cancel and whose first action a lost focus does not
    /// choose; none under the on-screen keyboard; none while the game has the input, where no key
    /// is the UI's; and none while a game switch shows its scene, which hides the bar. While the
    /// game has the input the model has asked the focus onto the picture itself
    /// (`AppModel::follow_capture`). The menu that a switch closes rests the focus as every
    /// closing menu does (the picture once the game has had the input, else the Menu button),
    /// and it is found there when the bar is drawn again; the session keeps its id, so core does
    /// not take the input for it by itself.
    pub(crate) fn place(screen: &Screen, keyboard: bool) -> Option<SharedString> {
        let Screen::Session(session) = screen else {
            return None;
        };
        let covered = session.loader.is_some() || session.failure.is_some();
        let switching = session.hud.as_ref().is_some_and(|hud| hud.swap.is_some());
        if covered || session.captured || switching || keyboard {
            return None;
        }
        Keys::of(screen).map(|keys| keys.control)
    }

    /// Whether `keystroke` is bound there. A binding with no context (Quit, Couch mode) works whatever
    /// has the focus, and is not counted.
    pub(crate) fn bind(&self, keystroke: &gpui::Keystroke, cx: &App) -> bool {
        let contexts: Vec<_> = self
            .contexts
            .iter()
            .map(|name| {
                let mut context = gpui::KeyContext::default();
                context.add(*name);
                context
            })
            .collect();
        let keymap = cx.key_bindings();
        let (bindings, _) = keymap
            .borrow()
            .bindings_for_input(std::slice::from_ref(keystroke), &contexts);
        bindings.iter().any(|binding| binding.predicate().is_some())
    }
}

/// The actions that turn something on and off: a repeat of their key would undo what the press did.
/// A bound action is in this list or in the one of the test
/// `every_shortcut_says_whether_it_repeats`.
fn toggles() -> [Box<dyn gpui::Action>; 7] {
    [
        Box::new(HudSummon),
        Box::new(HudCapture),
        Box::new(HudStats),
        Box::new(ToggleMicrophone),
        Box::new(ToggleFullscreen),
        Box::new(ToggleCouch),
        Box::new(TogglePalette),
    ]
}

/// Whether `keystroke` runs an action in `contexts` that acts once for one press, however long the
/// key is held ([`toggles`]). Every other key repeats: the arrows, a text field's keys.
pub(crate) fn acts_once(
    keystroke: &gpui::Keystroke,
    contexts: &[gpui::KeyContext],
    cx: &App,
) -> bool {
    let keymap = cx.key_bindings();
    let (bindings, _) = keymap
        .borrow()
        .bindings_for_input(std::slice::from_ref(keystroke), contexts);
    bindings.iter().any(|binding| {
        toggles()
            .iter()
            .any(|action| binding.action().partial_eq(action.as_ref()))
    })
}

/// Register the app's key bindings for this platform ([`key_bindings`]). Call once at start-up.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(key_bindings(Os::current()));
}

/// One binding, when `keys` is bound on the platform (`keys::keystroke`).
fn bound<A: gpui::Action>(
    keys: Option<String>,
    action: A,
    context: Option<&str>,
) -> Option<KeyBinding> {
    keys.map(|keys| KeyBinding::new(&keys, action, context))
}

/// The app's key bindings on `os`, in order: the chords written once against the primary
/// modifier and mapped by the platform layer (`platform::keys`), the controls' own keys as they
/// are everywhere. A chord a platform does not bind (the Mac's Hide off the Mac) is left out.
///
/// Return and Escape are bindings in a context rather than key listeners, for reasons found in
/// the kit's source and checked with `tests/keyboard.rs`:
///
/// - Return: the kit's `Input` consumes it (commit, then blur) and reports only "value
///   committed" (`on_change`), which `input.rs` also raises from focus-out and click-away, so a
///   form cannot tell Return from leaving the field. The kit's `Button` carries the
///   `ToolkitButton` context so a host can keep Return for the button's own activation; the
///   binding excludes it.
/// - Escape: the kit's `Dialog` dismisses on Escape only while the dialog container itself is
///   focused (`dialog.rs` gates on `handle.is_focused`), not when focus is on its buttons. The
///   binding makes Escape work from anywhere inside the dialog.
/// - Cmd-Q: gpui installs no application menu and no quit binding of its own, so without this the
///   standard shortcut does nothing. Global (no context), so it works from any field; the handler
///   and the menu item that shows the shortcut are the app's (`main.rs`).
pub fn key_bindings(os: Os) -> Vec<KeyBinding> {
    let chord = |chord: Chord| keys::keystroke(chord, os);
    let key = |keys: &str| Some(keys.to_owned());
    [
        bound(key("enter"), Submit, Some("PhotonForm && !ToolkitButton")),
        // Escape backs out of a form as a controller's B does (the dialogs have their own).
        bound(key("escape"), Cancel, Some("PhotonForm")),
        bound(key("escape"), Cancel, Some("PhotonDialog")),
        bound(chord(Chord::Quit), Quit, None),
        // The app and its window (U11): every one has its menu bar item (`menus`).
        bound(chord(Chord::Hide), Hide, None),
        bound(chord(Chord::HideOthers), HideOthers, None),
        bound(chord(Chord::Minimize), Minimize, None),
        // The Edit menu's keys, for the menu to show (`EDIT_ITEMS`). Their context is never on
        // screen, so the key itself still goes to the focused text field, which edits; the
        // menu item, chosen with the pointer, sends the same key there.
        bound(chord(Chord::Undo), EditUndo, Some(EDIT_MENU_CONTEXT)),
        bound(chord(Chord::Cut), EditCut, Some(EDIT_MENU_CONTEXT)),
        bound(chord(Chord::Copy), EditCopy, Some(EDIT_MENU_CONTEXT)),
        bound(chord(Chord::Paste), EditPaste, Some(EDIT_MENU_CONTEXT)),
        bound(
            chord(Chord::SelectAll),
            EditSelectAll,
            Some(EDIT_MENU_CONTEXT),
        ),
        // The frame: one shortcut per nav item in the bar's order, back and forward as a Mac
        // browser has them, Escape as back (the frame has no dialog of its own to close), ⌘K
        // kept for search, and arrows for spatial focus (`model::spatial`).
        bound(chord(Chord::Home), GoHome, Some(FRAME_CONTEXT)),
        bound(chord(Chord::Library), GoLibrary, Some(FRAME_CONTEXT)),
        bound(chord(Chord::Search), GoSearch, Some(FRAME_CONTEXT)),
        bound(chord(Chord::Account), GoAccount, Some(FRAME_CONTEXT)),
        bound(chord(Chord::Palette), TogglePalette, Some(FRAME_CONTEXT)),
        bound(chord(Chord::Back), GoBack, Some(FRAME_CONTEXT)),
        bound(key("escape"), GoBack, Some(FRAME_CONTEXT)),
        bound(chord(Chord::Forward), GoForward, Some(FRAME_CONTEXT)),
        bound(chord(Chord::Settings), OpenSettings, Some(FRAME_CONTEXT)),
        bound(chord(Chord::FindGames), FindGames, Some(FRAME_CONTEXT)),
        bound(key("up"), FocusUp, Some(FRAME_CONTEXT)),
        bound(key("down"), FocusDown, Some(FRAME_CONTEXT)),
        // Not in a text field, where they move the caret: the search page's and Account's have
        // `PhotonText`, and in the palette only its field takes focus.
        bound(key("left"), FocusLeft, Some(ACROSS_CONTEXT)),
        bound(key("right"), FocusRight, Some(ACROSS_CONTEXT)),
        // A text field: Escape clears it (rather than going back); a dialog's, once empty, passes
        // it on to the frame's back (`kit::Field::escape_leaves_when_empty`).
        bound(key("escape"), ClearSearch, Some(TEXT_CONTEXT)),
        // The palette, over the frame: its own arrows, Return, Escape and ⌘K.
        bound(key("up"), PaletteUp, Some(PALETTE_CONTEXT)),
        bound(key("down"), PaletteDown, Some(PALETTE_CONTEXT)),
        bound(key("enter"), PaletteRun, Some(PALETTE_CONTEXT)),
        bound(
            chord(Chord::PalettePlay),
            PalettePlay,
            Some(PALETTE_CONTEXT),
        ),
        bound(key("escape"), PaletteClose, Some(PALETTE_CONTEXT)),
        bound(chord(Chord::Palette), TogglePalette, Some(PALETTE_CONTEXT)),
        // Tab stays in the palette (it is modal): it walks the rows, as the arrows do.
        bound(key("tab"), PaletteDown, Some(PALETTE_CONTEXT)),
        bound(key("shift-tab"), PaletteUp, Some(PALETTE_CONTEXT)),
        // The loader: Escape cancels the launch (or leaves the failure card), the arrows walk
        // its buttons.
        bound(key("escape"), Cancel, Some(LOADER_CONTEXT)),
        bound(key("up"), FocusUp, Some(LOADER_CONTEXT)),
        bound(key("down"), FocusDown, Some(LOADER_CONTEXT)),
        bound(key("left"), FocusLeft, Some(LOADER_CONTEXT)),
        bound(key("right"), FocusRight, Some(LOADER_CONTEXT)),
        // The session (U8). The chords are the UI's only while input is released: captured,
        // the event monitor routes them to core's router first (`macos_input.rs`).
        bound(chord(Chord::HudSummon), HudSummon, Some(SESSION_CONTEXT)),
        bound(chord(Chord::Release), HudCapture, Some(SESSION_CONTEXT)),
        bound(chord(Chord::Stats), HudStats, Some(SESSION_CONTEXT)),
        bound(chord(Chord::Fullscreen), ToggleFullscreen, None),
    ]
    .into_iter()
    // The remote's Menu and Play/Pause (and a tablet keyboard's Escape) summon the HUD and close
    // it: in the session, and in the summoned HUD for Play/Pause (its Escape is its own Cancel,
    // bound below, which closes the shelf before the bar).
    .chain(keys::session_menu_keys(os).iter().flat_map(|key| {
        [
            bound(Some((*key).to_owned()), HudSummon, Some(SESSION_CONTEXT)),
            (*key != "escape").then(|| KeyBinding::new(key, HudSummon, Some(HUD_CONTEXT))),
        ]
    }))
    .chain([
        // Couch mode, from any screen (`model::couch::SHORTCUT`; a test holds the two equal).
        bound(chord(Chord::Couch), ToggleCouch, None),
        // Couch mode's on-screen keyboard, over any screen: its cursor, its key, closing it.
        bound(key("up"), KeyboardUp, Some(KEYBOARD_CONTEXT)),
        bound(key("down"), KeyboardDown, Some(KEYBOARD_CONTEXT)),
        bound(key("left"), KeyboardLeft, Some(KEYBOARD_CONTEXT)),
        bound(key("right"), KeyboardRight, Some(KEYBOARD_CONTEXT)),
        bound(key("enter"), KeyboardPress, Some(KEYBOARD_CONTEXT)),
        bound(key("escape"), KeyboardClose, Some(KEYBOARD_CONTEXT)),
        bound(key("backspace"), KeyboardDelete, Some(KEYBOARD_CONTEXT)),
        bound(key("tab"), KeyboardDone, Some(KEYBOARD_CONTEXT)),
        // The summoned HUD: Escape closes the shelf, then the bar (never the session); the
        // arrows walk its controls.
        bound(key("escape"), Cancel, Some(HUD_CONTEXT)),
        bound(key("up"), FocusUp, Some(HUD_CONTEXT)),
        bound(key("down"), FocusDown, Some(HUD_CONTEXT)),
        bound(key("left"), FocusLeft, Some(HUD_CONTEXT)),
        bound(key("right"), FocusRight, Some(HUD_CONTEXT)),
    ])
    .flatten()
    .collect()
}

/// What the menu bar needs to know of the screen: whether a session is on screen, whether the
/// signed-in frame is, and what its history holds. The Go items follow it (enabled in the frame,
/// Back and Forward only with somewhere to go), as the Stream items follow the session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuState {
    /// What the device is called, for the items that name it (`Form::noun`).
    pub form: crate::device::Form,
    pub in_session: bool,
    /// The session screen is up (playing, the loader, or a failure card): the frame is not.
    pub session_screen: bool,
    pub in_frame: bool,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// The page offers Continue playing (U9): the control Stream > Continue Playing presses.
    pub continue_with: Option<&'static str>,
    /// Account > Stream quality's "Launch in full screen" (View's checked item, U11).
    pub launch_fullscreen: bool,
    /// Couch mode is on (View > Couch Mode's check).
    pub couch: bool,
    /// The ⌘K palette is open: Go > Play Selected Game (⌘Return) presses.
    pub palette: bool,
    /// The session's microphone (U12): Stream > Microphone's name and whether it presses.
    pub mic: Option<crate::model::audio::MicState>,
}

impl MenuState {
    /// Nothing on screen: no session, no frame, nothing to go back to.
    pub fn blank(form: crate::device::Form) -> Self {
        MenuState {
            form,
            in_session: false,
            session_screen: false,
            in_frame: false,
            can_go_back: false,
            can_go_forward: false,
            continue_with: None,
            launch_fullscreen: false,
            couch: false,
            palette: false,
            mic: None,
        }
    }

    /// What `screen` offers the menus, on a device of `form`.
    pub fn of(screen: &Screen, form: crate::device::Form) -> Self {
        match screen {
            Screen::Frame(frame) => MenuState {
                in_frame: true,
                can_go_back: frame.can_go_back,
                can_go_forward: frame.can_go_forward,
                continue_with: continue_with(frame),
                palette: frame.palette.is_some(),
                ..MenuState::blank(form)
            },
            // A card holds no stream: End Session has nothing to end there.
            Screen::Session(session) => MenuState {
                in_session: session.failure.is_none(),
                session_screen: true,
                mic: session
                    .hud
                    .as_ref()
                    .filter(|_| session.failure.is_none())
                    .map(|hud| hud.mic.state),
                ..MenuState::blank(form)
            },
            _ => MenuState::blank(form),
        }
    }

    /// Why the frame's items (Go, Settings…, Search…) are greyed out: a session holds the window,
    /// or nobody is signed in.
    pub fn frame_reason(&self) -> &'static str {
        if self.session_screen {
            NO_FRAME_IN_SESSION
        } else {
            NO_FRAME_SIGNED_OUT
        }
    }
}

/// The menu bar (design language §4, macOS row: File, View, Go, Stream, Window, Help, with an item
/// for every shortcut; §6: no disabled item without a reason in its state). The Stream menu holds
/// the session's (`STREAM_SHORTCUTS`); outside a session it leads with why its items are greyed
/// out. The Go menu is live only in the signed-in frame (outside it, it leads with why), and its
/// Back and Forward only while the history has one to go to. Settings… and Search… name their
/// reason in the item while the frame is not on screen. `tests` hold the bindings and this table
/// together.
pub fn menus(state: MenuState) -> Vec<gpui::Menu> {
    let in_session = state.in_session;
    use gpui::{Action, Menu, MenuItem};
    let item = |name: &str, action: Box<dyn Action>, disabled: bool| MenuItem::Action {
        name: name.to_owned().into(),
        action,
        os_action: None,
        checked: false,
        disabled,
    };
    let name = |chord: Chord| {
        STREAM_SHORTCUTS
            .iter()
            .find(|(bound, _)| *bound == chord)
            .map_or("", |(_, name)| name)
    };
    let go = |chord: Chord, action: Box<dyn Action>| {
        let name = GO_SHORTCUTS
            .iter()
            .find(|(bound, _)| *bound == chord)
            .map_or("", |(_, name)| name);
        let live = match chord {
            Chord::Back => state.in_frame && state.can_go_back,
            Chord::Forward => state.in_frame && state.can_go_forward,
            _ => state.in_frame,
        };
        item(name, action, !live)
    };
    // Settings… and Search… while the frame is off screen: the reason in the item's own name.
    let frame_item = |label: &str, action: Box<dyn Action>| {
        if state.in_frame {
            item(label, action, false)
        } else {
            let bare = label.trim_end_matches('…');
            item(&format!("{bare} ({})", state.frame_reason()), action, true)
        }
    };
    let off = !in_session;
    let mut stream = Vec::new();
    // Listed only while the page offers it (U9), so it is never a disabled item with no reason.
    if state.continue_with.is_some() {
        stream.push(item(CONTINUE_ITEM, Box::new(ContinuePlaying), false));
        stream.push(MenuItem::separator());
    }
    if off {
        stream.push(item(NO_SESSION_ITEM, Box::new(NoSessionNote), true));
        stream.push(MenuItem::separator());
    }
    stream.extend([
        item(name(Chord::HudSummon), Box::new(HudSummon), off),
        item(name(Chord::Release), Box::new(HudCapture), off),
        item(name(Chord::Stats), Box::new(HudStats), off),
    ]);
    // The microphone (U12): what a press does, or why it cannot, in the item's own name.
    let (mic_name, mic_live) = mic_item(state.mic, state.form);
    stream.push(MenuItem::Action {
        name: mic_name.into(),
        action: Box::new(ToggleMicrophone),
        os_action: None,
        checked: state.mic == Some(crate::model::audio::MicState::On),
        disabled: off || !mic_live,
    });
    stream.extend([
        MenuItem::separator(),
        item("End Session", Box::new(HudEndSession), off),
    ]);
    let mut go_items = Vec::new();
    if !state.in_frame {
        go_items.push(item(
            &format!("{GO_NOTE_LEAD}: {}", state.frame_reason()),
            Box::new(NoFrameNote),
            true,
        ));
        go_items.push(MenuItem::separator());
    }
    // The frame's own actions, already bound (`bind_keys`): the items reuse them, and show the
    // keys the bindings give.
    go_items.extend([
        go(Chord::Home, Box::new(GoHome)),
        go(Chord::Library, Box::new(GoLibrary)),
        go(Chord::Search, Box::new(GoSearch)),
        go(Chord::Account, Box::new(GoAccount)),
        MenuItem::separator(),
        go(Chord::Palette, Box::new(TogglePalette)),
        // ⌘Return in the palette: live only while it is open, and says so when it is not.
        if state.palette {
            item(PALETTE_PLAY_ITEM, Box::new(PalettePlay), false)
        } else {
            item(
                &format!("{PALETTE_PLAY_ITEM} ({PALETTE_PLAY_CLOSED})"),
                Box::new(PalettePlay),
                true,
            )
        },
        item(
            &format!("{} Page", Destination::Search.label()),
            Box::new(GoSearchPage),
            !state.in_frame,
        ),
        MenuItem::separator(),
        go(Chord::Back, Box::new(GoBack)),
        go(Chord::Forward, Box::new(GoForward)),
    ]);
    vec![
        Menu::new("Photon").items([
            frame_item(SETTINGS_ITEM, Box::new(OpenSettings)),
            MenuItem::separator(),
            item("Hide Photon", Box::new(Hide), false),
            item("Hide Others", Box::new(HideOthers), false),
            item("Show All", Box::new(ShowAll), false),
            MenuItem::separator(),
            MenuItem::action("Quit Photon", Quit),
        ]),
        Menu::new("File").items([frame_item(SEARCH_ITEM, Box::new(FindGames))]),
        Menu::new("Edit").items({
            let actions: [Box<dyn Action>; 5] = [
                Box::new(EditUndo),
                Box::new(EditCut),
                Box::new(EditCopy),
                Box::new(EditPaste),
                Box::new(EditSelectAll),
            ];
            let mut items: Vec<MenuItem> = EDIT_ITEMS
                .iter()
                .zip(actions)
                .map(|((name, _, os), action)| MenuItem::Action {
                    name: (*name).into(),
                    action,
                    os_action: Some(*os),
                    checked: false,
                    disabled: false,
                })
                .collect();
            items.insert(1, MenuItem::separator());
            items.insert(5, MenuItem::separator());
            items
        }),
        Menu::new("View").items([
            MenuItem::action(name(Chord::Fullscreen), ToggleFullscreen),
            MenuItem::Action {
                name: LAUNCH_FULLSCREEN_ITEM.into(),
                action: Box::new(ToggleLaunchFullscreen),
                os_action: None,
                checked: state.launch_fullscreen,
                disabled: false,
            },
            MenuItem::separator(),
            // Not under a session or the loader (`AppModel::couch_held`): greyed, with why.
            MenuItem::Action {
                name: if state.session_screen {
                    format!("{} ({NO_FRAME_IN_SESSION})", crate::model::couch::MENU_ITEM).into()
                } else {
                    crate::model::couch::MENU_ITEM.into()
                },
                action: Box::new(ToggleCouch),
                os_action: None,
                checked: state.couch,
                disabled: state.session_screen,
            },
        ]),
        Menu::new("Go").items(go_items),
        Menu::new("Stream").items(stream),
        // AppKit fills the Window menu (`setWindowsMenu`) with the window list after these.
        Menu::new("Window").items([
            item("Minimize", Box::new(Minimize), false),
            item("Zoom", Box::new(Zoom), false),
        ]),
        Menu::new("Help").items([item(SHORTCUTS_ITEM, Box::new(ShowShortcuts), false)]),
    ]
}

/// Stream > Microphone's name for `mic`, and whether it presses (U12). A disabled one names its
/// reason (§6), the device in `form`'s words; outside a session the Stream menu's lead note says
/// why.
pub fn mic_item(
    mic: Option<crate::model::audio::MicState>,
    form: crate::device::Form,
) -> (String, bool) {
    use crate::model::audio::MicState;
    match mic {
        None => ("Microphone (not available now)".to_owned(), false),
        Some(MicState::On) => (MIC_ITEM.to_owned(), true),
        Some(MicState::Off) => (MIC_ITEM.to_owned(), true),
        Some(MicState::Denied) => ("Microphone Blocked: Open System Settings…".to_owned(), true),
        Some(MicState::Asking) => ("Microphone (waiting for permission)".to_owned(), false),
        Some(MicState::Restricted) => (form.words("Microphone (restricted on {this})"), false),
        Some(MicState::NotLaunched) => (
            "Microphone (not available in this session)".to_owned(),
            false,
        ),
        Some(MicState::NoDevice) => ("Microphone (no microphone connected)".to_owned(), false),
    }
}

/// Stream > Microphone, checked while it is on (U12).
/// Ctrl+A selects a field's text where Ctrl is the primary modifier (Linux and Windows), as
/// GTK's and every browser's fields do there, rather than the kit's default (Emacs: line start).
/// A password manager or a person clearing a field with Ctrl+A then Backspace needs it.
pub(crate) const CTRL_SELECTS_ALL: bool = !Os::current().is_apple();

/// The app's name, as its window titles begin.
pub const APP_NAME: &str = "Photon";
/// The server list's title and heading.
pub const SERVERS_TITLE: &str = "Servers";
/// The add-server screen's title, and the server list's button to it.
pub const ADD_SERVER_TITLE: &str = "Add a server";
/// The sign-in screen's title and heading.
pub const SIGN_IN_TITLE: &str = "Sign in";
/// A game page's title (the game's name changes; the title does not).
pub const GAME_TITLE: &str = "Game";
/// The session's title.
pub const SESSION_TITLE: &str = "Playing";

pub const MIC_ITEM: &str = "Microphone";

/// Photon > Settings… (⌘,): the frame's Account.
pub const SETTINGS_ITEM: &str = "Settings…";
/// File > Search… (⌘F): the strip's search field.
pub const SEARCH_ITEM: &str = "Search…";
/// View's checked item: Account > Stream quality's "Launch in full screen".
pub const LAUNCH_FULLSCREEN_ITEM: &str = "Launch Games in Full Screen";
/// Go > Play Selected Game: the palette's ⌘Return.
pub const PALETTE_PLAY_ITEM: &str = "Play Selected Game";
/// Why Go > Play Selected Game is greyed out.
pub const PALETTE_PLAY_CLOSED: &str = "in the palette";
/// Help > Keyboard Shortcuts: the sheet of every shortcut ([`SHORTCUT_SHEET`]).
pub const SHORTCUTS_ITEM: &str = "Keyboard Shortcuts";
/// The Go menu's note outside the frame: its lead, then the reason.
pub const GO_NOTE_LEAD: &str = "Unavailable";
/// Why the frame's items are greyed out on the session screen.
pub const NO_FRAME_IN_SESSION: &str = "not during a session";
/// Why the frame's items are greyed out before a sign-in.
pub const NO_FRAME_SIGNED_OUT: &str = "sign in first";

/// Help > Keyboard Shortcuts: every chord the app binds on `os`, as the menus show it (keys,
/// what it does). A row whose chords `os` does not bind is left out. `tests` hold it against the
/// bindings.
pub fn shortcut_sheet_rows(os: Os, home_couch: bool) -> Vec<(String, &'static str)> {
    use Chord::*;
    let rows: [(&[Chord], &'static str); 15] = [
        (
            &[Home, Library, Search, Account],
            "Home, Library, Search, Account",
        ),
        (&[Palette], "Open or close the palette (games and pages)"),
        (&[PalettePlay], "In the palette: play the selected game"),
        (&[FindGames], Destination::Search.label()),
        (&[Back, Forward], "Back, Forward"),
        (&[Settings], "Settings (Account)"),
        (&[Fullscreen], "Enter or leave full screen"),
        (
            &[Couch],
            if home_couch {
                "Couch mode: the TV layout for a controller (also a controller's Home)"
            } else {
                "Couch mode: the TV layout for a controller"
            },
        ),
        (&[HudSummon], "In a session: the session menu (HUD)"),
        (
            &[Release],
            "In a session: capture or release mouse and keyboard",
        ),
        (&[Stats], "In a session, released: stats"),
        (
            &[Undo, Cut, Copy, Paste, SelectAll],
            "In a text field: undo, cut, copy, paste, select all",
        ),
        (&[Minimize], "Minimize"),
        (&[Hide, HideOthers], "Hide Photon, hide others"),
        (&[Quit], "Quit (ends the session first)"),
    ];
    rows.into_iter()
        .filter_map(|(chords, does)| {
            let shown: Vec<String> = chords
                .iter()
                .filter_map(|chord| keys::label(*chord, os))
                .collect();
            (!shown.is_empty()).then(|| (shown.join(" "), does))
        })
        .collect()
}

/// [`shortcut_sheet_rows`] for this platform as the sheet's text, one shortcut a line.
/// `home_couch`: a controller's Home turns Couch mode on (`GameInput::home_enters_couch`).
pub fn shortcut_sheet(home_couch: bool) -> String {
    shortcut_sheet_for(Os::current(), home_couch)
}

/// [`shortcut_sheet_rows`] for `os` as the sheet's text.
pub fn shortcut_sheet_for(os: Os, home_couch: bool) -> String {
    shortcut_sheet_rows(os, home_couch)
        .iter()
        .map(|(keys, does)| format!("{keys}  {does}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The control that continues a live session on the frame's page (Home's stage, or the game
/// page's Play), while it offers one (U9).
pub fn continue_with(frame: &Frame) -> Option<&'static str> {
    match &frame.page {
        Page::Home(Home {
            hero: HeroPanel::Featured(featured),
            can_launch: true,
            ..
        }) if featured.resume => Some(crate::elements::HOME_HERO_LAUNCH),
        Page::Game(game)
            if game.play_enabled
                && game.play_label == crate::model::lifecycle::CONTINUE_PLAYING =>
        {
            Some(crate::elements::GAME_LAUNCH)
        }
        _ => None,
    }
}

/// Stream > Continue Playing: the page's Continue playing (a live session, U9).
pub const CONTINUE_ITEM: &str = "Continue Playing";

/// The Stream menu's first item outside a session: why the rest are greyed out.
pub const NO_SESSION_ITEM: &str = "No session: play a game to use these";

/// The frame's keyboard map on `os`, for the README and the shortcut hints: (keys, what they do).
pub fn frame_keys(os: Os) -> Vec<(String, &'static str)> {
    let shown = |chord: Chord| keys::label(chord, os).unwrap_or_default();
    vec![
        (shown(Chord::Home), Destination::Home.label()),
        (shown(Chord::Library), Destination::Library.label()),
        (
            shown(Chord::Search),
            "Search: focus the strip's search field (opens the palette)",
        ),
        (shown(Chord::Account), Destination::Account.label()),
        (
            shown(Chord::Palette),
            "Open or close the palette (games and pages)",
        ),
        (format!("{} or Esc", shown(Chord::Back)), "Back"),
        (shown(Chord::Forward), "Forward"),
        ("Arrows".to_owned(), "Move focus (bar and page)"),
        ("Return or Space".to_owned(), "Press the focused control"),
        ("Tab / Shift-Tab".to_owned(), "Next / previous control"),
    ]
}

// --- what is drawn ---------------------------------------------------------------------------

/// One per frame, built and dropped by the view: the frame's variant is the large one (the
/// library's grid and controls) and boxing it would only move the same bytes to the heap.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Screen {
    Servers(Servers),
    AddServer(AddServer),
    SignIn(SignIn),
    /// Signed in: the frame (bar and route) around a page.
    Frame(Frame),
    Session(Session),
}

impl Screen {
    /// The session screen leaves its video region unpainted so the layer below shows through.
    pub fn is_session(&self) -> bool {
        matches!(self, Screen::Session(_))
    }

    /// Whether this is one of the setup forms: sign-in, a server's address and what follows it,
    /// the saved servers.
    pub fn is_setup(&self) -> bool {
        setup_view::form(self).is_some()
    }

    /// What is on screen, as the automation driver names it (`state`'s `screen.kind`, the
    /// `screen` event, `wait_for {"screen"}`): `servers`, `add-server`, `sign-in`, `session`, and
    /// inside the frame its route (`home`, `library`, `search`, `account`, `game`).
    pub fn kind(&self) -> &'static str {
        match self {
            Screen::Servers(_) => "servers",
            Screen::AddServer(_) => "add-server",
            Screen::SignIn(_) => "sign-in",
            Screen::Frame(frame) => frame.route.name(),
            Screen::Session(_) => "session",
        }
    }

    /// What a person calls this screen outside the window: the window's title (`window_title`),
    /// which a password manager's auto-type matches the window by (KeePassXC's "Photon — Sign
    /// in"). Stable while the screen is: a game page and a session do not carry the game's name.
    /// The headings of the sign-in and server screens are these words.
    pub fn title(&self) -> &'static str {
        match self {
            Screen::Servers(_) => SERVERS_TITLE,
            Screen::AddServer(_) => ADD_SERVER_TITLE,
            Screen::SignIn(_) => SIGN_IN_TITLE,
            Screen::Frame(frame) => match frame.route {
                Route::Game(_) => GAME_TITLE,
                route => route.destination().label(),
            },
            Screen::Session(_) => SESSION_TITLE,
        }
    }

    /// The window's title on this screen: "Photon — Sign in".
    pub fn window_title(&self) -> String {
        format!("{APP_NAME} — {}", self.title())
    }

    /// The library page's subject (design language §3.1): the tile with focus (`focused`, an
    /// element id), else the first tile with art. Its accent is the page's beam and glow, so the
    /// ring is the art's colour on the library as on Home, and the brand violet only when no
    /// tile has art.
    pub fn library_subject(&self, focused: Option<&str>) -> Option<&AppRow> {
        use crate::elements::Target;
        let library = self.library()?;
        let id = focused
            .and_then(Target::parse)
            .and_then(|target| match target {
                Target::Open(id) | Target::Launch(id) | Target::Favourite(id) => Some(id),
                _ => None,
            });
        id.and_then(|id| library.items.iter().find(|item| item.id == id))
            .filter(|item| item.art.is_some())
            .or_else(|| library.items.iter().find(|item| item.art.is_some()))
    }

    /// The library's grid, when it is on screen (the library or the search page).
    pub fn library(&self) -> Option<&Library> {
        self.library_arc().map(Arc::as_ref)
    }

    /// The shared library page handle, when it is on screen (used for O(1) cache keys).
    pub fn library_arc(&self) -> Option<&Arc<Library>> {
        match self {
            Screen::Frame(Frame {
                page: Page::Library(library) | Page::Search(library),
                ..
            }) => Some(library),
            _ => None,
        }
    }
}

/// `{"kind", "props"}`: the kind as [`Screen::kind`] names it, and the screen's props. A frame's
/// props are its page's with the frame's own beside them (`route`, `can_go_back`,
/// `can_go_forward`, `account`, `server`, `problem`, `not_remembered`), so the library's rows stay
/// at `props.items` as they were before the frame existed.
#[cfg(feature = "automation")]
impl serde::Serialize for Screen {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{Error as _, SerializeStruct as _};
        let props = match self {
            Screen::Servers(props) => serde_json::to_value(props),
            Screen::AddServer(props) => serde_json::to_value(props),
            Screen::SignIn(props) => serde_json::to_value(props),
            Screen::Session(props) => serde_json::to_value(props),
            Screen::Frame(frame) => frame.props(),
        }
        .map_err(S::Error::custom)?;
        let mut screen = serializer.serialize_struct("Screen", 2)?;
        screen.serialize_field("kind", self.kind())?;
        screen.serialize_field("props", &props)?;
        screen.end()
    }
}

/// The signed-in frame: the bar (back, the nav items, who is signed in where, Change server,
/// Sign out), the notices that hold on every route, and the route's page.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub route: Route,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    pub account: String,
    pub server: String,
    /// The player's problem (a launch refused, the library failing), above the page.
    pub problem: Option<String>,
    /// This sign-in is not being kept (it was made without a device key). Shown in a closeable
    /// alert (`warning`) above the page, for that sign-in only: a new server, or a new sign-in,
    /// clears it.
    pub not_remembered: Option<String>,
    pub page: Page,
    /// The ⌘K palette, while it is open.
    pub palette: Option<Palette>,
    /// A refused launch, said as the web client's toast does, until it is dismissed or resolved.
    pub toast: Option<ToastPanel>,
    /// The account menu (the strip's avatar): Change server and Sign out, while it is open.
    pub account_menu: bool,
    /// A session ended here: what was played, until it is dismissed (U9, `model::lifecycle`).
    pub summary: Option<crate::model::lifecycle::EndSummary>,
    /// Couch mode's "Leave Couch mode?" over Home, opened by Back at Home's root
    /// (`model::couch`). Modal while it is open: only its two buttons.
    pub couch_leave: bool,
}

impl Frame {
    /// The page's heading, drawn above it: Search and Account. Home and a game page draw their
    /// own stage; the Library none (owner review 2026-11-26: "the Library heading seems
    /// redundant when the menu shows that"), its name kept as its region's accessible label.
    pub fn heading(&self) -> Option<&'static str> {
        match &self.page {
            // A section's card alone on a compact width leads with its own way back, named
            // "Account": no heading above it to say it twice.
            Page::Account(account)
                if account.layout == crate::model::account::AccountLayout::Card =>
            {
                None
            }
            Page::Search(_) | Page::Account(_) => Some(self.route.destination().label()),
            Page::Home(_) | Page::Game(_) | Page::Library(_) => None,
        }
    }

    /// Whether the strip draws Back: on a game page with somewhere to go back to, as the web
    /// client draws it there only (council round 2). A top-level destination (Home, the library,
    /// Search, Account) is reached from the strip, and ⌘[ still goes back from it.
    pub fn shows_back(&self) -> bool {
        self.can_go_back && matches!(self.route, Route::Game(_))
    }
}

#[cfg(feature = "automation")]
impl Frame {
    fn props(&self) -> serde_json::Result<serde_json::Value> {
        let mut props = match &self.page {
            Page::Home(page) => serde_json::to_value(page)?,
            Page::Library(page) => serde_json::to_value(page.as_ref())?,
            Page::Game(page) => serde_json::to_value(page)?,
            Page::Search(page) => serde_json::to_value(page.as_ref())?,
            Page::Account(page) => serde_json::to_value(page)?,
        };
        if let serde_json::Value::Object(map) = &mut props {
            let frame = serde_json::json!({
                "route": self.route.name(),
                "can_go_back": self.can_go_back,
                "can_go_forward": self.can_go_forward,
                "account": self.account,
                "server": self.server,
                "problem": self.problem,
                "not_remembered": self.not_remembered,
                "palette": self.palette,
                "toast": self.toast,
                "account_menu": self.account_menu,
                "summary": self.summary,
                "couch_leave": self.couch_leave,
                "heading": self.heading(),
            });
            if let serde_json::Value::Object(frame) = frame {
                map.extend(frame);
            }
        }
        Ok(props)
    }
}

/// What the frame's route shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Page {
    /// A placeholder until U3 (hero, highlights, Jump back in, Favourites).
    Home(Home),
    Library(Arc<Library>),
    /// The library's grid ranked by the search field (U4).
    Search(Arc<Library>),
    /// The account pages (U10, `model::account`).
    Account(crate::model::account::Account),
    /// One app's page (U5).
    Game(Game),
}

/// Home (U3): the hero, then the rails (Highlights, Jump back in, Favourites), and the way to the
/// library. Every rule behind it is the model's (`model::home`); this is what it decided.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Home {
    /// The catalogue failed or is empty: said instead of the hero and the rails.
    pub status: Option<String>,
    /// The status offers Retry (`home.retry`): the catalogue failed.
    pub retry: bool,
    pub hero: HeroPanel,
    pub rails: Vec<Rail>,
    /// Whether this build can start a session (no Play without it; `cannot_play` says why).
    pub can_launch: bool,
    pub cannot_play: Option<String>,
    /// A favourite the server did not take.
    pub notice: Option<String>,
    /// How many apps the library has (`None` while it loads).
    pub apps: Option<usize>,
    /// Every section has its answer (nothing is a skeleton): the driver's `home_visible`.
    pub settled: bool,
}

impl Home {
    /// The page ends with "Browse the library" (`home.open-library`): once the catalogue has
    /// titles.
    pub fn has_foot(&self) -> bool {
        self.status.is_none() && self.apps.is_some_and(|apps| apps > 0)
    }
}

/// Home's hero band.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(
    feature = "automation",
    serde(tag = "kind", content = "props", rename_all = "snake_case")
)]
pub enum HeroPanel {
    /// No hero (the catalogue failed or is empty).
    #[default]
    None,
    /// The catalogue or the highlights are on their way: a skeleton.
    Loading,
    /// No highlight to feature: the web client's "Game on".
    Welcome,
    /// The server's first highlight, drawn large.
    Featured(Featured),
}

/// The featured title: its hero art, its logo or else its name, why it is here, and Play.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Featured {
    pub app_id: Uuid,
    pub name: String,
    /// The server's reason, verbatim.
    pub reason: String,
    pub kicker: crate::model::home::Kicker,
    pub action: String,
    /// The wide hero crop, else the cover (core's `hero_art`); `None` draws the gradient.
    #[cfg_attr(feature = "automation", serde(skip))]
    pub art: Option<quasar_client_core::artwork::ArtAsset>,
    /// The logo, drawn instead of the name when present.
    #[cfg_attr(feature = "automation", serde(skip))]
    pub logo: Option<quasar_client_core::artwork::ArtAsset>,
    /// A live session: Play reads Continue playing (U9).
    pub resume: bool,
    /// The live session it resumes, when it is one.
    pub session_id: Option<Uuid>,
}

/// Which of Home's rails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum RailKind {
    Highlights,
    /// Jump back in.
    Recent,
    Favourites,
    /// A game page's "More like this".
    Related,
}

/// One of Home's horizontal rails.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Rail {
    /// Stable identifier of this rail within its page: `kind.id_part()` for built-in rails
    /// (`"highlights"`, `"recent"`, `"favourites"`, `"related"`), or the sanitised, unique
    /// server section `id` for server-owned Home layouts (amendment 101).
    pub id: String,
    pub kind: RailKind,
    pub title: String,
    /// Shown beside the title (Favourites).
    pub count: Option<usize>,
    /// Its data is on its way: skeleton tiles.
    pub loading: bool,
    pub tiles: Vec<HomeTile>,
}

/// A rail's tile: the 2:3 art, then its lines.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct HomeTile {
    pub app_id: Uuid,
    pub name: String,
    #[cfg_attr(feature = "automation", serde(skip))]
    pub art: Option<quasar_client_core::artwork::ArtAsset>,
    /// A highlight's kicker.
    pub kicker: Option<crate::model::home::Kicker>,
    /// A highlight's action; Jump back in's when and how long.
    pub lines: Vec<String>,
    /// A live highlight's session (the tile goes back to it).
    pub session_id: Option<Uuid>,
}

/// A game page (U5): the hero (art, logo or name, the facts line, Play and the heart, the stream
/// settings line with Change, the history line), then Your history, About and More like this.
/// Every rule behind it is the model's (`model::game`); this is what it decided.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Game {
    pub app_id: Uuid,
    /// The app's name (or what stands for the page while it cannot show the app).
    pub name: String,
    pub status: GameStatus,
    /// The wide hero crop, else the cover (core's `hero_art`); `None` draws the gradient.
    #[cfg_attr(feature = "automation", serde(skip))]
    pub art: Option<quasar_client_core::artwork::ArtAsset>,
    /// The logo, drawn instead of the name when present.
    #[cfg_attr(feature = "automation", serde(skip))]
    pub logo: Option<quasar_client_core::artwork::ArtAsset>,
    /// "Racing, Sports · Gravel Works · 2023" (the first two genres, the developer, the year).
    pub meta: Option<String>,
    /// "Last played yesterday · 11 h", for a title played before.
    pub history_line: Option<String>,
    /// The heart, as the person sees it (an optimistic toggle included).
    pub favourite: bool,
    /// Whether this build can start a session (no Play without it; `cannot_play` says why).
    pub can_launch: bool,
    pub cannot_play: Option<String>,
    /// Play's word: "Play", or "Starting…" while a launch is out (no spinner, §3.2).
    pub play_label: String,
    /// Play takes a press: no launch out, no session on screen, and something can stream.
    pub play_enabled: bool,
    /// A launch is out: Play reads "Starting…" and shows no glyph (§3.2, busy).
    pub play_busy: bool,
    pub settings: crate::model::game::StreamSettings,
    pub history: Option<crate::model::game::HistoryStats>,
    pub about: Option<crate::model::game::About>,
    /// More like this: a rail of the library's games sharing this one's genres.
    pub related: Option<Box<Rail>>,
    /// The launch options panel is open over the page.
    pub options_open: bool,
    /// The launch options panel (U6), while it is open.
    pub options: Option<Box<LaunchPanel>>,
    /// A favourite the server did not take.
    pub notice: Option<String>,
}

/// The launch options panel over a game page (U6, `LaunchOptions.tsx`): the head's spec, the
/// three columns, the verdict, Set as default, Cancel and Play now. Every rule behind it is the
/// model's (`model::launch_options`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct LaunchPanel {
    pub app_name: String,
    /// The draft's resolution, frame rate, bitrate and codec, live as the columns are worked.
    pub spec: crate::model::launch_options::LaunchSpec,
    pub columns: crate::model::launch_options::OptionColumns,
    pub verdict: crate::model::launch_options::Verdict,
    /// "Play now", "Checking…" while a read Play waits on is out, "Starting…".
    pub play_label: String,
    pub play_enabled: bool,
    /// A launch is out, or a read Play waits on: its word is "Starting…" or "Checking…", no glyph.
    pub play_busy: bool,
    /// "Set as default", or "Your default" when the draft is it already.
    pub default_label: String,
    pub default_enabled: bool,
    /// Under Set as default when a codec is chosen: the default keeps only the profile.
    pub default_hint: Option<String>,
    /// A default the server did not take.
    pub notice: Option<String>,
}

/// What a game page can show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(feature = "automation", serde(rename_all = "snake_case"))]
pub enum GameStatus {
    /// The app and its page.
    Ready,
    /// The library is on its way.
    Loading,
    /// The library did not load: "Try again" (`game.retry`).
    Failed,
    /// The library has loaded and this app is not in it: "Back to library" (`game.missing`).
    Missing,
}

/// The saved servers: open one, remove one (after a confirmation), or add another.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Servers {
    pub rows: Vec<ServerRow>,
    /// The server whose removal is being confirmed: the dialog is open.
    pub confirm_remove: Option<ServerRow>,
    /// Shown above the list (a storage failure).
    pub problem: Option<String>,
    /// Entries set aside because a listed entry has the same address: never opened, offered only
    /// to be removed (with the same confirmation).
    pub set_aside: Vec<ServerRow>,
    /// Why those entries are not in use; shown while there are any.
    pub set_aside_notice: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct ServerRow {
    pub id: Uuid,
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct AddServer {
    /// What is in the address field.
    pub address: String,
    pub step: AddStep,
    /// Servers are saved, so the form offers a way back to them.
    pub has_saved_servers: bool,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
#[cfg_attr(
    feature = "automation",
    serde(tag = "step", content = "props", rename_all = "snake_case")
)]
pub enum AddStep {
    /// The address form; a refusal says its plain sentence (`error`) and keeps the raw socket or
    /// TLS error (`detail`) under a Details disclosure.
    Entry {
        error: Option<String>,
        detail: Option<String>,
        details_open: bool,
    },
    Checking {
        base: String,
        /// A launch asked for from outside waits for this server (`model::outside`).
        held_launch: bool,
    },
    /// Photon was started for a game on a saved server other than the one used last: which of the
    /// two opens is the person's to say (`model::outside`).
    OtherServer {
        name: String,
        /// The server used last, when there is one.
        last: Option<String>,
    },
    /// The certificate review, as a modal dialog over the (inert) entry screen.
    Review(Offer),
    LanWarning {
        input: String,
    },
}

/// A certificate offer, already formatted for people.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Offer {
    pub base_url: String,
    /// Upper-case, colon-separated SHA-256: the form the server logs.
    pub fingerprint: String,
    pub subject: String,
    pub names: Vec<String>,
    /// `YYYY-MM-DD`.
    pub expires: String,
}

/// A password as a screen carries it: wiped when dropped (each render builds a fresh copy for the
/// field, and that copy goes when the frame's props do), and never printed. The kit input keeps
/// its own copy of the text while it shows it; that one this shell cannot wipe.
#[derive(Clone, Default, PartialEq)]
pub struct Masked(zeroize::Zeroizing<String>);

impl Masked {
    pub fn new(text: &str) -> Self {
        Masked(zeroize::Zeroizing::new(text.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The automation driver's `state` (feature `automation`): the length, never the text.
#[cfg(feature = "automation")]
impl serde::Serialize for Masked {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct as _;
        let mut masked = serializer.serialize_struct("Masked", 2)?;
        masked.serialize_field("redacted", &true)?;
        masked.serialize_field("length", &self.0.chars().count())?;
        masked.end()
    }
}

impl std::fmt::Debug for Masked {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Masked(<redacted>)")
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct SignIn {
    pub server: String,
    /// Shown above the fields when set (credentials are refused over plain HTTP).
    pub notice: Option<String>,
    pub email: String,
    pub password: Masked,
    /// "Remember password on this Mac" (the device's own noun, `Ui::form`): off unless the person
    /// ticks it.
    pub remember_password: bool,
    pub signing_in: bool,
    /// What was saved for this server was for a different address, so it was not used: an alert
    /// (`warning`) above the fields, shown once (until the next thing the person does).
    pub saved_elsewhere: bool,
    /// This device's keychain could not provide a device key, so a sign-in now will not be kept:
    /// the closeable "not remembered" alert above the fields.
    pub not_remembered: bool,
    /// Shown below the fields.
    pub problems: Vec<String>,
}

/// The library (and the search page, which is the same grid, ranked): the head (search field,
/// count, kind filter, sorts, genres), the grid of 2:3 tiles grouped as `blocks` says, the A–Z
/// index, and the empty state for what was asked. Every rule behind it is the model's
/// (`model::library`); this is what it decided.
#[derive(Debug, Clone, PartialEq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Library {
    /// Loading, failed or empty catalogue: shown instead of the grid.
    pub status: Option<String>,
    /// Every tile, in drawn order.
    pub items: Vec<AppRow>,
    /// How `items` is grouped: source headings, letter headings, runs of tiles.
    pub blocks: Vec<crate::model::grid::Block>,
    /// Whether this build can start a session (core's `can_start_sessions`). Without it the tiles
    /// have no Play, and `cannot_play` says why, once.
    pub can_launch: bool,
    pub cannot_play: Option<String>,
    /// The search page: the ranked matches, one grid, the field first.
    pub search_page: bool,
    /// What the search field holds.
    pub query: String,
    /// How many apps are shown (`None` while the catalogue is unknown).
    pub count: Option<usize>,
    /// The kind filter's segments (none when one would be noise).
    pub kinds: Vec<Choice>,
    /// The sorts (none when there is nothing to sort).
    pub sorts: Vec<Choice>,
    /// The genre filter: "All genres" and each genre that earns a place (none without any).
    pub genres: Vec<Choice>,
    /// The chosen genre, shown as a chip that clears it.
    pub genre: Option<String>,
    /// The A–Z index (empty when the list is not split into letters).
    pub letters: Vec<LetterChoice>,
    /// Nothing matches what was asked: what to say and how to undo it.
    pub empty: Option<Empty>,
    /// A favourite the server did not take, or another library notice.
    pub notice: Option<String>,
    /// Columns of the grid the focus map was built for (the view's width, `model::grid`).
    pub columns: usize,
    /// How the grid's columns are chosen (`AppModel::grid_fit`): the view lays it out the same.
    pub fit: crate::model::grid::Fit,
    /// Half folded: the grid and the head each in their own pane (`model::library::library_fold`).
    pub fold: crate::model::library::LibraryFold,
}

/// One choice of a segmented control or a chip row: its element id, what it says, and whether it
/// is the one in force.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub selected: bool,
}

/// One letter of the A–Z index: disabled when no section starts with it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct LetterChoice {
    pub letter: char,
    pub present: bool,
}

/// An empty state for a filter, a search or a genre.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Empty {
    pub title: String,
    pub body: String,
    /// The button that undoes the filter (`library.empty.action`), if any.
    pub action: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct AppRow {
    pub id: Uuid,
    pub name: String,
    /// `1920×1080 at 60 fps`.
    pub stream: Option<String>,
    /// The tile's art: the cover, else the hero, when it is local artwork (core's `tile_art`).
    /// `None` draws the gradient placeholder. Not in the driver's `state` (the path is a
    /// capability URL); what each tile shows is, as `art`.
    #[cfg_attr(feature = "automation", serde(skip))]
    pub art: Option<quasar_client_core::artwork::ArtAsset>,
    /// The heart, as the person sees it (an optimistic toggle included).
    pub favourite: bool,
    /// The caption on the art for the sort in force (`Not played yet`, `2 h · yesterday`).
    pub meta: Option<String>,
}

impl AppRow {
    /// A tile with no favourite and no caption.
    pub fn new(id: Uuid, name: impl Into<String>, stream: Option<String>) -> Self {
        AppRow {
            id,
            name: name.into(),
            stream,
            art: None,
            favourite: false,
            meta: None,
        }
    }
}

/// The ⌘K palette over the frame: its field and its result rows (one flat selection across the
/// groups).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Palette {
    pub query: String,
    pub groups: Vec<PaletteGroup>,
    /// The selection's moves by a key or a pad so far: the view scrolls the selected row into
    /// view when it changes.
    pub moves: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct PaletteGroup {
    pub title: String,
    pub items: Vec<PaletteRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct PaletteRow {
    pub label: String,
    /// "via Steam", "Manual", "Desktop": where the game comes from (§3.2 Palette).
    pub source: Option<String>,
    pub meta: Option<String>,
    /// The game a row opens: its 32 × 48 cover is drawn (art when it is loaded, else the
    /// placeholder). Pages and See all results have none.
    pub app_id: Option<Uuid>,
    /// Its cover, as a rail tile's (`artwork::tile_art`).
    #[cfg_attr(feature = "automation", serde(skip))]
    pub art: Option<quasar_client_core::artwork::ArtAsset>,
    pub selected: bool,
}

impl Palette {
    /// Every row, in order (`palette.item.<n>` is the n-th).
    pub fn rows(&self) -> impl Iterator<Item = &PaletteRow> {
        self.groups.iter().flat_map(|group| group.items.iter())
    }
}

#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct Session {
    pub app_id: Uuid,
    pub app_name: String,
    pub phase: String,
    pub detail: Option<String>,
    pub stream: Option<String>,
    pub problem: Option<String>,
    /// Keyboard and mouse go to the game (core's capture state is not `Released`). The overlay
    /// is hidden so it cannot take a click meant for the game, and the release hint shows.
    pub captured: bool,
    /// The app's wide art (else its cover), under the loader's scrim.
    #[cfg_attr(feature = "automation", serde(skip))]
    pub art: Option<quasar_client_core::artwork::ArtAsset>,
    /// The launch loader (U7), from Play until the first frame is revealed.
    pub loader: Option<crate::model::loader::LoaderView>,
    /// The failure card a launch or session that failed holds (no video then).
    pub failure: Option<FailurePanel>,
    /// The in-stream HUD (U8), once the loader has handed off to the stream.
    pub hud: Option<crate::model::hud::HudView>,
    /// Short-lived cues over the picture (the handoff's fade, the release hint).
    pub cues: SessionCues,
    /// The room the picture makes for the HUD (`model::room`).
    pub room: SessionRoom,
    /// Touch as game input (phones and tablets): the on-screen pad and the split layout.
    #[cfg_attr(feature = "automation", serde(skip))]
    pub touch: Option<crate::model::touch::TouchView>,
}

/// The picture makes room for the HUD: this frame's motion, and the picture's size to fit.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct SessionRoom {
    pub frame: crate::model::room::RoomFrame,
    pub stream: Option<(u32, u32)>,
    /// How deep the HUD is drawn at its level and dock (`room::hud_depth`, its share of the
    /// region at most), from the screen-edge side. Token points (`hud_view` draws it at the
    /// layout scale).
    pub hud_depth: f64,
    /// How far in from the docked edge of the region the box the HUD is laid in sits, window
    /// points (`room::HudPlace::edge`: the safe area, a TV's overscan; nothing on the desktop):
    /// the room's depth less this, at the layout scale, is how much of the HUD shows.
    pub hud_edge: f64,
    /// On a screen folded upright, where a top or bottom HUD keeps to one pane
    /// (`touch::hud_pane`): its left (window points, from the left of the box the HUD is laid in)
    /// and its width. `None`: the whole width.
    pub hud_span: Option<(f64, f64)>,
}

/// What shows over the picture for a moment, on the model's clock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct SessionCues {
    /// The loader has just handed off: its stage fades out over the first frames (§1.2, no
    /// hard cut).
    pub handoff: bool,
    /// Input was captured a moment ago: the release chord's one-line hint fades in at the
    /// picture's edge for `RELEASE_HINT_MS`, then the picture has no chrome at all (§6).
    pub release_hint: bool,
    /// The title bar hides: input captured, or the window in full screen.
    pub bar_hidden: bool,
}

/// A session screen's phase while only the press exists (no session published yet): the loader
/// shows, the video region is not laid out.
pub const PENDING_PHASE: &str = "pending";

/// The failure card's props.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct FailurePanel {
    #[cfg_attr(feature = "automation", serde(flatten))]
    pub failure: crate::model::loader::Failure,
    /// The Details (error code, the server's detail, the log tail, Copy details) are open; they
    /// start closed (§3.2 Failure card).
    pub details_open: bool,
    pub log_lines: usize,
    /// Copy details was just pressed: it says "Copied" for a moment.
    pub copied: bool,
}

impl FailurePanel {
    /// The card's actions, the primary first (§3.2: "what to do"): Try again when the failure is
    /// safe to retry, with Back to game beside it; else Back to game alone.
    /// A takeover offers Take back and Leave, a lost host Launch again and Back to library, a
    /// rejoin that ran out Launch again and Back to game (core's `session_view::CardKind`).
    pub fn actions(&self) -> Vec<(&'static str, &'static str)> {
        let kind = self.failure.kind;
        kind.controls(self.failure.retryable)
            .into_iter()
            .map(|(id, action)| (id, kind.label(action)))
            .collect()
    }

    /// The card's controls and the registry action each is, the primary first.
    pub fn action_ids(&self) -> Vec<(&'static str, quasar_client_core::ui::ActionId)> {
        self.failure.kind.controls(self.failure.retryable)
    }

    /// Copy details' words: "Copied" for a moment after a press.
    pub fn copy_label(&self) -> &'static str {
        if self.copied {
            "Copied"
        } else {
            "Copy details"
        }
    }

    /// The Details row's words; it says how long the log is while closed.
    pub fn details_label(&self) -> String {
        match (self.details_open, self.log_lines) {
            (true, _) => "Hide details".to_owned(),
            (false, 0) => "Details".to_owned(),
            (false, 1) => "Details (app log, 1 line)".to_owned(),
            (false, n) => format!("Details (app log, {n} lines)"),
        }
    }
}

/// A toast over the frame (§3.2 Toast) and whether its Details are open.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "automation", derive(serde::Serialize))]
pub struct ToastPanel {
    #[cfg_attr(feature = "automation", serde(flatten))]
    pub toast: crate::model::loader::Toast,
    pub details_open: bool,
    /// The notice of a launch asked for from outside and not sent yet (`model::outside`): it
    /// offers Cancel in place of the toast's own action.
    pub held_launch: bool,
}

impl ToastPanel {
    /// The Details toggle's words.
    pub fn details_label(&self) -> &'static str {
        if self.details_open {
            "Hide details"
        } else {
            "Details"
        }
    }
}

/// Said while the server is checked and a launch asked for from outside waits for it: before the
/// sign-in no game is named.
pub const HELD_LAUNCH: &str = "Starting a game when your library loads.";

/// The button that opens the server a launch names in place of the one used last.
pub const SWITCH_SERVER: &str = "Switch server";

/// The title of the alert shown when a sign-in is not being kept (no device key).
pub const NOT_REMEMBERED_TITLE: &str = "This sign-in will not be remembered";

/// The library's notice on a build that cannot play (`Library::cannot_play`).
pub const CANNOT_PLAY_TITLE: &str = "Streams cannot be played here yet";

/// Its message, about this device's keychain. Drawn by `warning`, which wraps, on the sign-in panel
/// and the library alike.
pub fn not_remembered_message(form: Form) -> String {
    format!(
        "{}'s keychain could not be used, so you will need to sign in again next time.",
        form.noun_capitalised()
    )
}

/// The title of the alert shown when what was saved for a server was for another address.
pub const SAVED_ELSEWHERE_TITLE: &str = "Your saved sign-in was not used";

/// Its message. Drawn by `warning`, which wraps.
pub const SAVED_ELSEWHERE_MESSAGE: &str = "It was saved for a different address. Sign in again.";

/// The chord that releases capture, as the hint shows it on this platform (core's
/// `DeliberateRelease`).
pub fn release_chord() -> &'static str {
    keys::shown(Chord::Release)
}
/// The HUD's summon chord, as the hint shows it on this platform.
pub fn summon_chord() -> &'static str {
    keys::shown(Chord::HudSummon)
}

// --- what a click or a key does ----------------------------------------------------------------

pub type Cb = Rc<dyn Fn(&mut Window, &mut App)>;
pub type TextCb = Rc<dyn Fn(&str, &mut Window, &mut App)>;
pub type IdCb = Rc<dyn Fn(Uuid, &mut Window, &mut App)>;
pub type BoolCb = Rc<dyn Fn(bool, &mut Window, &mut App)>;
pub type BoundsCb = Rc<dyn Fn(Bounds<Pixels>, &mut Window)>;
/// The open shelf's measured content depth, by its key (`model::hud::ShelfKey`).
pub type ShelfFitCb = Rc<dyn Fn(crate::model::hud::ShelfKey, f64, &mut Window)>;
pub type RouteCb = Rc<dyn Fn(Route, &mut Window, &mut App)>;
pub type DirectionCb = Rc<dyn Fn(Direction, &mut Window, &mut App)>;
pub type StrCb = Rc<dyn Fn(&str, &mut Window, &mut App)>;
pub type PaletteCb = Rc<dyn Fn(PaletteCommand, &mut Window, &mut App)>;
/// A field by element id, and its new text (the Account page's fields).
pub type FieldCb = Rc<dyn Fn(&str, &str, &mut Window, &mut App)>;

pub use crate::model::library::PaletteCommand;

#[derive(Clone)]
pub struct Actions {
    pub address_changed: TextCb,
    pub submit_address: Cb,
    /// Back out of the certificate dialog or the LAN acknowledgement.
    pub back: Cb,
    pub email_changed: TextCb,
    pub password_changed: TextCb,
    pub remember_changed: BoolCb,
    pub sign_in: Cb,
    pub cancel_remove: Cb,
    /// Escape on the add-server and sign-in forms, as a controller's B: the form's Back (not
    /// while a sign-in is in flight; the view skips it while a field has focus).
    pub form_back: Cb,
    pub launch: IdCb,
    pub end_session: Cb,
    /// A primary click on the picture while released: capture input.
    pub engage: Cb,
    /// The session view's video region was laid out here. `None` draws a placeholder fill
    /// instead (snapshots, where there is no video layer).
    pub place_video: Option<BoundsCb>,
    /// The HUD was laid out here this frame (for the automation driver). `None` in snapshots.
    pub hud_placed: Option<BoundsCb>,
    /// The open shelf's content was laid out this deep (points), for the room the picture makes
    /// (`room::hud_depth_fit`). `None`: the shelf keeps its token depth.
    pub shelf_fit: Option<ShelfFitCb>,
    /// The frame: go to a route (a nav item, ⌘1…⌘4, Home's "Open the library").
    pub navigate: RouteCb,
    /// The frame: back and forward one route.
    pub go_back: Cb,
    pub go_forward: Cb,
    /// The frame: an arrow key, to move focus by the screen's focus map.
    pub move_focus: DirectionCb,
    /// A mouse button went down anywhere while the focus ring showed for a controller.
    pub pointer_used: Cb,
    /// Press the element with this id as its click does (`AppModel::activate`): the library's
    /// tiles, hearts, Play, segments, chips, letters, and the palette's rows.
    pub activate: StrCb,
    /// The library's search field changed.
    pub library_query: TextCb,
    /// The palette's field changed.
    pub palette_query: TextCb,
    /// The palette's keys (and ⌘K).
    pub palette: PaletteCb,
    /// An Account page field changed (`account.password.*`, `account.rename.field`).
    pub account_field: FieldCb,
    /// A key while Couch mode's on-screen keyboard is open (`model::keyboard::key_input`).
    pub keyboard: KeyboardCb,
    /// Touch as game input in a session (phones and tablets, `model::touch`). `None` in
    /// snapshots, where nothing is routed.
    pub touch: Option<TouchActions>,
}

/// [`TouchActions::contact`].
pub type ContactCb = Rc<
    dyn Fn(
        crate::model::touch::Phase,
        u64,
        f64,
        f64,
        &mut Window,
    ) -> crate::model::touch::TouchOutcome,
>;

/// [`Actions::touch`]: the session's touch callbacks.
#[derive(Clone)]
pub struct TouchActions {
    /// One contact: its phase, its pointer id and where it is (window points).
    pub contact: ContactCb,
    /// The session's area was laid out here this frame.
    pub area: BoundsCb,
    /// The HUD's Controls toggle.
    pub toggle_pad: Cb,
    /// The HUD's Split toggle.
    pub toggle_split: Cb,
}

/// [`Actions::keyboard`]: the on-screen keyboard's input.
pub type KeyboardCb = Rc<dyn Fn(crate::model::keyboard::Input, &mut Window, &mut App)>;

impl Actions {
    /// Every action does nothing: for rendering a screen without a live app behind it.
    pub fn inert() -> Self {
        let cb: Cb = Rc::new(|_, _| {});
        let text: TextCb = Rc::new(|_, _, _| {});
        let id: IdCb = Rc::new(|_, _, _| {});
        Actions {
            address_changed: Rc::clone(&text),
            submit_address: Rc::clone(&cb),
            back: Rc::clone(&cb),
            form_back: Rc::clone(&cb),
            email_changed: Rc::clone(&text),
            password_changed: text,
            remember_changed: Rc::new(|_, _, _| {}),
            sign_in: Rc::clone(&cb),
            cancel_remove: Rc::clone(&cb),
            launch: id,
            end_session: Rc::clone(&cb),
            engage: Rc::clone(&cb),
            place_video: None,
            hud_placed: None,
            shelf_fit: None,
            navigate: Rc::new(|_, _, _| {}),
            go_back: Rc::clone(&cb),
            go_forward: Rc::clone(&cb),
            move_focus: Rc::new(|_, _, _| {}),
            pointer_used: cb,
            activate: Rc::new(|_, _, _| {}),
            library_query: Rc::new(|_, _, _| {}),
            palette_query: Rc::new(|_, _, _| {}),
            palette: Rc::new(|_, _, _| {}),
            account_field: Rc::new(|_, _, _, _| {}),
            keyboard: Rc::new(|_, _, _| {}),
            touch: None,
        }
    }
}

/// The focus handles the screens share with the view that owns them. Created once: kit inputs and
/// the trap read them every frame, and `window.focus` needs the same handle back.
#[derive(Clone)]
pub struct Focus {
    pub address: FocusHandle,
    pub email: FocusHandle,
    pub password: FocusHandle,
    /// The "Remember password" checkbox.
    pub remember: FocusHandle,
    /// The Tab trap around a form.
    pub form: FocusHandle,
    /// The certificate dialog itself, focused when it opens so Escape reaches it.
    pub dialog: FocusHandle,
    /// The library's scroll container: where its rows were laid out, so only the rows on screen
    /// (and a margin) ask for their art.
    pub library_scroll: gpui::ScrollHandle,
    /// Home's page (it scrolls down), and each of its rails (they scroll across), keyed by
    /// `Rail::id` (contract amendment 101: a client may key scroll state on the section `id`).
    pub home_scroll: gpui::ScrollHandle,
    pub home_rails: std::cell::RefCell<std::collections::HashMap<String, gpui::ScrollHandle>>,
    /// A game page (it scrolls down) and its "More like this" rail (it scrolls across).
    pub game_scroll: gpui::ScrollHandle,
    pub game_related_scroll: gpui::ScrollHandle,
    /// The launch options' columns, and the row they were last scrolled for: `None` while the
    /// panel is closed.
    pub options_scroll: gpui::ScrollHandle,
    pub options_shown: Rc<std::cell::RefCell<Option<String>>>,
    /// Account's section list (it scrolls where its eleven rows outgrow the window), and the rows
    /// it was last scrolled for: none while the list is not drawn.
    pub account_nav_scroll: gpui::ScrollHandle,
    pub account_nav_shown: Rc<std::cell::RefCell<account_view::SectionsShown>>,
    /// An Account picker dialog's options (they scroll when they outgrow the dialog), and the
    /// option the ring was on when they were last drawn (its index).
    pub account_pick_scroll: gpui::ScrollHandle,
    pub account_pick_shown: Rc<std::cell::Cell<Option<usize>>>,
    /// The ⌘K palette's results (they scroll inside the panel when they outgrow the window), and
    /// what they were last scrolled for (its query and its moves): `None` while the palette is
    /// closed, so a fresh opening starts at the top. Shared: every frame is drawn from a copy of
    /// this struct, and what one frame scrolled for has to reach the next (#338).
    pub palette_scroll: gpui::ScrollHandle,
    pub palette_shown: Rc<std::cell::RefCell<Option<(String, u64)>>>,
    /// The HUD's shelf (it scrolls down when its content is deeper than its share), the anchor
    /// on its focused control, and whether a key or pad move asked for that control to be brought
    /// into view (council round 2; a hover or a click never scrolls it).
    pub hud_scroll: gpui::ScrollHandle,
    pub hud_anchor: gpui::ScrollAnchor,
    pub hud_reveal: Rc<std::cell::Cell<bool>>,
    /// The anchor was laid out on the focused shelf control this frame: a reveal scrolls only
    /// then, never to where it last was (focus on a bar glyph holds no anchor; PR #389 review).
    pub hud_anchored: Rc<std::cell::Cell<bool>>,
    /// The shelf section last drawn: a new one opens scrolled to its top.
    pub hud_section: Rc<std::cell::Cell<Option<crate::model::hud::ShelfKey>>>,
    /// Switch game's row of covers (every form but the TV's): it scrolls across, the focused
    /// cover kept in view.
    pub hud_games: gpui::ScrollHandle,
    /// The cover the ring was on when the row was last drawn (its index).
    pub hud_games_shown: Rc<std::cell::Cell<Option<usize>>>,
    /// The setup forms' scroll (they scroll where the window is lower than the form).
    pub setup_scroll: SetupScroll,
    /// What the frames showed of the focus ring on End session: a key or a controller's button
    /// presses it only where the person saw the ring on it ([`seen_ring`]).
    pub end_ring: seen_ring::SeenRing,
}

fn rail_scroll_for(
    rails: &std::cell::RefCell<std::collections::HashMap<String, gpui::ScrollHandle>>,
    rail_id: &str,
) -> gpui::ScrollHandle {
    let mut map = rails.borrow_mut();
    if let Some(handle) = map.get(rail_id) {
        return handle.clone();
    }
    let handle = gpui::ScrollHandle::new();
    map.insert(rail_id.to_owned(), handle.clone());
    handle
}

impl Focus {
    /// The horizontal scroll handle for `rail`: `game_related_scroll` for a game page's
    /// "More like this" rail, or the Home rail handle keyed by `rail.id`.
    pub fn rail_scroll(&self, rail: &Rail) -> gpui::ScrollHandle {
        if rail.kind == RailKind::Related {
            return self.game_related_scroll.clone();
        }
        self.home_rail_scroll(&rail.id)
    }

    /// The horizontal scroll handle for Home rail `rail_id`, allocated on first use.
    pub fn home_rail_scroll(&self, rail_id: &str) -> gpui::ScrollHandle {
        rail_scroll_for(&self.home_rails, rail_id)
    }

    pub fn new(cx: &mut App) -> Self {
        let stop = |cx: &mut App| cx.focus_handle().tab_stop(true);
        let hud_scroll = gpui::ScrollHandle::new();
        Focus {
            address: stop(cx),
            email: stop(cx),
            password: stop(cx),
            remember: stop(cx),
            form: cx.focus_handle(),
            dialog: cx.focus_handle(),
            library_scroll: gpui::ScrollHandle::new(),
            home_scroll: gpui::ScrollHandle::new(),
            home_rails: std::cell::RefCell::new(std::collections::HashMap::new()),
            game_scroll: gpui::ScrollHandle::new(),
            game_related_scroll: gpui::ScrollHandle::new(),
            options_scroll: gpui::ScrollHandle::new(),
            options_shown: Rc::default(),
            account_nav_scroll: gpui::ScrollHandle::new(),
            account_nav_shown: Rc::default(),
            account_pick_scroll: gpui::ScrollHandle::new(),
            account_pick_shown: Rc::default(),
            palette_scroll: gpui::ScrollHandle::new(),
            palette_shown: Rc::default(),
            hud_scroll: hud_scroll.clone(),
            hud_anchor: gpui::ScrollAnchor::for_handle(hud_scroll),
            hud_reveal: Rc::default(),
            hud_anchored: Rc::default(),
            hud_section: Rc::default(),
            hud_games: gpui::ScrollHandle::new(),
            hud_games_shown: Rc::default(),
            setup_scroll: SetupScroll::default(),
            end_ring: seen_ring::SeenRing::default(),
        }
    }
}

/// What the platform's frame takes from the window, and how focus moves there. The screens are
/// the same on every platform; only this differs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Chrome {
    /// Leading padding of the title bar: clear of the traffic lights on macOS.
    pub title_inset: Pixels,
    /// Padding around the whole UI: the iOS safe area (notch, home indicator) or the tvOS
    /// overscan margin. Zero on macOS.
    pub safe_area: Edges<Pixels>,
    /// Arrow keys move focus through each screen's controls (`arrow_cycle`). On for tvOS,
    /// where the Siri Remote's presses arrive as arrow keys; off on macOS, whose forms are
    /// Tab-driven and whose text fields own the arrows.
    pub arrow_focus: bool,
    /// A tap anywhere first takes focus from a text field; a tap on a field takes it straight
    /// back. On for iOS, whose software keyboard follows the focused field, so a tap outside one
    /// dismisses the keyboard; off on macOS and tvOS.
    pub tap_blurs: bool,
    /// The screen's fold (an iPhone Duo half folded, `model::touch::Posture`): the strip keeps
    /// its controls off the band. Flat everywhere else.
    pub fold: crate::model::touch::Posture,
}

impl Chrome {
    /// The macOS window: a transparent title bar with the traffic lights at its leading edge.
    pub fn macos() -> Self {
        Chrome {
            title_inset: len(metrics::TITLE_INSET),
            safe_area: Edges::default(),
            arrow_focus: false,
            tap_blurs: false,
            fold: Default::default(),
        }
    }

    /// A Linux (or Windows) window: the app draws its own title strip (client-side decorations,
    /// `platform::desktop_window`), with no traffic lights to clear, so the bar's leading inset is
    /// the page's padding and the wordmark lines up with the page, as on a TV.
    pub fn desktop() -> Self {
        Chrome {
            title_inset: len(tokens::PAGE_PAD),
            ..Chrome::macos()
        }
    }

    /// Couch mode's window (`model::couch`): the TV form's overscan-safe margins (80 / 60 pt on
    /// its canvas, §3.1) beyond the page's own padding, and arrow keys moving focus through every
    /// screen as a remote's would (its text fields take the on-screen keyboard, not the arrows).
    /// Read after the frame's layout is set (`theme::sync_layout`): lengths are its.
    pub fn couch() -> Self {
        use crate::design::tv_points;
        let side = (tv_points(tokens::FORM_TV.pad_side) - tokens::PAGE_PAD).max(0.0);
        let top = (tv_points(tokens::FORM_TV.pad_top) - tokens::PAGE_PAD).max(0.0);
        Chrome {
            title_inset: len(metrics::TITLE_INSET),
            safe_area: Edges {
                top: len(top),
                right: len(side),
                bottom: len(top),
                left: len(side),
            },
            arrow_focus: true,
            tap_blurs: false,
            fold: Default::default(),
        }
    }

    /// An Apple TV's window: as [`Chrome::couch`], but the bars drawn at the top (the strip, a
    /// sign-in screen's bar) keep the whole overscan margin (60 pt on the TV canvas, §3.1): the
    /// page's own padding is not above the strip, so subtracting it, as Couch mode's window
    /// inside a Mac's title bar may, put the strip and its focus ring in the overscan. No traffic
    /// lights: the bar's leading inset is the page's padding, so the wordmark lines up with the
    /// page. (The bottom keeps Couch mode's: the whole margin there would pad the session root,
    /// leaving the loader's stage short of the screen's foot.)
    pub fn tv() -> Self {
        use crate::design::tv_points;
        let top = tv_points(tokens::FORM_TV.pad_top);
        let couch = Chrome::couch();
        Chrome {
            title_inset: len(tokens::PAGE_PAD),
            safe_area: Edges {
                top: len(top),
                ..couch.safe_area
            },
            ..couch
        }
    }
}

impl Ui {
    /// The beam this frame (§1.1): the subject's accent, the form's thickness, bloom unless the
    /// system asks for contrast. Read only by the beam's forms (`ring`, `ringed`, the lit
    /// destination's underline); `theme::tests::only_the_beams_forms_read_it` holds the list.
    pub fn beam(&self) -> theme::Beam {
        // On a surface that is dark in every theme (`theme::dark_surface`: the stage), the dark
        // beam, which holds 3:1 against the dark keyline there.
        let appearance = match theme::drawing().appearance {
            crate::design::Appearance::Dark => crate::design::Appearance::Dark,
            crate::design::Appearance::Light => self.ring.appearance,
        };
        theme::Beam::new(self.art.accent, self.form, self.ring.contrast, appearance)
    }
}

#[derive(Clone)]
pub struct Ui {
    pub actions: Actions,
    pub focus: Focus,
    pub chrome: Chrome,
    /// What this device is called, and how its input is described (`model::Device::form`).
    pub form: Form,
    /// Which element shows the focus ring.
    pub ring: Ring,
    /// What each library tile shows this frame, by app id (the view asks the model's artwork
    /// cache before rendering; [`TileArt`]). A row with no entry draws its placeholder.
    pub art: Art,
    /// Couch mode's on-screen keyboard, while it is open (`model::keyboard`): drawn over the
    /// screen, modal.
    pub keyboard: Option<crate::model::keyboard::KeyboardView>,
}

/// What each library tile (and each of Home's rail tiles) shows this frame, by app id, and Home's
/// hero art and logo.
pub type Art = Rc<ArtSet>;

/// [`Art`]'s contents.
#[derive(Clone, Default)]
pub struct ArtSet {
    pub tiles: HashMap<Uuid, TileArt>,
    /// Home's featured hero art (`None`: the hero has none, or no hero is drawn).
    pub hero: Option<TileArt>,
    /// Home's featured logo (`None`: there is none; the name is set in type).
    pub logo: Option<TileArt>,
    /// The subject's art accent (design language §3.1): the game's on a game page and the
    /// loader, Home's hero on Home. `None`: no art, not decoded yet, or too grey; the beam and
    /// the glow then take the brand fallback.
    pub accent: Option<quasar_client_core::artwork::ArtAccent>,
    /// Precomputed library grid frame for this render pass (built once in `view::library_art`
    /// and reused in `library_view::library_column` when pointing to the same `Library`).
    pub grid_frame: Option<(Arc<Library>, Rc<GridFrame>)>,
}

impl ArtSet {
    /// What the tile for `id` shows.
    pub fn get(&self, id: &Uuid) -> Option<&TileArt> {
        self.tiles.get(id)
    }
}

/// What one library tile shows: its decoded art, the loading skeleton, or the gradient
/// placeholder (the web client's `.cover` fallback: a two-stop gradient from the app's id and its
/// initials).
#[derive(Clone)]
pub enum TileArt {
    Image(Arc<RenderImage>),
    Loading,
    Placeholder,
}

/// The gradient placeholders, after the web client's `.cv-*` classes (`--cover-*` tokens; the
/// horizon gradient starts at `--accent`). Picked by app id, so a tile keeps its colour wherever it
/// sits in the list.
const COVER_GRADIENTS: [(u32, u32); 6] = [
    (tokens::COVER_VIOLET_A, tokens::COVER_VIOLET_B),
    (tokens::COVER_CYAN_A, tokens::COVER_CYAN_B),
    (tokens::ACCENT, tokens::COVER_HORIZON_B),
    (tokens::COVER_NEBULA_A, tokens::COVER_NEBULA_B),
    (tokens::COVER_PLASMA_A, tokens::COVER_PLASMA_B),
    (tokens::COVER_ROSE_A, tokens::COVER_ROSE_B),
];

/// The placeholder's angle: Photon's one diagonal, 118° (§1.2).
const COVER_GRADIENT_ANGLE: f32 = tokens::PHOTON_ANGLE;

/// The placeholder gradient for `id`.
pub fn cover_gradient(id: Uuid) -> (u32, u32) {
    let index = (id.as_u128() % COVER_GRADIENTS.len() as u128) as usize;
    COVER_GRADIENTS[index]
}

/// One or two letters for a placeholder: the initials of the first two words, else the first
/// letter, upper-cased (the web client's `appGlyph`).
pub fn cover_glyph(name: &str) -> String {
    let mut words = name.split_whitespace();
    let initial = |word: &str| word.chars().next();
    match (words.next(), words.next()) {
        (Some(first), Some(second)) => initial(first)
            .into_iter()
            .chain(initial(second))
            .flat_map(char::to_uppercase)
            .collect(),
        (Some(first), None) => initial(first)
            .into_iter()
            .flat_map(char::to_uppercase)
            .collect(),
        _ => "?".to_owned(),
    }
}

/// The focus ring the frame draws: on the focused element, while the last input was the
/// keyboard or a controller (as CSS `:focus-visible`: a click leaves no ring). Drawn by the
/// screens rather than read from GPUI's focus-visible state, because a controller moves focus
/// with no key event, which GPUI does not count as keyboard input.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ring {
    /// The element with GPUI focus, by its stable id.
    pub focused: Option<SharedString>,
    /// Whether the ring shows at all.
    pub visible: bool,
    /// The window is not the active one: its keys go elsewhere, and a key that was down when it
    /// left is let go unheard.
    pub inactive: bool,
    /// End session has the focus, whether this frame draws the button or not.
    pub end_focused: bool,
    /// Increase Contrast or Reduce Transparency is on: the beam is 3 pt with no bloom.
    pub contrast: bool,
    /// The appearance the beam is drawn for (its lightness differs per theme).
    pub appearance: crate::design::Appearance,
    /// The TV form's strip (§4, Couch mode) is faded to the lit destination's name: focus is on
    /// the page below its first row. Shown again once focus comes back up.
    pub strip_faded: bool,
}

impl Ring {
    /// No ring.
    pub fn none() -> Self {
        Ring::default()
    }

    /// The ring on `id`.
    pub fn on(id: impl Into<SharedString>) -> Self {
        Ring {
            focused: Some(id.into()),
            visible: true,
            inactive: false,
            end_focused: false,
            contrast: false,
            appearance: crate::design::Appearance::Dark,
            strip_faded: false,
        }
    }

    pub(crate) fn shows_on(&self, id: &str) -> bool {
        self.visible && self.focused.as_deref() == Some(id)
    }
}

// --- text and layout the kit has no component for ----------------------------------------------

fn text(content: impl Into<SharedString>) -> gpui::Div {
    div()
        .text_size(text_len(tokens::T_BASE))
        .text_color(color(tokens::TEXT_2))
        .child(content.into())
}

fn small(content: impl Into<SharedString>) -> gpui::Div {
    theme::type_role(theme::TypeRole::Caption, content)
}

/// A titled warning banner (`kit::notice_banner`): wraps long messages and reads Photon tokens
/// directly instead of the toolkit theme.
fn warning(
    id: &'static str,
    title: &'static str,
    message: impl Into<SharedString>,
    on_close: Option<&'static str>,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Stateful<gpui::Div> {
    kit::notice_banner(
        id,
        kit::NoticeTone::Warning,
        title,
        message,
        on_close,
        ui,
        cx,
    )
}

fn row() -> gpui::Div {
    div().flex().flex_row().gap(len(tokens::S3))
}

/// A kit card as the 560-wide panel the setup screens sit in. The kit card has one radius; the
/// panel token is the larger one.
fn panel(content: impl IntoElement) -> Card {
    kit::card()
        .style(|card| {
            card.w(len(metrics::FORM_PANEL_W))
                .max_w_full()
                .rounded(len(tokens::R_PANEL))
        })
        .content(div().flex().flex_col().gap(len(tokens::S4)).child(content))
}

fn stack() -> gpui::Div {
    div().flex().flex_col().gap(len(tokens::S4))
}

fn problem(_id: impl Into<SharedString>, message: impl Into<SharedString>) -> gpui::Div {
    kit::notice(kit::NoticeTone::Danger, message)
}

/// A form: Tab and Shift-Tab cycle through `targets` (the kit's `FocusTrap`), Return submits.
/// With `Chrome::arrow_focus`, Up/Down move through the same targets too (`arrow_cycle`).
fn form(
    ui: &Ui,
    targets: Vec<FocusHandle>,
    submit: Cb,
    body: impl IntoElement,
) -> impl IntoElement {
    let back = Rc::clone(&ui.actions.form_back);
    let fields = [
        ui.focus.address.clone(),
        ui.focus.email.clone(),
        ui.focus.password.clone(),
    ];
    let body = div()
        .key_context(FORM_CONTEXT)
        .on_action(move |_: &Submit, window, cx| submit(window, cx))
        .on_action(move |_: &Cancel, window, cx| {
            // In a field Escape is the field's, not a way out of the form.
            if fields.iter().any(|field| field.is_focused(window)) {
                return;
            }
            back(window, cx)
        })
        .child(body);
    FocusTrap::new("form")
        .focus_handle(ui.focus.form.clone())
        .focus_targets(targets.clone())
        .child(arrow_cycle(ui, targets, body, false))
}

/// When the platform drives focus with arrows (tvOS), Up/Left and Down/Right move focus through
/// `targets` in order, wrapping round; from a control outside them (a dialog's own handle) Down
/// goes to the first. Otherwise `body` as it is.
///
/// A local stand-in for the kit's `FocusGroup`, which cannot be sized (gpui-toolkit issue 125):
/// wrapped round a whole screen it shrank the library's scroll area to its content. `fill` sizes
/// this wrapper to its parent, for screens that fill the window.
fn arrow_cycle(
    ui: &Ui,
    targets: Vec<FocusHandle>,
    body: impl IntoElement,
    fill: bool,
) -> AnyElement {
    if !ui.chrome.arrow_focus || targets.is_empty() {
        return body.into_any_element();
    }
    div()
        .when(fill, |cycle| cycle.size_full())
        .on_key_down(move |event: &gpui::KeyDownEvent, window, cx| {
            let step: isize = match event.keystroke.key.as_str() {
                "down" | "right" => 1,
                "up" | "left" => -1,
                _ => return,
            };
            let count = targets.len() as isize;
            let next = match targets.iter().position(|target| target.is_focused(window)) {
                Some(index) => (index as isize + step).rem_euclid(count),
                None if step > 0 => 0,
                None => count - 1,
            };
            window.focus(&targets[next as usize], cx);
            cx.stop_propagation();
        })
        .child(body)
        .into_any_element()
}

/// Where focus starts on `screen` when nothing has it yet: the first field of a form, the
/// certificate dialog, the first Launch button. A remote has no pointer, so tvOS needs a focused
/// control before any press can do something; desktop focuses fields as the app model asks.
pub fn initial_focus(screen: &Screen, ui: &Ui, cx: &mut App) -> Option<FocusHandle> {
    match screen {
        Screen::Servers(servers) => Some(match (&servers.confirm_remove, servers.rows.first()) {
            (Some(_), _) => ui.focus.dialog.clone(),
            (None, Some(row)) => Button::focus_handle_for(open_id(row.id), cx),
            (None, None) => Button::focus_handle_for(elements::SERVERS_ADD, cx),
        }),
        Screen::AddServer(AddServer {
            step: AddStep::Entry { .. },
            ..
        }) => Some(ui.focus.address.clone()),
        Screen::AddServer(AddServer {
            step: AddStep::Review(_),
            ..
        }) => Some(ui.focus.dialog.clone()),
        Screen::AddServer(AddServer {
            step: AddStep::LanWarning { .. },
            ..
        }) => Some(Button::focus_handle_for(elements::LAN_ACCEPT, cx)),
        // The answer that changes nothing.
        Screen::AddServer(AddServer {
            step: AddStep::OtherServer { .. },
            ..
        }) => Some(Button::focus_handle_for(
            elements::ADD_SERVER_CANCEL_LAUNCH,
            cx,
        )),
        Screen::AddServer(_) => None,
        Screen::SignIn(_) => Some(ui.focus.email.clone()),
        // The library's first Launch, as before the frame; otherwise the lit nav item. A remote's
        // arrows then move through the frame's focus map from there.
        Screen::Frame(frame) => Some(match &frame.page {
            Page::Library(library) if !library.items.is_empty() => Button::focus_handle_for(
                SharedString::from(elements::app_open(library.items[0].id)),
                cx,
            ),
            _ => Button::focus_handle_for(elements::nav_item(frame.route.destination()), cx),
        }),
        Screen::Session(Session {
            failure: Some(card),
            ..
        }) => Some(Button::focus_handle_for(card.actions()[0].0, cx)),
        Screen::Session(Session {
            loader: Some(_), ..
        }) => Some(Button::focus_handle_for(elements::LOADER_CANCEL, cx)),
        // The picture, which holds the session's keys (`session`): the HUD at rest wears no ring,
        // and a summon focuses the bar's first control itself.
        Screen::Session(_) => Some(Button::focus_handle_for(elements::SESSION_VIDEO, cx)),
    }
}

fn open_id(id: Uuid) -> SharedString {
    SharedString::from(elements::server_open(id))
}

fn remove_id(id: Uuid) -> SharedString {
    SharedString::from(elements::server_remove(id))
}

/// What the form field `id` holds, and whether it is masked: its native role (an email, URL or
/// secure text field) is how password managers find the add-server and sign-in forms to fill.
fn field_content(id: &str) -> (kit::FieldKind, bool) {
    match id {
        elements::ADD_SERVER_ADDRESS => (kit::FieldKind::Url, false),
        elements::SIGN_IN_EMAIL => (kit::FieldKind::Email, false),
        elements::SIGN_IN_PASSWORD => (kit::FieldKind::Text, true),
        _ => (kit::FieldKind::Text, false),
    }
}

/// A field with its label above it, which stays when the field is filled (the placeholder goes).
/// Its kind and masking come from its id (`field_content`).
fn text_input(
    label: &'static str,
    id: &'static str,
    handle: &FocusHandle,
    value: &str,
    placeholder: &'static str,
    changed: &TextCb,
    cx: &mut App,
) -> gpui::Div {
    let (kind, password) = field_content(id);
    kit::field(id, value.to_owned(), placeholder, Rc::clone(changed))
        .label(label)
        .focus_handle(handle.clone())
        .kind(kind)
        .password(password)
        .build(cx)
}

/// A row of `buttons` on a setup form, brought into view when focus gets to one of `ids`.
fn button_row(
    ids: &[&'static str],
    buttons: impl IntoIterator<Item = kit::ActionButton>,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    let handles = ids
        .iter()
        .map(|id| Button::focus_handle_for(*id, cx))
        .collect();
    in_view(row().children(buttons), handles, ui)
}

// --- rendering ---------------------------------------------------------------------------------

/// The window: the title bar, then the screen. The area below the bar is opaque except where the
/// session leaves its video region unpainted.
pub fn render(screen: &Screen, ui: &Ui, cx: &mut App) -> AnyElement {
    kit::set_behind_keyboard(ui.keyboard.is_some());
    theme::set_hovers(true);
    // Every frame of every screen says what it draws of the ring on End session, so that nothing
    // one session or one way into its menu showed is left for another (`seen_ring`).
    ui.focus.end_ring.drawn(
        ui.ring.visible,
        ui.ring.shows_on(elements::HUD_EXIT),
        ui.ring.end_focused,
    );
    if ui.ring.inactive {
        ui.focus.end_ring.window_left();
    }
    let drawn = render_screen(screen, ui, cx);
    let touch = ui.chrome.tap_blurs;
    if ui.keyboard.is_none() && !touch {
        return drawn;
    }
    div()
        .size_full()
        .relative()
        .child(drawn)
        // Couch mode's on-screen keyboard is drawn over whatever screen holds its field.
        .children(
            ui.keyboard
                .as_ref()
                .map(|keyboard| keyboard_view::keyboard(keyboard, ui, cx)),
        )
        .children(touch.then(touch_moves_no_focus))
        .into_any_element()
}

/// Over every screen where focus follows touch, and last, so asked first. GPUI gives what a finger
/// touches the focus at once, and the finger's click comes only when it lifts. What a screen draws for
/// the focused control would come or move under the finger, for the click to land on: a tile's Play
/// (#363), the name in the session's bar, a list that scrolls to its row. The click moves the focus.
fn touch_moves_no_focus() -> impl IntoElement {
    div()
        .id("touch")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .on_pointer_down(|_, window, _| window.prevent_default())
}

/// Over a whole session where focus follows touch. What hides the focus ring there is a tap or a pointer that
/// moves, as a finger's scroll does, and nothing else. After a tap no button keeps the focus, or the next
/// Return would press what no longer looks chosen; the button that is tapped takes it after this. After a
/// movement End session does not keep it. The others may: a mouse that shakes takes nobody's place away.
/// Last, so nothing in front blocks it: the menu, its hint, the banners and the touch controls' switches
/// keep a tap from what is behind them.
fn hidden_ring_drops_focus() -> impl IntoElement {
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .capture_any_mouse_down(|_, window, cx| window.blur(cx))
        .on_mouse_move(|_, window, cx| {
            if Button::focus_handle_for(elements::HUD_EXIT, cx).is_focused(window) {
                window.blur(cx);
            }
        })
}

fn render_screen(screen: &Screen, ui: &Ui, cx: &mut App) -> AnyElement {
    // The frame looks after it while it is drawn (`framed`).
    if !matches!(screen, Screen::Frame(_)) {
        ui.focus.account_nav_shown.take();
    }
    ui.focus.setup_scroll.open(setup_view::form(screen));
    let content = match screen {
        Screen::Servers(screen) => servers(screen, ui, cx),
        Screen::AddServer(screen) => add_server(screen, ui, cx),
        Screen::SignIn(screen) => sign_in(screen, ui, cx),
        Screen::Frame(frame) => return framed(frame, ui, cx),
        Screen::Session(screen) => session(screen, ui, cx),
    };
    let in_session = screen.is_session();
    let safe = ui.chrome.safe_area;
    // A session on macOS has no opaque title bar either (council round 1): the stream has the
    // whole window and the traffic lights sit over it. Released and windowed, a transparent strip
    // along its top drags the window, drawn under the HUD and its alerts (`session`).
    // Nor on a phone, a pad or a TV (§3.1): a session is the picture edge to edge, with no strip
    // over it, and only the HUD and its alerts keep inside the safe area (overscan on a TV,
    // `session`). The picture itself fills the screen.
    let stage = matches!(
        screen,
        Screen::Session(
            Session {
                loader: Some(_),
                ..
            } | Session {
                failure: Some(_),
                ..
            }
        )
    );
    if in_session && (crate::platform::desktop_window() || !stage) {
        return session_keys(div(), in_session, ui)
            .size_full()
            .relative()
            .child(div().size_full().child(content))
            .children(ui.chrome.tap_blurs.then(hidden_ring_drops_focus))
            .into_any_element();
    }
    // The loader and the failure card are the game's stage, full window (§3.2): no title bar
    // over them (nothing is captured before the handoff, so the bar has nothing to say). Nor over
    // a picture whose input is captured, or in full screen (§6: zero chrome while captured but
    // alerts; the release chord's hint shows at the picture's edge, and the Stream menu lists it).
    if let Screen::Session(Session {
        loader: Some(_), ..
    })
    | Screen::Session(Session {
        failure: Some(_), ..
    })
    | Screen::Session(Session {
        cues: SessionCues {
            bar_hidden: true, ..
        },
        ..
    })
    | Screen::Session(Session { captured: true, .. }) = screen
    {
        // No bar, but the same safe area as under one (the notch, the home indicator). Not on a
        // TV: the stage's art fills the screen to its edges (the overscan margin is where the
        // picture is cut, not a border to leave black), and what is on it keeps inside the
        // margin itself (`page_inset`, `edge_room`).
        let safe = if ui.form == Form::Tv {
            Edges::default()
        } else {
            safe
        };
        return session_keys(div(), in_session, ui)
            .size_full()
            .when(ui.chrome.tap_blurs, |root| {
                root.capture_any_mouse_down(|_, window, cx| window.blur(cx))
            })
            .child(
                div()
                    .size_full()
                    .pl(safe.left)
                    .pr(safe.right)
                    .pb(safe.bottom)
                    .child(content),
            )
            .into_any_element();
    }
    session_keys(div(), in_session, ui)
        .size_full()
        // Capture phase: before the tap reaches whatever it lands on, which may focus itself.
        .when(ui.chrome.tap_blurs, |root| {
            root.capture_any_mouse_down(|_, window, cx| window.blur(cx))
        })
        .flex()
        .flex_col()
        .child(
            // Nothing on it takes a press: the whole bar is the window's title bar.
            title_bar(div())
                // The top safe area (status bar, notch) is part of the bar, painted in its colour.
                .h(len(tokens::TOPBAR_H) + safe.top)
                .pt(safe.top)
                .flex_none()
                .flex()
                .items_center()
                // Clear of the traffic lights (macOS) or the safe area (iOS, tvOS).
                .pl(ui.chrome.title_inset + safe.left)
                .bg(color(tokens::SURF_CHROME))
                .border_b_1()
                .border_color(color(tokens::LINE))
                // The Michroma wordmark, as the strip draws it (§1.4): the bar is Photon's own,
                // not a plain window title.
                .child(theme::wordmark())
                .child(div().flex_1()),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .pl(safe.left)
                .pr(safe.right)
                .pb(safe.bottom)
                .when(!in_session, |area| area.bg(color(tokens::SURF_CANVAS)))
                .child(content),
        )
        .into_any_element()
}

/// The window's title bar on macOS (U11; design language §4: the strip is the title bar): a press
/// drags the window and a double-click does what System Settings > Desktop & Dock asks (zoom,
/// minimize or nothing; GPUI's `titlebar_double_click` reads `AppleActionOnDoubleClick`). Put on
/// a bar's own empty room only, so a press on a control stays the control's. Elsewhere (iOS,
/// tvOS) the element as it was.
fn title_bar<E: InteractiveElement>(bar: E) -> E {
    if !crate::platform::desktop_window() {
        return bar;
    }
    bar.on_mouse_down(MouseButton::Left, |event, window, cx| {
        if event.click_count >= 2 {
            // In full screen there is no title bar to zoom or minimize from.
            if !window.is_fullscreen() {
                window.titlebar_double_click();
            }
        } else {
            window.start_window_move();
        }
        cx.stop_propagation();
    })
}

/// The screen's root: ⌃⌘F on every screen, and on the session the HUD's chords and its menu
/// items (`STREAM_SHORTCUTS`). They work from whatever this screen draws that has the focus; a key
/// that comes while nothing drawn has it goes to the window's own root, above this one, and
/// reaches none of them (`view::ring` and `view::install_keys_without_focus` give the keys a
/// place for that). A menu item whose action nothing here handles is greyed out by AppKit, so
/// the Stream menu is disabled outside a session.
fn session_keys(root: gpui::Div, in_session: bool, ui: &Ui) -> gpui::Div {
    let id = |id: &'static str| {
        let activate = Rc::clone(&ui.actions.activate);
        move |window: &mut Window, cx: &mut App| activate(id, window, cx)
    };
    let fullscreen = id(elements::HUD_FULLSCREEN);
    let root = root.on_action(move |_: &ToggleFullscreen, window, cx| {
        if in_session {
            fullscreen(window, cx);
        } else {
            window.toggle_fullscreen();
        }
    });
    if !in_session {
        return root;
    }
    let (summon, capture, stats, mic) = (
        id(elements::HUD_SUMMON),
        id(elements::HUD_CAPTURE),
        id(elements::HUD_SHOW_STATS),
        id(elements::HUD_MIC),
    );
    let end = Rc::clone(&ui.actions.end_session);
    root.key_context(SESSION_CONTEXT)
        .on_action(move |_: &HudSummon, window, cx| summon(window, cx))
        .on_action(move |_: &HudCapture, window, cx| capture(window, cx))
        .on_action(move |_: &HudStats, window, cx| stats(window, cx))
        .on_action(move |_: &ToggleMicrophone, window, cx| mic(window, cx))
        .on_action(move |_: &HudEndSession, window, cx| end(window, cx))
}

fn add_server(screen: &AddServer, ui: &Ui, cx: &mut App) -> AnyElement {
    match &screen.step {
        AddStep::Entry {
            error,
            detail,
            details_open,
        } => entry(
            screen,
            error.as_deref(),
            detail.as_deref().map(|detail| (detail, *details_open)),
            ui,
            cx,
        )
        .into_any_element(),
        AddStep::Checking { base, held_launch } => centered(
            ui,
            panel(
                stack()
                    .child(theme::type_role(
                        theme::TypeRole::PanelHeading,
                        "Checking the server",
                    ))
                    .child(text(format!("Connecting to {base}…")))
                    .when(*held_launch, |stack| {
                        stack
                            .child(kit::notice(kit::NoticeTone::Info, HELD_LAUNCH))
                            .child(button_row(
                                &[elements::ADD_SERVER_CANCEL_LAUNCH],
                                [kit::action_button(
                                    ActionId::LaunchCancel,
                                    kit::At::new(elements::ADD_SERVER_CANCEL_LAUNCH),
                                    ui,
                                    cx,
                                )],
                                ui,
                                cx,
                            ))
                    }),
            ),
        )
        .into_any_element(),
        AddStep::OtherServer { name, last } => other_server(name, last.as_deref(), ui, cx),
        AddStep::Review(offer) => div()
            .size_full()
            .relative()
            // Nothing interactive behind the scrim: the kit's buttons move focus with the
            // window's tab order, which would walk out of the dialog into the form behind it.
            .child(certificate_dialog(offer, ui, cx))
            .into_any_element(),
        AddStep::LanWarning { input } => centered(
            ui,
            arrow_cycle(
                ui,
                vec![
                    Button::focus_handle_for(elements::LAN_ACCEPT, cx),
                    Button::focus_handle_for(elements::LAN_BACK, cx),
                ],
                panel(
                    stack()
                        .child(theme::type_role(
                            theme::TypeRole::PanelHeading,
                            "Unencrypted connection",
                        ))
                        .child(kit::notice_sized(
                            kit::NoticeTone::Warning,
                            server_url_message(),
                            tokens::T_BASE,
                        ))
                        .child(small(format!("Address: {input}")))
                        .child(button_row(
                            &[elements::LAN_ACCEPT, elements::LAN_BACK],
                            [
                                kit::button(
                                    kit::Plain::new(elements::LAN_ACCEPT),
                                    "Continue over HTTP",
                                    Tone::Primary,
                                    ui,
                                    cx,
                                ),
                                kit::button(
                                    kit::Plain::new(elements::LAN_BACK),
                                    "Back",
                                    Tone::Secondary,
                                    ui,
                                    cx,
                                ),
                            ],
                            ui,
                            cx,
                        )),
                ),
                false,
            ),
        )
        .into_any_element(),
    }
}

/// Which server opens for a launch asked for from outside: the one it names, or the one used last.
fn other_server(name: &str, last: Option<&str>, ui: &Ui, cx: &mut App) -> AnyElement {
    let asked = match last {
        Some(last) => {
            format!("A link or another launcher asked for a game on {name}. You last used {last}.")
        }
        None => format!("A link or another launcher asked for a game on {name}."),
    };
    let targets = vec![
        Button::focus_handle_for(elements::ADD_SERVER_SWITCH, cx),
        Button::focus_handle_for(elements::ADD_SERVER_CANCEL_LAUNCH, cx),
    ];
    let body = panel(
        stack()
            .child(theme::type_role(
                theme::TypeRole::PanelHeading,
                "Switch server?",
            ))
            .child(text(asked))
            .child(small(format!(
                "If you switch, Photon opens {name} now and the next time it starts."
            )))
            .child(button_row(
                &[
                    elements::ADD_SERVER_SWITCH,
                    elements::ADD_SERVER_CANCEL_LAUNCH,
                ],
                [
                    kit::button(
                        kit::Plain::new(elements::ADD_SERVER_SWITCH),
                        SWITCH_SERVER,
                        Tone::Primary,
                        ui,
                        cx,
                    ),
                    kit::action_button(
                        ActionId::LaunchCancel,
                        kit::At::new(elements::ADD_SERVER_CANCEL_LAUNCH),
                        ui,
                        cx,
                    ),
                ],
                ui,
                cx,
            )),
    );
    centered(ui, arrow_cycle(ui, targets, body, false)).into_any_element()
}

/// The ADR-0003 acknowledgement wording, core's string.
fn server_url_message() -> &'static str {
    quasar_client_core::server_url::LAN_ACKNOWLEDGEMENT_MESSAGE
}

fn entry(
    screen: &AddServer,
    error: Option<&str>,
    detail: Option<(&str, bool)>,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    let actions = &ui.actions;
    let detail = detail.filter(|_| error.is_some());
    let mut targets = vec![ui.focus.address.clone()];
    if detail.is_some() {
        targets.push(Button::focus_handle_for(elements::ADD_SERVER_DETAILS, cx));
    }
    targets.push(Button::focus_handle_for(elements::ADD_SERVER_SUBMIT, cx));
    if screen.has_saved_servers {
        targets.push(Button::focus_handle_for(
            elements::ADD_SERVER_SAVED_SERVERS,
            cx,
        ));
    }
    let body = stack()
        .child(theme::type_role(
            theme::TypeRole::PanelHeading,
            "Add a Quasar server",
        ))
        .child(small(
            "The server's address, for example https://quasar.example:8443. Without a scheme, \
             https:// is used.",
        ))
        .child(in_view(
            text_input(
                "Server address",
                elements::ADD_SERVER_ADDRESS,
                &ui.focus.address,
                &screen.address,
                "https://quasar.example:8443",
                &actions.address_changed,
                cx,
            ),
            vec![ui.focus.address.clone()],
            ui,
        ))
        .children(error.map(|message| {
            let notice = problem("address-error", message.to_owned());
            heard(notice, message.to_owned(), ui)
        }))
        // The raw socket or TLS error, under a quiet Details row (§3.2: the sentence first).
        .children(detail.map(|(detail, open)| {
            stack()
                .child(button_row(
                    &[elements::ADD_SERVER_DETAILS],
                    [kit::disclosure(
                        kit::Plain::new(elements::ADD_SERVER_DETAILS),
                        if open { "Hide details" } else { "Details" },
                        open,
                        ui,
                        cx,
                    )],
                    ui,
                    cx,
                ))
                .when(open, |details| {
                    details.child(
                        div()
                            .font_family(ui.form.monospace_family())
                            .text_size(text_len(tokens::T_XS))
                            .text_color(color(tokens::TEXT_3))
                            .child(detail.to_owned()),
                    )
                })
        }))
        .child({
            let go_on = kit::button(
                kit::Plain::new(elements::ADD_SERVER_SUBMIT),
                "Continue",
                Tone::Primary,
                ui,
                cx,
            );
            let saved = screen.has_saved_servers.then(|| {
                kit::button(
                    kit::Plain::new(elements::ADD_SERVER_SAVED_SERVERS),
                    "Saved servers",
                    Tone::Secondary,
                    ui,
                    cx,
                )
            });
            button_row(
                &[
                    elements::ADD_SERVER_SUBMIT,
                    elements::ADD_SERVER_SAVED_SERVERS,
                ],
                std::iter::once(go_on).chain(saved),
                ui,
                cx,
            )
        });
    centered(
        ui,
        panel(form(ui, targets, Rc::clone(&actions.submit_address), body)),
    )
}

/// The layer a dialog over a screen's body (under its bar) is laid in: the body, or on the TV
/// form the whole screen, the bar too. A TV's dialog is centred on the screen, inside its
/// overscan margins; centred on the body below the bar, the certificate review (894 of the
/// canvas's 1080 points) ran into the bottom margin. The scrim covers the bar there, as a modal
/// layer over the whole screen should.
fn body_dialog_layer(ui: &Ui) -> gpui::Div {
    let layer = div().absolute();
    let safe = ui.chrome.safe_area;
    if ui.form == Form::Tv {
        // The body is inset by the safe area on every side: out to the screen's edges, so the
        // scrim covers the whole screen and the dialog is centred on it.
        layer
            .top(-(len(tokens::TOPBAR_H) + safe.top))
            .bottom(-safe.bottom)
            .left(-safe.left)
            .right(-safe.right)
    } else {
        layer.top_0().bottom_0().left_0().right_0()
    }
}

/// The certificate review: a kit `Dialog`. Tab cycles Trust / Back inside it, Escape and the Back
/// button back out; the scrim does not dismiss it (trusting a certificate is not something to
/// leave by a stray click).
fn certificate_dialog(offer: &Offer, ui: &Ui, cx: &mut App) -> AnyElement {
    let actions = &ui.actions;
    let trust_focus = Button::focus_handle_for(elements::CERTIFICATE_TRUST, cx);
    let back_focus = Button::focus_handle_for(elements::CERTIFICATE_BACK, cx);

    let details = certificate_details(offer, cx);

    let content = stack()
        .child(text(
            quasar_client_core::add_server::fingerprint_comparison(&offer.base_url, ui.form.noun()),
        ))
        .child(small(quasar_client_core::add_server::FINGERPRINT_LABEL))
        .child(
            div()
                .p(len(tokens::S3))
                .rounded(len(tokens::R_SM))
                .bg(color(tokens::SURF_INSET))
                .font_family(ui.form.monospace_family())
                .text_size(text_len(tokens::T_SM))
                .text_color(color(tokens::TEXT))
                .child(offer.fingerprint.clone()),
        )
        .child(details);

    let footer = row()
        .child(kit::button(
            kit::Plain::new(elements::CERTIFICATE_TRUST),
            "Trust this certificate",
            Tone::Primary,
            ui,
            cx,
        ))
        .child(kit::button(
            kit::Plain::new(elements::CERTIFICATE_BACK),
            "Back",
            Tone::Secondary,
            ui,
            cx,
        ));

    let back = Rc::clone(&actions.back);
    let escape = Rc::clone(&actions.back);
    let dialog = kit::dialog("certificate-review", "Check this server's certificate", ui)
        .size(kit::DialogSize::Lg)
        .close_on_backdrop(false)
        .focus_handle(ui.focus.dialog.clone())
        .restore_focus_to(ui.focus.address.clone())
        .trap_targets([trust_focus.clone(), back_focus.clone()])
        .on_close(back)
        .content(content)
        .footer(footer);

    body_dialog_layer(ui)
        .key_context(DIALOG_CONTEXT)
        .on_action(move |_: &Cancel, window, cx| escape(window, cx))
        .child(arrow_cycle(ui, vec![trust_focus, back_focus], dialog, true))
        .into_any_element()
}

/// The certificate's subject, names and expiry: a re-implementation of the kit's
/// `MetadataList` (muted label, value to the right, a divider between rows), but with values that
/// wrap inside the dialog. Each name is its own line, and a name longer than the line wraps;
/// nothing is cut.
///
/// Why it exists: the kit's value cell does not shrink or wrap, so a long subject or list of names
/// ran past the dialog's edge (#336); reported upstream as gpui-toolkit issue 109. Delete this and
/// use the kit's `MetadataList` once the kit wraps.
fn certificate_details(offer: &Offer, cx: &mut App) -> gpui::Stateful<gpui::Div> {
    cx.register_accessible(AccessibilityNode {
        element_id: "certificate-details".into(),
        label: "Certificate details".into(),
        props: AriaProps::with_role(AriaRole::Group),
    });
    let mut rows = vec![("Subject", vec![offer.subject.clone()])];
    if !offer.names.is_empty() {
        rows.push(("Names", offer.names.clone()));
    }
    rows.push(("Expires", vec![offer.expires.clone()]));
    let last = rows.len() - 1;
    let mut list = div()
        .id("certificate-details")
        .flex()
        .flex_col()
        .text_size(text_len(tokens::T_SM));
    for (index, (label, values)) in rows.into_iter().enumerate() {
        let mut line = div()
            .flex()
            .flex_row()
            .justify_between()
            .gap(len(tokens::S2))
            .py(len(tokens::S1))
            .child(
                div()
                    .flex_none()
                    .text_color(color(tokens::TEXT_4))
                    .child(label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .items_end()
                    .text_right()
                    .text_color(color(tokens::TEXT))
                    .children(
                        values
                            .into_iter()
                            .map(|value| div().max_w_full().child(value)),
                    ),
            );
        if index < last {
            line = line.border_b_1().border_color(color(tokens::LINE_2));
        }
        list = list.child(line);
    }
    list
}

fn servers(screen: &Servers, ui: &Ui, cx: &mut App) -> AnyElement {
    if let Some(row) = &screen.confirm_remove {
        return div()
            .size_full()
            .relative()
            // Nothing interactive behind the scrim, as for the certificate dialog.
            .child(remove_dialog(row, ui, cx))
            .into_any_element();
    }
    let touch = theme::touch_target(ui.form).is_some();
    // The remote's Up/Down order: each row's Open and Remove, the set-aside rows' Remove, Add.
    let targets: Vec<FocusHandle> = screen
        .rows
        .iter()
        .flat_map(|row| [open_id(row.id), remove_id(row.id)])
        .chain(screen.set_aside.iter().map(|row| remove_id(row.id)))
        .chain([SharedString::from(elements::SERVERS_ADD)])
        .map(|id| Button::focus_handle_for(id, cx))
        .collect();
    let rows: Vec<_> = screen
        .rows
        .iter()
        .map(|server| {
            let id = server.id;
            // One line makes every row's card, so each says which it is (the kit's cards
            // take their id from the line that makes them).
            let card = kit::card().id(format!("servers.row.{id}")).content(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(len(tokens::S3))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            // On a touch form (a phone), one line each, cut short rather than
                            // broken mid-address; the desktop wraps as it always has.
                            .when(touch, |names| names.flex_1())
                            .child(
                                text(server.name.clone())
                                    .text_color(color(tokens::TEXT))
                                    .when(touch, |name| name.truncate()),
                            )
                            .child(small(server.url.clone()).when(touch, |url| url.truncate())),
                    )
                    .child(
                        row()
                            .flex_none()
                            .child(kit::button(
                                kit::Plain::new(open_id(id)),
                                "Open",
                                Tone::Primary,
                                ui,
                                cx,
                            ))
                            .child(kit::action_button(
                                ActionId::ServerRemove,
                                kit::ServerRow::new(id, remove_id(id)),
                                ui,
                                cx,
                            )),
                    ),
            );
            let handles = [open_id(id), remove_id(id)]
                .map(|id| Button::focus_handle_for(id, cx))
                .to_vec();
            in_view(div().child(card), handles, ui)
        })
        .collect();
    let set_aside: Vec<_> = screen
        .set_aside
        .iter()
        .map(|server| {
            let id = server.id;
            // As the rows above: each card says which it is.
            let card = kit::card().id(format!("servers.set-aside.{id}")).content(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(len(tokens::S3))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w_0()
                            .when(touch, |names| names.flex_1())
                            .child(text(server.name.clone()).when(touch, |name| name.truncate()))
                            .child(
                                small(format!("{} · not in use", server.url))
                                    .when(touch, |url| url.truncate()),
                            ),
                    )
                    .child(row().flex_none().child(kit::action_button(
                        ActionId::ServerRemove,
                        kit::ServerRow::new(id, remove_id(id)),
                        ui,
                        cx,
                    ))),
            );
            let remove = Button::focus_handle_for(remove_id(id), cx);
            in_view(div().child(card), vec![remove], ui)
        })
        .collect();
    centered(
        ui,
        arrow_cycle(
            ui,
            targets,
            panel(
                stack()
                    .child(theme::type_role(
                        theme::TypeRole::PanelHeading,
                        SERVERS_TITLE,
                    ))
                    .children(screen.problem.as_ref().map(|message| {
                        let notice = problem("servers-problem", message.clone());
                        heard(notice, message.clone(), ui)
                    }))
                    .children(
                        screen
                            .set_aside_notice
                            .as_ref()
                            .map(|message| kit::notice(kit::NoticeTone::Warning, message.clone())),
                    )
                    .child(div().flex().flex_col().gap(len(tokens::S2)).children(rows))
                    .when(!screen.set_aside.is_empty(), |stack| {
                        stack.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(len(tokens::S2))
                                .child(small("Not in use"))
                                .children(set_aside),
                        )
                    })
                    .child(button_row(
                        &[elements::SERVERS_ADD],
                        [kit::button(
                            kit::Plain::new(elements::SERVERS_ADD),
                            ADD_SERVER_TITLE,
                            Tone::Secondary,
                            ui,
                            cx,
                        )],
                        ui,
                        cx,
                    )),
            ),
            false,
        ),
    )
    .into_any_element()
}

/// Removing a server: a kit `Dialog`, like the certificate review. Escape and Cancel back out;
/// the scrim does not, and nothing is removed without the Remove button.
fn remove_dialog(server: &ServerRow, ui: &Ui, cx: &mut App) -> AnyElement {
    let actions = &ui.actions;
    let confirm_focus = Button::focus_handle_for(elements::REMOVE_CONFIRM, cx);
    let cancel_focus = Button::focus_handle_for(elements::REMOVE_CANCEL, cx);
    let footer = row()
        .child(kit::action_button(
            ActionId::ServerRemove,
            kit::ServerRow::new(server.id, elements::REMOVE_CONFIRM),
            ui,
            cx,
        ))
        .child(kit::button(
            kit::Plain::new(elements::REMOVE_CANCEL),
            "Cancel",
            Tone::Secondary,
            ui,
            cx,
        ));
    let close = Rc::clone(&actions.cancel_remove);
    let escape = Rc::clone(&actions.cancel_remove);
    let dialog = kit::dialog("remove-server", format!("Remove {}?", server.name), ui)
        .size(kit::DialogSize::Md)
        .close_on_backdrop(false)
        .focus_handle(ui.focus.dialog.clone())
        .trap_targets([confirm_focus.clone(), cancel_focus.clone()])
        .on_close(close)
        .content(text(format!(
            "{} and everything {} keeps for it are removed: its sign-in, any saved \
             password, and the certificate or plain-HTTP choice you trusted it with.",
            server.url,
            ui.form.noun()
        )))
        .footer(footer);
    body_dialog_layer(ui)
        .key_context(DIALOG_CONTEXT)
        .on_action(move |_: &Cancel, window, cx| escape(window, cx))
        .child(arrow_cycle(
            ui,
            vec![confirm_focus, cancel_focus],
            dialog,
            true,
        ))
        .into_any_element()
}

/// Couch mode's prompt, opened by Back at Home's root (`model::couch`): a kit `Dialog` with
/// Leave Couch mode (focused) and Stay. Escape, B and Stay close it.
fn couch_prompt(ui: &Ui, cx: &mut App) -> AnyElement {
    let activate = Rc::clone(&ui.actions.activate);
    let stay: Cb = Rc::new(move |window: &mut Window, cx: &mut App| {
        activate(elements::COUCH_STAY, window, cx)
    });
    let leave_focus = Button::focus_handle_for(elements::COUCH_LEAVE, cx);
    let stay_focus = Button::focus_handle_for(elements::COUCH_STAY, cx);
    let footer = row()
        .child(kit::button(
            kit::Plain::new(elements::COUCH_LEAVE),
            crate::model::couch::LEAVE_BUTTON,
            Tone::Primary,
            ui,
            cx,
        ))
        .child(kit::button(
            kit::Plain::new(elements::COUCH_STAY),
            crate::model::couch::STAY_BUTTON,
            Tone::Secondary,
            ui,
            cx,
        ));
    let (close, escape) = (Rc::clone(&stay), Rc::clone(&stay));
    let dialog = kit::dialog("couch-leave", crate::model::couch::LEAVE_TITLE, ui)
        .size(kit::DialogSize::Md)
        .close_on_backdrop(false)
        .focus_handle(ui.focus.dialog.clone())
        .trap_targets([leave_focus.clone(), stay_focus.clone()])
        .on_close(close)
        .content(text(crate::model::couch::LEAVE_BODY))
        .footer(footer);
    div()
        .absolute()
        .inset_0()
        .key_context(DIALOG_CONTEXT)
        .on_action(move |_: &Cancel, window, cx| escape(window, cx))
        .child(arrow_cycle(ui, vec![leave_focus, stay_focus], dialog, true))
        .into_any_element()
}

fn sign_in(screen: &SignIn, ui: &Ui, cx: &mut App) -> AnyElement {
    let actions = &ui.actions;
    let targets = vec![
        ui.focus.email.clone(),
        ui.focus.password.clone(),
        ui.focus.remember.clone(),
        Button::focus_handle_for(elements::SIGN_IN_SUBMIT, cx),
        Button::focus_handle_for(elements::SIGN_IN_CHANGE_SERVER, cx),
    ];
    let body = stack()
        .child(theme::type_role(
            theme::TypeRole::PanelHeading,
            SIGN_IN_TITLE,
        ))
        .child(small(screen.server.clone()))
        .children(screen.saved_elsewhere.then(|| {
            let alert = warning(
                "saved-elsewhere",
                SAVED_ELSEWHERE_TITLE,
                SAVED_ELSEWHERE_MESSAGE,
                None,
                ui,
                cx,
            );
            heard(alert, SAVED_ELSEWHERE_TITLE, ui)
        }))
        .children(screen.not_remembered.then(|| {
            let alert = warning(
                elements::ALERT_NOT_REMEMBERED,
                NOT_REMEMBERED_TITLE,
                not_remembered_message(ui.form),
                Some(elements::ALERT_NOT_REMEMBERED_DISMISS),
                ui,
                cx,
            );
            let close = Button::focus_handle_for(elements::ALERT_NOT_REMEMBERED_DISMISS, cx);
            heard(in_view(alert, vec![close], ui), NOT_REMEMBERED_TITLE, ui)
        }))
        .children(screen.notice.as_ref().map(|message| {
            let notice = problem("sign-in-notice", message.clone());
            heard(notice, message.clone(), ui)
        }))
        .child(in_view(
            text_input(
                "Email",
                elements::SIGN_IN_EMAIL,
                &ui.focus.email,
                &screen.email,
                "Email",
                &actions.email_changed,
                cx,
            ),
            vec![ui.focus.email.clone()],
            ui,
        ))
        .child(in_view(
            text_input(
                "Password",
                elements::SIGN_IN_PASSWORD,
                &ui.focus.password,
                screen.password.as_str(),
                "Password",
                &actions.password_changed,
                cx,
            ),
            vec![ui.focus.password.clone()],
            ui,
        ))
        .child({
            let changed = Rc::clone(&actions.remember_changed);
            // The toolkit's own control, which answers a screen reader's press itself: not
            // behind the on-screen keyboard, as `kit::pressable`.
            let behind_keyboard = ui.keyboard.is_some();
            let remember = Checkbox::new(elements::SIGN_IN_REMEMBER)
                .focus_handle(ui.focus.remember.clone())
                .checked(screen.remember_password)
                .label(format!("Remember password on {}", ui.form.noun()))
                .on_change(move |checked, window, cx| {
                    if !behind_keyboard {
                        changed(checked, window, cx);
                    }
                });
            in_view(div().child(remember), vec![ui.focus.remember.clone()], ui)
        })
        .children(screen.problems.iter().enumerate().map(|(index, message)| {
            let notice = problem(format!("sign-in-problem-{index}"), message.clone());
            heard(notice, message.clone(), ui)
        }))
        .child(button_row(
            &[elements::SIGN_IN_SUBMIT, elements::SIGN_IN_CHANGE_SERVER],
            [
                kit::button(
                    kit::Plain::new(elements::SIGN_IN_SUBMIT)
                        .enabled(elements::sign_in_submit_enabled(screen)),
                    if screen.signing_in {
                        "Signing in…"
                    } else {
                        "Sign in"
                    },
                    Tone::Primary,
                    ui,
                    cx,
                ),
                kit::button(
                    kit::Plain::new(elements::SIGN_IN_CHANGE_SERVER),
                    "Change server",
                    Tone::Secondary,
                    ui,
                    cx,
                ),
            ],
            ui,
            cx,
        ));
    centered(
        ui,
        panel(form(ui, targets, Rc::clone(&actions.sign_in), body)),
    )
    .into_any_element()
}

// --- the signed-in frame -----------------------------------------------------------------------

/// `child` (a control, `r-control` corners) inside the beam's ring (§1.1), drawn while [`Ring`]
/// puts it on `id`: `theme::beam_ring`, which keeps the ring's room when it is not drawn and sits
/// outside the child's box, so the child lines up with its neighbours as if there were no ring.
fn ring(id: &str, ui: &Ui, child: impl IntoElement) -> gpui::Div {
    ring_shown(id, ui.ring.shows_on(id), ui, child)
}

/// [`ring`], shown when `on` says rather than where GPUI's focus is: the on-screen keyboard's
/// key under its cursor (`keyboard_view`), which a controller moves without moving focus.
fn ring_shown(id: &str, on: bool, ui: &Ui, child: impl IntoElement) -> gpui::Div {
    theme::beam_ring(id, on, tokens::R_CONTROL, ui.beam(), child).flex_none()
}

/// How a strip control looks.
#[derive(Clone, Copy, PartialEq)]
enum ItemLook {
    /// A label (a destination, Back, a menu item).
    Plain,
    /// The search field: a control surface with its hint.
    Field,
}

/// One control of the strip: a destination, the back button, the search field, the account
/// avatar, a menu item. Built here rather than from the kit's `Button` because the strip needs
/// what that cannot give: the lit destination's beam underline, a shortcut hint inside it, and an
/// accessibility identifier equal to its element id (`AXIdentifier`, README "Element ids").
///
/// A press goes through the model's `activate`, which refuses an id behind a modal: a screen
/// reader can still press what the modal covers for the pointer (#274).
#[allow(clippy::too_many_arguments)]
fn bar_item(
    id: &'static str,
    label: &'static str,
    content: impl IntoElement,
    selected: bool,
    enabled: bool,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    strip_item(
        id,
        label,
        content,
        selected,
        enabled,
        ItemLook::Plain,
        ui,
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
fn strip_item(
    id: &'static str,
    label: &'static str,
    content: impl IntoElement,
    selected: bool,
    enabled: bool,
    look: ItemLook,
    ui: &Ui,
    cx: &mut App,
) -> gpui::Div {
    use gpui::FontWeight;

    let text = if selected {
        tokens::TEXT
    } else if !enabled {
        tokens::TEXT_4
    } else {
        tokens::TEXT_3
    };
    crate::theme::record_ink(id, text);
    let item = div()
        .flex()
        .items_center()
        .gap(len(tokens::S2))
        .px(len(tokens::S3))
        .py(len(tokens::S2))
        .rounded(len(tokens::R_CONTROL))
        .text_size(text_len(tokens::T_SM))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(text))
        .when(look == ItemLook::Field, |item| {
            item.bg(color(tokens::GLASS_CONTROL))
                .border_1()
                .border_color(color(tokens::LINE_2))
        })
        .relative()
        .child(content)
        // The lit destination: the beam's underline (§1.1), not a fill.
        .when(selected, |item| {
            item.child(theme::beam_underline(ui.beam()))
        });
    let mut policy = kit::PressPolicy::default().enabled(enabled);
    if !selected {
        policy = policy.hover(|style| {
            style
                .bg(color(tokens::GLASS_CONTROL))
                .text_color(color(tokens::TEXT))
        });
    }
    let item = kit::pressable(
        item,
        id,
        kit::PressA11y::button(label).selected(selected),
        Some(kit::activate_cb(SharedString::from(id), ui)),
        policy,
        cx,
    );
    ring(id, ui, item)
}

/// The initials in the identity's avatar: the first two letters of the account's name part.
fn initials(account: &str) -> String {
    account
        .split('@')
        .next()
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect()
}

fn avatar(account: &str, size: f32, text_size: f32) -> gpui::Div {
    use gpui::FontWeight;
    div()
        .flex_none()
        .size(len(size))
        .rounded_full()
        .bg(color(tokens::SURF_CONTROL))
        .border_1()
        .border_color(color(tokens::LINE_2))
        .flex()
        .items_center()
        .justify_center()
        .text_size(text_len(text_size))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(tokens::TEXT))
        .child(initials(account))
}

/// A keyboard hint in the strip (`⌘1`, `⌘K`).
fn hint(text: impl Into<SharedString>) -> gpui::Div {
    use gpui::FontWeight;
    div()
        .text_size(text_len(tokens::T_XS))
        .font_weight(FontWeight::NORMAL)
        .text_color(color(tokens::TEXT_4))
        .child(text.into())
}

/// A controller button's badge in the strip (Couch mode's Search is Y): the button's letter in a
/// ring, as a pad's face button is drawn.
fn pad_badge(button: &'static str) -> gpui::Div {
    use gpui::FontWeight;
    div()
        .flex_none()
        .size(len(tokens::S5))
        .rounded_full()
        .border_1()
        .border_color(color(tokens::LINE_3))
        .flex()
        .items_center()
        .justify_center()
        .text_size(len(tokens::T_XS))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(color(tokens::TEXT_2))
        .child(button)
}

/// A destination's glyph, its whole label in the compact strip: a line icon (`glyphs.rs`) at the
/// avatar's optical size, in `text-2`.
fn destination_glyph(destination: Destination) -> gpui::Div {
    let glyph = match destination {
        Destination::Home => crate::glyphs::Glyph::Home,
        Destination::Library => crate::glyphs::Glyph::Library,
        Destination::Search => crate::glyphs::Glyph::Search,
        Destination::Account => crate::glyphs::Glyph::Account,
    };
    theme::glyph(glyph, tokens::S5, theme::hud::ICON_STROKE, tokens::TEXT_2)
}

/// How the strip sits over the page (§3.2): transparent over a stage at the page's top, glass
/// (the no-blur fallback, `glass-fallback`) once the page scrolls under it, the chrome surface
/// over a page with no stage (glass appears only over art).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripSurface {
    Clear,
    Glass,
    Chrome,
}

/// The strip's surface for `frame` now.
pub fn strip_surface(frame: &Frame, ui: &Ui) -> StripSurface {
    let scrolled = |scroll: &gpui::ScrollHandle| f32::from(scroll.offset().y) < 0.0;
    let notices = frame.not_remembered.is_some() || frame.problem.is_some();
    match &frame.page {
        Page::Home(home) if home_view::staged(home) && !notices => {
            if scrolled(&ui.focus.home_scroll) {
                StripSurface::Glass
            } else {
                StripSurface::Clear
            }
        }
        Page::Game(game) if game_view::staged(game) && !notices => {
            if scrolled(&ui.focus.game_scroll) {
                StripSurface::Glass
            } else {
                StripSurface::Clear
            }
        }
        _ => StripSurface::Chrome,
    }
}

/// The strip (§3.2, the macOS title bar): Back, the wordmark, the destinations with the lit one's
/// beam underline, the search field (⌘K), and the account avatar, whose menu holds Change server
/// and Sign out. Its leading edge clears the traffic lights (or the safe area) at every width;
/// below `strip-compact-below` (720 pt) the destinations are glyphs and the wordmark, hints and
/// the search label go.
fn bar(frame: &Frame, ui: &Ui, cx: &mut App) -> gpui::Div {
    let safe = ui.chrome.safe_area;
    let compact = theme::compact(cx);
    let lit = frame.route.destination();
    // Back only where it means something (`Frame::shows_back`).
    let back = frame.shows_back().then(|| {
        bar_item(
            elements::NAV_BACK,
            "Back",
            div().text_size(text_len(tokens::T_LG)).child("‹"),
            false,
            true,
            ui,
            cx,
        )
    });
    let mut nav = div()
        .id("nav")
        .role(gpui::Role::Navigation)
        .aria_label("Primary navigation")
        .flex()
        .items_center()
        .gap(len(tokens::S2));
    for destination in Destination::STRIP {
        let content = if compact {
            row().child(destination_glyph(destination))
        } else {
            row().items_center().child(destination.label())
        };
        nav = nav.child(bar_item(
            elements::nav_item(destination),
            destination.label(),
            content,
            destination == lit,
            true,
            ui,
            cx,
        ));
    }
    // The field is the Search entry (⌘3 and ⌘K); compact, it is the magnifier glyph alone, as
    // the destinations are glyphs.
    let search_content = if compact {
        row().child(destination_glyph(Destination::Search))
    } else {
        row()
            .gap(len(tokens::S2))
            .items_center()
            .w(len(theme::search_width(cx)))
            // The vector magnifier, not a "⌕" character: no face a browser is given has one, and it
            // drew as an empty box there (#187).
            .child(
                theme::glyph(
                    crate::glyphs::Glyph::Search,
                    tokens::S4,
                    theme::hud::ICON_STROKE,
                    tokens::TEXT_3,
                )
                .flex_none(),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(gpui::FontWeight::NORMAL)
                    .text_color(color(tokens::TEXT_3))
                    .child(Destination::Search.label()),
            )
            // The TV form (Couch mode) is driven by a controller: its key is Y, not ⌘K.
            .child(if theme::layout().tv {
                pad_badge("Y")
            } else {
                hint(keys::shown(Chord::Palette))
            })
    };
    let search = strip_item(
        elements::FRAME_SEARCH,
        Destination::Search.label(),
        search_content,
        frame.route == Route::Search,
        true,
        if compact {
            ItemLook::Plain
        } else {
            ItemLook::Field
        },
        ui,
        cx,
    );
    let account = bar_item(
        elements::FRAME_ACCOUNT,
        Destination::Account.label(),
        avatar(&frame.account, tokens::S6, tokens::T_XS),
        frame.route == Route::Account,
        true,
        ui,
        cx,
    );
    let surface = strip_surface(frame, ui);
    // The fold band running top to bottom, if any (window points from the leading edge).
    let fold = ui
        .chrome
        .fold
        .upright_band()
        .map(|(left, right)| (left as f32, right as f32));
    let (centre, trailing_search) = match fold {
        Some((left, right)) => (div().flex_none().w(px(right - left)), Some(search)),
        None => (div().flex_none().child(search), None),
    };
    // The glass fades in and out over `dur-micro` as the page scrolls under the strip: the blur
    // with it (`theme::glass_faded`), which GPUI's `opacity` would not reach.
    let glass = div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .with_animation(
            SharedString::from(format!("strip.glass.{}", surface == StripSurface::Glass)),
            gpui::Animation::new(theme::ms(tokens::DUR_MICRO)).with_easing(theme::ease_out()),
            move |host, t| {
                let opacity = if surface == StripSurface::Glass {
                    t
                } else {
                    1.0 - t
                };
                host.child(
                    theme::glass_faded(
                        theme::GlassLevel::Surface,
                        gpui::Corners::default(),
                        opacity,
                    )
                    .size_full()
                    .border_0()
                    .border_b_1(),
                )
            },
        );
    div()
        .h(strip_height(ui))
        .pt(safe.top)
        .flex_none()
        .relative()
        .overflow_hidden()
        .flex()
        .items_center()
        .gap(len(tokens::S4))
        .when(surface == StripSurface::Chrome, |strip| {
            strip
                .bg(color(tokens::SURF_CHROME))
                .border_b_1()
                .border_color(color(tokens::GLASS_BORDER))
        })
        .when(surface != StripSurface::Chrome, |strip| strip.child(glass))
        // Three columns (owner review 2026-11-25): the two sides share what search leaves
        // equally, so the field sits at the window's centre at every width. The leading side
        // clears the traffic lights (macOS) or the safe area (iOS, tvOS); the strip's own room
        // on either side of search is the window's title bar. Half folded top to bottom (an
        // iPhone Duo held as a book), the fold band is the middle column instead, kept empty:
        // the leading side ends at the band and the search field joins the trailing side.
        .child(
            row()
                .map(|lead| match fold {
                    Some((left, _)) => lead.flex_none().w(px(left)).overflow_hidden(),
                    None => lead.flex_1(),
                })
                .min_w_0()
                .h_full()
                .items_center()
                .gap(len(tokens::S4))
                .pl(ui.chrome.title_inset + safe.left)
                .child(
                    row()
                        .flex_none()
                        .gap(len(tokens::S2))
                        .items_center()
                        .children(back)
                        .when(!compact, |lead| lead.child(theme::wordmark())),
                )
                .child(nav.flex_none())
                .child(title_bar(
                    div().id("strip.title-bar").flex_1().min_w_0().h_full(),
                )),
        )
        .child(centre)
        .child(
            row()
                .flex_1()
                .min_w_0()
                .h_full()
                .items_center()
                .gap(len(tokens::S4))
                .pr(len(theme::page_pad(ui.form)) + safe.right)
                .when(fold.is_some(), |trail| trail.pl(len(tokens::S4)))
                .children(trailing_search)
                .child(title_bar(
                    div().id("strip.title-bar.end").flex_1().min_w_0().h_full(),
                ))
                .child(account),
        )
}

/// The account menu (§3.3), level 2 under the strip's avatar: who is signed in where, Change
/// server and Sign out. Escape, B and the avatar close it.
fn account_menu(frame: &Frame, ui: &Ui, cx: &mut App) -> gpui::Div {
    use gpui::FontWeight;
    let identity = div()
        .id("identity")
        .px(len(tokens::S3))
        .py(len(tokens::S2))
        .flex()
        .items_center()
        .gap(len(tokens::S2))
        .aria_label(format!(
            "Signed in as {} on {}",
            frame.account, frame.server
        ))
        .child(avatar(&frame.account, tokens::S7, tokens::T_SM))
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_size(text_len(tokens::T_SM))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color(tokens::TEXT))
                        .truncate()
                        .child(frame.account.clone()),
                )
                .child(
                    div()
                        .text_size(text_len(tokens::T_XS))
                        .text_color(color(tokens::TEXT_3))
                        .truncate()
                        .child(frame.server.clone()),
                ),
        );
    div()
        .absolute()
        .top(strip_height(ui))
        .right(len(theme::page_pad(ui.form)) + ui.chrome.safe_area.right)
        .w(len(tokens::MENU_W))
        .p(len(tokens::S2))
        .flex()
        .flex_col()
        .gap(len(tokens::S1))
        .rounded(len(tokens::R_PANEL))
        .bg(color(tokens::SURF_RAISED))
        .border_1()
        .border_color(color(tokens::LINE_2))
        .elevation_md()
        // The menu takes its own presses: without this the dismiss layer under it saw every
        // press inside it too, closed the menu on the press, and the release then found no item,
        // so a real click on Account settings, Change server or Sign out did nothing (owner
        // review 2026-11-26; the model-level act never met the hit test). Not `occlude`: the menu
        // prepaints before the page (`framed`), so its hitbox is under the page's and would block
        // nothing. It paints last, so its listeners run first.
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
        .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
        .child(identity)
        .child(bar_item(
            elements::FRAME_ACCOUNT_SETTINGS,
            "Account settings",
            // Its shortcut at the item's trailing edge, as a Mac menu shows one (⌘, is
            // Settings…, the Account destination). Change server and Sign out have none.
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_between()
                .gap(len(tokens::S4))
                .child("Account settings")
                .child(hint(keys::shown(Chord::Settings))),
            frame.route == Route::Account,
            true,
            ui,
            cx,
        ))
        .child(bar_item(
            elements::FRAME_CHANGE_SERVER,
            "Change server",
            "Change server",
            false,
            true,
            ui,
            cx,
        ))
        .child(kit::action_menu_item(
            ActionId::AccountSignOut,
            kit::At::new(elements::FRAME_SIGN_OUT),
            ui,
            cx,
        ))
}

/// Under the open account menu, over everything else: a left or a right press closes the menu, and
/// no press does anything else there (a scroll still scrolls). It paints after the page and the
/// strip, so its listeners run before theirs. It does not block the mouse with its hitbox, which
/// would block the menu's too: that one prepaints before it.
fn account_menu_dismiss(activate: &StrCb) -> AnyElement {
    let activate = Rc::clone(activate);
    div()
        .id("account-menu.dismiss")
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .on_any_mouse_down(move |event, window, cx| {
            if matches!(event.button, MouseButton::Left | MouseButton::Right) {
                activate(elements::FRAME_ACCOUNT, window, cx);
            }
            cx.stop_propagation();
        })
        .into_any_element()
}

/// The tab group of the strip and its account menu: below the page's (gpui's default, 0), so
/// Tab walks the strip before the page, as it is seen and read (§6, #393). Neither container has
/// an id, so neither becomes a focus target or a tab stop itself.
const STRIP_TAB_GROUP: isize = -1;

/// The strip's height: the bar, plus the safe area above it (iOS, tvOS).
pub(super) fn strip_height(ui: &Ui) -> Pixels {
    len(tokens::TOPBAR_H) + ui.chrome.safe_area.top
}

/// How far a surface laid against the window's edges (the loader's track and block, a toast, the
/// end summary) keeps from them, across and down: `room` (token points), or on the TV form at
/// least the overscan margin (`design::edge_room`).
pub(super) fn edge_room(ui: &Ui, room: f32) -> (Pixels, Pixels) {
    let (across, down) = crate::design::edge_room(ui.form, room);
    (len(across), len(down))
}

/// A page's side padding, left and right: the form's (`theme::page_pad`) plus the safe area.
pub(super) fn page_inset(ui: &Ui) -> (Pixels, Pixels) {
    let safe = ui.chrome.safe_area;
    let pad = len(theme::page_pad(ui.form));
    (pad + safe.left, pad + safe.right)
}

/// Where a half-folded page's two panes go (window points): either side of a band running top
/// to bottom (a book), or above and below one running across (a table).
#[derive(Debug, Clone, Copy)]
enum FoldPanes {
    Beside { fold_left: f32, fold_right: f32 },
    Across { fold_top: f32, fold_bottom: f32 },
}

impl FoldPanes {
    /// The two regions of a half-folded page, `(first, second)`: the leading and the trailing
    /// pane book-wise, the upper and the lower on a table; each a column under the strip, inside
    /// the page's insets, nothing in the band (the HIG's rule for the fold).
    fn regions(self, ui: &Ui) -> (gpui::Div, gpui::Div) {
        let (left, right) = page_inset(ui);
        let pad = len(theme::page_pad(ui.form));
        let gutter = len(tokens::S4);
        let bottom = pad + ui.chrome.safe_area.bottom;
        let top = strip_height(ui);
        let region = || div().absolute().flex().flex_col().gap(len(tokens::S4));
        match self {
            FoldPanes::Beside {
                fold_left,
                fold_right,
            } => (
                region()
                    .top(top)
                    .bottom_0()
                    .left_0()
                    .w(px(fold_left))
                    .pt(pad)
                    .pb(bottom)
                    .pl(left)
                    .pr(gutter),
                region()
                    .top(top)
                    .bottom_0()
                    .left(px(fold_right))
                    .right_0()
                    .pt(pad)
                    .pb(bottom)
                    .pl(gutter)
                    .pr(right),
            ),
            FoldPanes::Across {
                fold_top,
                fold_bottom,
            } => (
                region()
                    .top(top)
                    .left_0()
                    .right_0()
                    .h((px(fold_top) - top).max(px(0.0)))
                    .pt(pad)
                    .pb(gutter)
                    .pl(left)
                    .pr(right),
                region()
                    .top(px(fold_bottom))
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .pt(gutter)
                    .pb(bottom)
                    .pl(left)
                    .pr(right),
            ),
        }
    }
}

/// The Account page half folded (`AccountLayout::Beside`, `Across`): the section list and the
/// card each in their own region on one side of the fold band ([`FoldPanes`]). Book-wise (the
/// band top to bottom) the list and the page's heading take the leading half and the card the
/// trailing one; on a table (the band across) the heading and the card are above the band and
/// the section list, the controls, below it.
fn account_folded(
    frame: &Frame,
    account: &crate::model::account::Account,
    notices: Vec<AnyElement>,
    ui: &Ui,
    cx: &mut App,
) -> Vec<AnyElement> {
    use crate::model::account::AccountLayout;
    let Some((list, card)) = account_view::folded_halves(account, ui, cx) else {
        return Vec::new();
    };
    match account.layout {
        AccountLayout::Beside {
            fold_left,
            fold_right,
        } => {
            let (leading, trailing) = FoldPanes::Beside {
                fold_left,
                fold_right,
            }
            .regions(ui);
            vec![
                leading
                    .children(frame.heading().map(page_title))
                    .children(notices)
                    .child(list.flex_1())
                    .into_any_element(),
                trailing.child(card).into_any_element(),
            ]
        }
        AccountLayout::Across {
            fold_top,
            fold_bottom,
        } => {
            let (upper, lower) = FoldPanes::Across {
                fold_top,
                fold_bottom,
            }
            .regions(ui);
            vec![
                upper
                    // The page's heading leads the upper half as it leads the leading one
                    // book-wise; the card takes what is left of the half and scrolls in it.
                    .children(frame.heading().map(page_title))
                    .children(notices)
                    .child(card.flex_1().min_h_0())
                    .into_any_element(),
                lower.child(list.flex_1()).into_any_element(),
            ]
        }
        AccountLayout::Split | AccountLayout::List | AccountLayout::Card => Vec::new(),
    }
}

/// The library (or the search page) half folded (`LibraryFold::Across`, `Beside`): the grid and
/// the head each in their own region on one side of the fold band ([`FoldPanes`]), so no tile
/// and no control crosses it. On a table the grid has the upper half that stands as the screen
/// and the head, the controls, the lower half that lies flat; book-wise the head takes the
/// leading half and the grid the trailing one, as the Account page's list and card. The frame's
/// notices lead the grid's pane; the head scrolls in its own when it outgrows it.
///
/// `region` wraps the page (the Library's landmark, `library_region`) with both panes in it,
/// read as on a flat screen: the head, then the grid, wherever the fold puts them. The panes are
/// placed absolutely in a box that covers the content's, so they lie where they would without it.
fn library_folded(
    library: &Library,
    region: impl FnOnce(&mut App, &dyn Fn(&mut App) -> gpui::Div) -> AnyElement,
    notices: Vec<AnyElement>,
    ui: &Ui,
    cx: &mut App,
) -> Vec<AnyElement> {
    use crate::model::library::LibraryFold;
    let panes = match library.fold {
        LibraryFold::Whole => return Vec::new(),
        LibraryFold::Across {
            fold_top,
            fold_bottom,
        } => FoldPanes::Across {
            fold_top,
            fold_bottom,
        },
        LibraryFold::Beside {
            fold_left,
            fold_right,
        } => FoldPanes::Beside {
            fold_left,
            fold_right,
        },
    };
    // `region` builds the page once (`build` is `Fn`): the notices move into it then.
    let notices = std::cell::RefCell::new(Some(notices));
    let page = region(cx, &|cx| {
        // Read as on a flat screen: the head, then the grid.
        let head = library_view::folded_head(library, ui, cx);
        let (first, second) = panes.regions(ui);
        let grid = notices
            .borrow_mut()
            .take()
            .unwrap_or_default()
            .into_iter()
            .fold(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(len(tokens::S4)),
                |pane, notice| pane.child(notice),
            );
        // The grid takes what the notices leave of its pane.
        let grid = grid.child(
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(library_view::folded_grid(library, ui, cx)),
        );
        let head = div()
            .id("library.head")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .children(head);
        let (grid_pane, head_pane) = match panes {
            FoldPanes::Across { .. } => (first, second),
            FoldPanes::Beside { .. } => (second, first),
        };
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .child(head_pane.child(head))
            .child(grid_pane.child(grid))
    });
    vec![page]
}

/// The Library page's landmark round the page `build` makes (its column, or half folded both its
/// panes, the head's and the grid's): no heading, a region named for the strip's lit item. Registered before the page
/// is built, so it leads what it holds in the kit's tree.
fn library_region(
    frame: &Frame,
    cx: &mut App,
    build: &dyn Fn(&mut App) -> gpui::Div,
) -> AnyElement {
    let label = frame.route.destination().label();
    let props = AriaProps::with_role(AriaRole::Region);
    cx.register_accessible(AccessibilityNode {
        element_id: elements::LIBRARY_PAGE.into(),
        label: label.into(),
        props: props.clone(),
    });
    let page = build(cx);
    let region = div()
        .id(elements::LIBRARY_PAGE)
        .flex_1()
        .min_h_0()
        .flex()
        .flex_col()
        .child(page);
    gpui_ui_kit::accessibility::apply_native_accessibility(region, label, &props).into_any_element()
}

/// The signed-in window: the route's page with the strip over it. Home and a game page lead with
/// a stage that bleeds under the strip (§1.2), so the strip is laid over the page rather than
/// above it; every other page starts below it. The frame's notices lead the page (Home and the
/// game page take them into their own notice column). The frame's key context carries its
/// shortcuts (`bind_keys`).
fn framed(frame: &Frame, ui: &Ui, cx: &mut App) -> AnyElement {
    let actions = &ui.actions;
    let safe = ui.chrome.safe_area;
    // Behind the open account menu nothing takes a press, so nothing lights under the pointer.
    theme::set_hovers(!frame.account_menu);
    // The strip is read before the page (§6: reading order = visual order, #393) but painted
    // after it, over the page that scrolls under its glass. Both accessibility trees follow the
    // element tree, and so does paint: the kit's tree is registered as the screen is built, so
    // the strip is built first, here; gpui's native tree (AccessKit, what VoiceOver reads) is
    // built as elements prepaint, so the layer below prepaints the strip first
    // (`with_dynamic_prepaint_order`) and still paints it last. Nothing else here depends on
    // prepaint order: a hitbox is inserted at prepaint, but which ones are hovered depends on
    // the order only through a hitbox that blocks the mouse, and neither the strip nor a page
    // has one (the modal layers that do come after both); mouse listeners, tab stops and key
    // contexts are registered at paint.
    let strip = {
        // Clear over a stage, the strip is drawn on the stage's dark art in every theme;
        // over the page (glass once scrolled, or the chrome) it is the theme's.
        if strip_surface(frame, ui) == StripSurface::Clear {
            theme::dark_surface(|| bar(frame, ui, cx))
        } else {
            bar(frame, ui, cx)
        }
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        // The TV form's strip, faded: still laid out (Up reaches it, and it comes back),
        // drawn as nothing but the lit destination's name.
        .when(ui.ring.strip_faded, |strip| strip.opacity(0.0))
        // Tab and Shift-Tab follow the same order: gpui inserts tab stops at paint, where the
        // strip comes last, so its stops get a tab group that sorts before the page's.
        .tab_index(STRIP_TAB_GROUP)
        .tab_group()
        // A press on the strip is the strip's: what Home or a game's page has scrolled under it
        // never starts a click. Not `block_mouse_except_scroll`: the strip prepaints first, so its
        // hitbox is under the page's and would block nothing. It paints last, so its listeners run
        // first.
        .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
    };
    // The open menu's items are read right after the avatar that opens them, before the page: a
    // screen reader that goes on from the avatar gets to them, and does not leave the menu, which
    // closes when the focus does (#548). So the menu is built and prepainted here, as the strip is,
    // and painted last.
    let menu = frame.account_menu.then(|| {
        theme::hovering(|| account_menu(frame, ui, cx))
            // It continues the strip's Tab order from its avatar (its tab group), before the page.
            .tab_index(STRIP_TAB_GROUP)
            .tab_group()
            .into_any_element()
    });
    let mut notices: Vec<AnyElement> = Vec::new();
    notices.extend(frame.not_remembered.clone().map(|message| {
        warning(
            elements::ALERT_NOT_REMEMBERED,
            NOT_REMEMBERED_TITLE,
            message,
            Some(elements::ALERT_NOT_REMEMBERED_DISMISS),
            ui,
            cx,
        )
        .into_any_element()
    }));
    notices.extend(
        frame
            .problem
            .as_ref()
            .map(|message| problem("frame-problem", message.clone()).into_any_element()),
    );
    let (left, right) = page_inset(ui);
    let content = div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .bg(color(tokens::SURF_CANVAS))
        // The room takes the subject's colour (§1.2): drawn over the canvas, under the page.
        .child(theme::glow_layer(ui.art.accent))
        .flex()
        .flex_col();
    let content = match &frame.page {
        Page::Home(home) => content.child(home_view::home_page(home, notices, ui, cx)),
        Page::Game(game) => content.child(game_view::game_page(game, notices, ui, cx)),
        Page::Account(account) if account.layout.folded() => {
            content.children(account_folded(frame, account, notices, ui, cx))
        }
        Page::Library(library) if library.fold.folded() => {
            let region = |cx: &mut App, build: &dyn Fn(&mut App) -> gpui::Div| {
                library_region(frame, cx, build)
            };
            content.children(library_folded(library, region, notices, ui, cx))
        }
        Page::Search(library) if library.fold.folded() => content.children(library_folded(
            library,
            |cx: &mut App, build: &dyn Fn(&mut App) -> gpui::Div| build(cx).into_any_element(),
            notices,
            ui,
            cx,
        )),
        page => {
            let body = match page {
                Page::Library(library) => library_region(frame, cx, &|cx| {
                    library_view::library_column_of(library, ui, cx)
                }),
                Page::Search(library) => library_view::library_page(library, ui, cx),
                Page::Account(account) => account_view::account_page(account, ui, cx),
                Page::Home(_) | Page::Game(_) => unreachable!("drawn above"),
            };
            content.child(
                div()
                    .flex_1()
                    .min_h_0()
                    .pt(strip_height(ui) + len(theme::page_pad(ui.form)))
                    .pl(left)
                    .pr(right)
                    .pb(len(theme::page_pad(ui.form)) + safe.bottom)
                    .flex()
                    .flex_col()
                    .gap(len(tokens::S4))
                    .children(frame.heading().map(page_title))
                    .children(notices)
                    .child(div().flex_1().min_h_0().flex().flex_col().child(body)),
            )
        }
    };
    let run = |action: &Cb| {
        let action = Rc::clone(action);
        move |window: &mut Window, cx: &mut App| action(window, cx)
    };
    let go = |route: Route| {
        let navigate = Rc::clone(&actions.navigate);
        move |window: &mut Window, cx: &mut App| navigate(route, window, cx)
    };
    let focus = |direction: Direction| {
        let move_focus = Rc::clone(&actions.move_focus);
        move |window: &mut Window, cx: &mut App| move_focus(direction, window, cx)
    };
    let (home, library, search, account) = (
        go(Route::Home),
        go(Route::Library),
        go(Route::Search),
        go(Route::Account),
    );
    // ⌘, (Settings…) is the Account destination too.
    let settings = go(Route::Account);
    let (back, forward) = (run(&actions.go_back), run(&actions.go_forward));
    let (up, down, left, right) = (
        focus(Direction::Up),
        focus(Direction::Down),
        focus(Direction::Left),
        focus(Direction::Right),
    );
    let pointer_used = run(&actions.pointer_used);
    let toggle_palette = Rc::clone(&actions.palette);
    if frame.palette.is_none() {
        ui.focus.palette_shown.replace(None);
    }
    if !matches!(&frame.page, Page::Account(account) if account.layout.shows_sections()) {
        ui.focus.account_nav_shown.take();
    }
    // What is laid over the menu takes presses, so it lights under the pointer.
    let overlay = theme::hovering(|| match (&frame.palette, &frame.page) {
        (Some(palette), _) => Some(library_view::palette(palette, ui, cx)),
        (None, Page::Game(game)) => game_view::launch_options(game, ui, cx),
        (None, Page::Account(account)) => account_view::dialog(account, ui, cx),
        _ => None,
    });
    // Couch mode's prompt over Home is the top layer while it is open.
    let overlay = if frame.couch_leave {
        Some(couch_prompt(ui, cx))
    } else {
        overlay
    };
    // The page, the strip over it, and the open account menu over both: painted in that order,
    // prepainted (and so read) strip first, then the menu, then the page.
    let mut layers = vec![content.into_any_element(), strip.into_any_element()];
    let mut read_first = vec![1];
    layers.extend(ui.ring.strip_faded.then(|| faded_strip(frame, ui)));
    if let Some(menu) = menu {
        layers.push(account_menu_dismiss(&actions.activate));
        read_first.push(layers.len());
        layers.push(menu);
    }
    let layers = div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .with_dynamic_prepaint_order({
            let rest = (0..layers.len()).filter(|layer| !read_first.contains(layer));
            let order: Vec<usize> = read_first.iter().copied().chain(rest).collect();
            move |_, _| order.iter().copied().collect()
        })
        .children(layers);
    div()
        .size_full()
        .relative()
        .key_context(FRAME_CONTEXT)
        .on_action(move |_: &TogglePalette, window, cx| {
            toggle_palette(PaletteCommand::Toggle, window, cx)
        })
        .when_some(continue_with(frame), |root, id| {
            let activate = Rc::clone(&actions.activate);
            root.on_action(move |_: &ContinuePlaying, window, cx| activate(id, window, cx))
        })
        .on_action(move |_: &GoHome, window, cx| home(window, cx))
        .on_action(move |_: &GoLibrary, window, cx| library(window, cx))
        .on_action(move |_: &GoSearch, window, cx| {
            // ⌘3: the strip's search field takes focus (Return there opens the palette).
            let field = Button::focus_handle_for(elements::FRAME_SEARCH, cx);
            window.focus(&field, cx);
        })
        .on_action(move |_: &FindGames, window, cx| {
            // ⌘F, File > Search…: as ⌘3.
            let field = Button::focus_handle_for(elements::FRAME_SEARCH, cx);
            window.focus(&field, cx);
        })
        .on_action(move |_: &GoSearchPage, window, cx| search(window, cx))
        .on_action(move |_: &GoAccount, window, cx| account(window, cx))
        .on_action(move |_: &OpenSettings, window, cx| settings(window, cx))
        .on_action(move |_: &GoBack, window, cx| back(window, cx))
        .on_action(move |_: &GoForward, window, cx| forward(window, cx))
        .on_action(move |_: &FocusUp, window, cx| up(window, cx))
        .on_action(move |_: &FocusDown, window, cx| down(window, cx))
        .on_action(move |_: &FocusLeft, window, cx| left(window, cx))
        .on_action(move |_: &FocusRight, window, cx| right(window, cx))
        .when(ui.chrome.tap_blurs, |root| {
            root.capture_any_mouse_down(|_, window, cx| window.blur(cx))
        })
        .when(ui.ring.visible, |root| {
            root.capture_any_mouse_down(move |_, window, cx| pointer_used(window, cx))
        })
        .child(layers)
        .children(overlay)
        .children(
            frame
                .summary
                .as_ref()
                .map(|summary| theme::hovering(|| loader_view::summary(summary, ui, cx))),
        )
        .children(
            frame
                .toast
                .as_ref()
                .map(|toast| theme::hovering(|| loader_view::toast(toast, ui, cx))),
        )
        .into_any_element()
}

/// The TV form's strip while focus is down the page (§4): the lit destination's name alone,
/// where the strip's destinations sit, on the strip's own surface fading into the page.
fn faded_strip(frame: &Frame, ui: &Ui) -> AnyElement {
    let (left, _) = page_inset(ui);
    let pointer_used = Rc::clone(&ui.actions.pointer_used);
    div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(strip_height(ui))
        // The strip under it is drawn as nothing: a mouse in Couch mode does not press it there.
        .block_mouse_except_scroll()
        // The frame's root does not hear a press here: the ring a controller left goes, as anywhere.
        .when(ui.ring.visible, |strip| {
            strip.capture_any_mouse_down(move |_, window, cx| pointer_used(window, cx))
        })
        .pt(ui.chrome.safe_area.top)
        .pl(left)
        .flex()
        .items_center()
        // From the top (opaque) to the strip's foot (clear): 0° runs bottom to top.
        .bg(gpui::linear_gradient(
            0.0,
            gpui::linear_color_stop(theme::clear(tokens::SURF_CANVAS), 0.0),
            gpui::linear_color_stop(color(tokens::SURF_CANVAS), 1.0),
        ))
        .child(theme::type_role(
            theme::TypeRole::GlassKicker,
            frame.route.destination().label().to_owned(),
        ))
        .into_any_element()
}

/// A page's title, the type scale's first heading.
fn page_title(title: impl Into<SharedString>) -> gpui::Div {
    theme::type_role(theme::TypeRole::PageTitle, title)
}

/// What a screen reader says where the focus rests in a session, on the picture (#493): that a
/// session is on screen, whether the game has the keyboard and mouse (a controller is its own, also
/// while those are released), and the shortcut that goes on from there.
/// None while something else has the focus or says it: the loader, a failure's card, a game
/// switch's scene, the open menu.
fn picture_words(screen: &Session) -> Option<String> {
    use crate::model::hud::Level;
    use crate::platform::keys::{shown, Chord};
    let hud = screen.hud.as_ref()?;
    if screen.loader.is_some()
        || screen.failure.is_some()
        || hud.swap.is_some()
        || matches!(hud.level, Level::Bar | Level::Shelf)
    {
        return None;
    }
    Some(if screen.captured {
        format!("Input captured. {} releases it.", shown(Chord::Release))
    } else {
        format!(
            "Playing {}. The game does not have the keyboard and mouse. {} opens the session menu.",
            screen.app_name,
            shown(Chord::HudSummon)
        )
    })
}

/// Just after a capture: what releases it, one line on glass at the picture's top edge, fading in
/// (at once under reduced motion: gpui draws a one-shot at its end). The model drops it after
/// `RELEASE_HINT_MS`, leaving the picture with no chrome (§6); the Stream menu keeps the chord.
/// Kit `KeyboardShortcutLabel`; it takes no clicks (none reach the UI while captured).
fn release_hint() -> AnyElement {
    div()
        .absolute()
        .top(len(tokens::S4))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .with_animation(
            "capture-hint.fade",
            gpui::Animation::new(theme::ms(tokens::DUR_FADE)).with_easing(theme::ease_out()),
            // Glass over the picture (the system backdrop blurs the stream behind it), faded
            // with its line: GPUI's `opacity` does not reach the glass (`theme::glass_faded`).
            |host, delta| {
                host.child(
                    theme::glass_faded(
                        theme::GlassLevel::Surface,
                        gpui::Corners::all(len(tokens::R_PILL)),
                        delta,
                    )
                    .flex()
                    .flex_row()
                    .gap(len(tokens::S3))
                    .id("capture-hint")
                    .role(gpui::Role::Status)
                    .aria_label(
                        "Input captured. Control Option Shift Z releases it; Control Option Shift Q \
                         opens the session menu.",
                    )
                    .flex_none()
                    .items_center()
                    .px(len(tokens::S4))
                    .py(len(tokens::S2))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(len(tokens::S3))
                            .opacity(delta)
                            .child(small("Input captured ·"))
                            .child(KeyboardShortcutLabel::new(release_chord()))
                            .child(small("releases ·"))
                            .child(KeyboardShortcutLabel::new(summon_chord()))
                            .child(small("menu")),
                    ),
                )
            },
        )
        .into_any_element()
}

/// The snapshots' picture: a fake frame (the stream's aspect, one token colour) fitted into the
/// room the HUD leaves, on the letterbox, as the video layer is in the app.
fn fake_frame(room: SessionRoom) -> impl IntoElement {
    canvas(
        |_, _, _| (),
        move |bounds, (), window, _| {
            let region = crate::view::rect(bounds);
            let fitted = crate::model::room::fitted_box(region, room.stream, room.frame.insets);
            let picture = crate::model::room::picture_in(fitted, room.stream);
            window.paint_quad(gpui::fill(bounds, color(tokens::VIDEO_LETTERBOX)));
            window.paint_quad(gpui::fill(
                crate::view::bounds(picture),
                color(tokens::COVER_CYAN_B),
            ));
        },
    )
    .size_full()
}

fn session(screen: &Session, ui: &Ui, cx: &mut App) -> AnyElement {
    if let Some(card) = &screen.failure {
        return div()
            .size_full()
            .relative()
            .child(loader_view::failure(screen, card, ui, cx))
            .into_any_element();
    }
    let actions = &ui.actions;
    // The video region: no GPUI fill, so the layer below shows through (scaled by the platform
    // into the room the HUD leaves, `model::room`). Without a layer (snapshots) a fake frame
    // stands in for it, fitted the same way, on the letterbox.
    let picture: AnyElement = match actions.place_video.clone() {
        Some(place) => canvas(
            move |bounds, window, _| place(bounds, window),
            |_, _, _, _| {},
        )
        .size_full()
        .into_any_element(),
        None => fake_frame(screen.room).into_any_element(),
    };
    // The split layout (a half-folded iPhone Duo, or the person's setting on a phone): the
    // picture takes the part above the fold only, so the video view (and its surface) is placed
    // and sized there (`model::touch`).
    let split = screen.touch.as_ref().and_then(|touch| {
        touch
            .split
            .map(|split| (split.video, touch_view::origin(touch, ui.chrome.safe_area)))
    });
    // Split, the HUD itself is drawn in the pad's pane (`model::touch::SessionSplit`).
    let pad_pane = screen.touch.as_ref().and_then(|touch| {
        touch
            .split
            .map(|split| (split.pad, touch_view::origin(touch, ui.chrome.safe_area)))
    });
    let picture: AnyElement = match split {
        Some((video, origin)) => div()
            .absolute()
            .left(px((video.x - origin.0) as f32))
            .top(px((video.y - origin.1) as f32))
            .w(px(video.width as f32))
            .h(px(video.height as f32))
            .child(picture)
            .into_any_element(),
        None => picture,
    };
    // A primary click on the picture captures input. The overlay sits above this region and
    // blocks the mouse for what is behind it (`block_mouse_except_scroll` below): gpui runs a
    // mouse-down listener for every hovered hitbox, not only the topmost, so without that a click
    // on End session also engaged here, hid the overlay and never ended the session. While
    // captured no click reaches the UI at all: the event monitor routes them to the game first
    // (`macos_input.rs`).
    let engage = Rc::clone(&actions.engage);
    let words = picture_words(screen);
    let region = div()
        .id(elements::SESSION_VIDEO)
        .role(gpui::Role::Video)
        .aria_label(screen.app_name.clone())
        .accessibility_id(elements::SESSION_VIDEO)
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .on_mouse_down(MouseButton::Left, move |_, window, cx| engage(window, cx))
        // Off the desktop the picture itself takes focus when nothing over it does (a TV's
        // remote has no pointer, and the HUD may be hidden at rest): the session's keys (the
        // remote's Menu and Play/Pause, `keys::session_menu_keys`) then reach its context.
        // So it is in the browser too (`desktop_window` is the Mac's, Linux's and Windows').
        // In a desktop window a click on the picture is the game's and leaves the focus where
        // it is, and the picture is no stop for a screen reader: its focus stands on a place of no
        // size in it, for a frame that draws nothing else the focus is on (`view::ring`). The
        // session's shortcuts reach its context from there. That place says where the person is
        // (`picture_words`), and offers no press.
        .map(|region| {
            let focus = Button::focus_handle_for(elements::SESSION_VIDEO, cx);
            if !crate::platform::desktop_window() || ui.chrome.tap_blurs {
                let region = region.track_focus(&focus);
                match words.filter(|_| crate::platform::keys::chords_shown()) {
                    Some(words) => region.aria_description(words),
                    None => region,
                }
            } else {
                let place = div().absolute().size_0().track_focus(&focus);
                region.child(match words {
                    Some(words) => place
                        .id(elements::SESSION_PLACE)
                        .role(gpui::Role::Group)
                        .aria_label(words)
                        .accessibility_id(elements::SESSION_PLACE)
                        .into_any_element(),
                    None => place.into_any_element(),
                })
            }
        })
        .child(picture);
    // Before core has a session there is no picture to place (core's launch resets the surface,
    // and the shell attaches one after that).
    if let (Some(view), PENDING_PHASE) = (&screen.loader, screen.phase.as_str()) {
        return div()
            .size_full()
            .relative()
            .child(loader_view::loader(screen, view, ui, cx))
            .into_any_element();
    }
    // The loader covers the picture until the handoff: the layer is already attached under it,
    // so the first frame replaces the loader with nothing in between.
    if let Some(view) = &screen.loader {
        return div()
            .size_full()
            .relative()
            .child(region)
            .child(loader_view::loader(screen, view, ui, cx))
            .into_any_element();
    }
    // The HUD (U8): nothing over the picture while input is captured but the alerts; the release
    // chord shows at the picture's edge for a moment after a capture (`release_hint`).
    div()
        .size_full()
        .relative()
        .child(region)
        // The loader's stage fading out over the first frames (no hard cut, §1.2).
        .children(
            screen
                .cues
                .handoff
                .then(|| loader_view::handoff(screen, ui)),
        )
        // Released in a window (macOS): the strip along the top that drags the window. Over the
        // picture (a press there would capture input) and under everything drawn over it (the
        // HUD on any dock, its alerts, hints and notices), so a press on those stays theirs; the
        // traffic lights are the window's own, over all of it.
        .children(
            (crate::platform::desktop_window()
                && crate::model::hud::title_drag(
                    screen.captured,
                    screen.cues.bar_hidden,
                    screen.loader.is_some(),
                    screen.failure.is_some(),
                ))
            .then(|| {
                title_bar(div().id("session.title-bar"))
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(len(tokens::TOPBAR_H))
            }),
        )
        // Touch (phones and tablets): the on-screen pad and direct touch, under the HUD.
        .children(screen.touch.as_ref().zip(actions.touch.as_ref()).map(
            |(touch, touch_actions)| {
                touch_view::layer(touch, touch_actions, ui.chrome.safe_area, cx)
            },
        ))
        // What is drawn over the picture: the HUD and its alerts, and the release chord. In a
        // desktop window the picture's edges are the window's; elsewhere the picture fills the
        // screen (`render_screen`) and these keep inside its safe area (a TV's overscan margins,
        // the notch and the home indicator).
        .child(
            safe_overlay(ui)
                // Just captured: the release chord, at the picture's top edge for a moment.
                .children(screen.cues.release_hint.then(release_hint))
                .children(
                    screen
                        .hud
                        .as_ref()
                        .filter(|_| split.is_none())
                        .map(|hud| hud_view::layer(screen, hud, hud_view::Parts::All, ui, cx)),
                ),
        )
        // Split: the alerts and the swap's scene stay with the stream, above the fold; the HUD
        // rests in the pad's pane, as part of the controller.
        .children(
            screen
                .hud
                .as_ref()
                .zip(split)
                .map(|(hud, (video, origin))| {
                    // The stream's half is inside the safe area already (`model::touch::session_split`).
                    div()
                        .absolute()
                        .left(px((video.x - origin.0) as f32))
                        .top(px((video.y - origin.1) as f32))
                        .w(px(video.width as f32))
                        .h(px(video.height as f32))
                        .child(hud_view::layer(
                            screen,
                            hud,
                            hud_view::Parts::Picture,
                            ui,
                            cx,
                        ))
                }),
        )
        // Split: the HUD on the pad pane's top edge, just under the fold, over the pad's layer
        // (the pad's panel keeps that strip clear, `SessionSplit::panel`).
        .children(
            screen
                .hud
                .as_ref()
                .zip(pad_pane)
                .map(|(hud, (pane, origin))| {
                    div()
                        .absolute()
                        .left(px((pane.x - origin.0) as f32))
                        .top(px((pane.y - origin.1) as f32))
                        .w(px(pane.width as f32))
                        .h(px(pane.height as f32))
                        .child(hud_view::layer(
                            screen,
                            hud,
                            hud_view::Parts::Docked,
                            ui,
                            cx,
                        ))
                }),
        )
        .into_any_element()
}

/// The box the session's overlays are laid in: the whole region in a desktop window, else the
/// region less the safe area, so nothing drawn over the full-bleed picture falls in a TV's
/// overscan or under the notch.
fn safe_overlay(ui: &Ui) -> gpui::Div {
    let safe = overlay_safe(ui.form, ui.chrome.safe_area);
    div()
        .absolute()
        .top(safe.top)
        .left(safe.left)
        .right(safe.right)
        .bottom(safe.bottom)
}

/// How far in from each edge of the full-bleed region the session's overlays keep (window
/// points, at the frame's layout): nothing in a desktop window; the TV form's overscan margins
/// on a TV; elsewhere the safe area (`safe_area`). The model sizes the picture's room for the HUD
/// by it (`AppModel::set_overlay_safe`); read after the frame's layout is set. A phone's or a pad's
/// form in a desktop build is a test's, and keeps the safe area it was given.
pub fn overlay_safe(form: Form, safe_area: Edges<Pixels>) -> Edges<Pixels> {
    if crate::platform::desktop_window() && !matches!(form, Form::Phone | Form::Pad) {
        Edges::default()
    } else if form == Form::Tv {
        // The whole overscan margin (80 / 60 pt on the TV canvas, §3.1): the chrome's safe area
        // is that less the page's own padding, which a session has none of.
        use crate::design::tv_points;
        let side = len(tv_points(tokens::FORM_TV.pad_side));
        let top = len(tv_points(tokens::FORM_TV.pad_top));
        Edges {
            top,
            right: side,
            bottom: top,
            left: side,
        }
    } else {
        safe_area
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where a key goes with nothing focused is a control that the session's screen has: the loader's,
    /// its card's, the open menu's, or the picture.
    #[test]
    fn a_sessions_keys_start_at_a_control_it_has() {
        let mut seen = std::collections::BTreeSet::new();
        for fixture in crate::fixtures::all() {
            let screen = &fixture.screen;
            let Screen::Session(session) = screen else {
                continue;
            };
            let keys = Keys::of(screen).expect("a session has one");
            assert!(
                crate::elements::elements(screen)
                    .iter()
                    .any(|element| element.id == keys.control.as_ref()),
                "{}: {} is not there",
                fixture.name,
                keys.control
            );
            let rest = keys.control == elements::SESSION_VIDEO;
            assert_eq!(
                keys.tab, !rest,
                "{}: Tab is the game's at rest",
                fixture.name
            );
            seen.insert((session.loader.is_some(), session.failure.is_some(), rest));
        }
        assert_eq!(
            seen.len(),
            4,
            "a loader, a card, a menu and a rest: {seen:?}"
        );
    }

    /// The place where the focus rests in a session says where the person is, and only then (#493).
    #[test]
    fn the_picture_says_where_the_person_is_while_the_focus_rests_on_it() {
        use crate::model::hud::Level;
        use crate::platform::keys::{shown, Chord};
        let mut seen = std::collections::BTreeSet::new();
        for fixture in crate::fixtures::all() {
            let name = fixture.name;
            let Screen::Session(session) = &fixture.screen else {
                continue;
            };
            let words = picture_words(session);
            let open = session
                .hud
                .as_ref()
                .is_some_and(|hud| matches!(hud.level, Level::Bar | Level::Shelf));
            let switching = session.hud.as_ref().is_some_and(|hud| hud.swap.is_some());
            let covered = session.loader.is_some() || session.failure.is_some();
            if open || switching || covered || session.hud.is_none() {
                assert_eq!(words, None, "{name}");
                seen.insert(match (covered, switching, open) {
                    (true, ..) => "covered",
                    (_, true, _) => "a switch",
                    (.., true) => "the menu",
                    _ => "no menu yet",
                });
                continue;
            }
            let words = words.unwrap_or_else(|| panic!("{name}: words"));
            let (says, chord) = if session.captured {
                ("Input captured.", Chord::Release)
            } else {
                ("does not have the keyboard and mouse.", Chord::HudSummon)
            };
            assert!(words.contains(says), "{name}: {words}");
            assert!(words.contains(shown(chord)), "{name}: {words}");
            assert_eq!(
                words.contains(&session.app_name),
                !session.captured,
                "{name}: {words}"
            );
            seen.insert(if session.captured {
                "captured"
            } else {
                "at rest"
            });
        }
        for case in ["covered", "a switch", "the menu", "captured", "at rest"] {
            assert!(seen.contains(case), "no fixture is {case}: {seen:?}");
        }
    }

    /// A focus that is on nothing drawn is given a place on a session that plays, and the place
    /// is a control its frame draws: the open menu's, and at rest the picture, also where the
    /// frame draws the bar's Menu button. No place under a loader, a card or the on-screen
    /// keyboard, while the game has the input, or while a game switch shows its scene.
    #[test]
    fn a_lost_focus_has_a_place_on_a_session_that_plays() {
        use crate::model::hud::Level;
        let mut screens: Vec<(String, Screen)> = crate::fixtures::all()
            .into_iter()
            .map(|fixture| (fixture.name.to_owned(), fixture.screen))
            .collect();
        // The bar hidden at rest, with the input released: every resting session once more
        // with nothing of its bar drawn.
        let hidden: Vec<(String, Screen)> = screens
            .iter()
            .filter_map(|(name, screen)| {
                let Screen::Session(session) = screen else {
                    return None;
                };
                let mut session = session.clone();
                let hud = session.hud.as_mut()?;
                if hud.level != Level::Pill || hud.swap.is_some() || session.captured {
                    return None;
                }
                hud.level = Level::Hidden;
                Some((format!("{name}, its bar hidden"), Screen::Session(session)))
            })
            .collect();
        assert!(!hidden.is_empty(), "a session at rest");
        screens.extend(hidden);
        let mut seen = std::collections::BTreeSet::new();
        for (name, screen) in &screens {
            let place = Keys::place(screen, false);
            let Screen::Session(session) = screen else {
                assert_eq!(place, None, "{name}: no session");
                continue;
            };
            assert_eq!(
                Keys::place(screen, true),
                None,
                "{name}: under the on-screen keyboard"
            );
            let (loader, card) = (session.loader.is_some(), session.failure.is_some());
            let switching = session.hud.as_ref().is_some_and(|hud| hud.swap.is_some());
            if loader || card || session.captured || switching {
                assert_eq!(place, None, "{name}");
                seen.insert(match (loader, card, session.captured) {
                    (true, ..) => "a loader",
                    (_, true, _) => "a card",
                    (.., true) => "a captured game",
                    _ => "a switch",
                });
                continue;
            }
            let place = place.unwrap_or_else(|| panic!("{name}: a place"));
            let drawn = |id: &str| {
                crate::elements::elements(screen)
                    .iter()
                    .any(|element| element.id == id)
            };
            assert!(drawn(&place), "{name}: {place} is drawn");
            let menu = session
                .hud
                .as_ref()
                .is_some_and(|hud| matches!(hud.level, Level::Bar | Level::Shelf));
            seen.insert(match (menu, drawn(elements::HUD_MENU)) {
                (true, _) => {
                    assert!(place.starts_with(elements::HUD_TAB_PREFIX), "{name}");
                    "the menu"
                }
                // Not the Menu button, which this frame draws.
                (false, true) => {
                    assert_eq!(place, elements::SESSION_VIDEO, "{name}");
                    "the picture, beside the Menu button"
                }
                (false, false) => {
                    assert_eq!(place, elements::SESSION_VIDEO, "{name}");
                    "the picture, the bar hidden"
                }
            });
        }
        let all = [
            "a loader",
            "a card",
            "a captured game",
            "a switch",
            "the menu",
            "the picture, beside the Menu button",
            "the picture, the bar hidden",
        ];
        assert_eq!(seen.into_iter().collect::<Vec<_>>(), {
            let mut all = all.to_vec();
            all.sort_unstable();
            all
        });
    }

    /// The add-server and sign-in fields carry the native roles password managers look for: a
    /// URL field, an email field and a secure field (`AXSecureTextField` on macOS).
    #[test]
    fn form_fields_have_password_manager_roles() {
        let role = |id: &str| {
            let (kind, password) = field_content(id);
            kind.native_role(password)
        };
        assert_eq!(role(elements::ADD_SERVER_ADDRESS), gpui::Role::UrlInput);
        assert_eq!(role(elements::SIGN_IN_EMAIL), gpui::Role::EmailInput);
        assert_eq!(role(elements::SIGN_IN_PASSWORD), gpui::Role::PasswordInput);
    }

    /// Every session shortcut is bound and has a Stream (or View) menu item by its name; outside
    /// a session each of them is disabled and the menu says why first.
    #[test]
    fn every_hud_shortcut_has_a_menu_item() {
        for os in DESKTOPS {
            hud_shortcuts_have_menu_items(os);
        }
    }

    fn hud_shortcuts_have_menu_items(os: Os) {
        let bindings = bindings_on(os);
        let items = |in_session: bool| -> Vec<(String, bool)> {
            menus(MenuState {
                in_session,
                ..MenuState::blank(crate::device::Form::Mac)
            })
            .into_iter()
            .flat_map(|menu| menu.items)
            .filter_map(|item| match item {
                gpui::MenuItem::Action { name, disabled, .. } => Some((name.to_string(), disabled)),
                _ => None,
            })
            .collect()
        };
        let live = items(true);
        let idle = items(false);
        for (chord, name) in STREAM_SHORTCUTS {
            let keys = keys::keystroke(*chord, os).unwrap();
            assert!(
                bindings.iter().any(|(bound, _)| *bound == keys),
                "{keys} is not bound on {os:?}"
            );
            assert!(
                live.iter()
                    .any(|(item, disabled)| item == name && !disabled),
                "{name} has no enabled item in a session"
            );
            let off = idle.iter().find(|(item, _)| item == name);
            let fullscreen = *chord == Chord::Fullscreen;
            assert!(
                off.is_some_and(|(_, disabled)| *disabled != fullscreen),
                "{name}"
            );
        }
        assert!(idle
            .iter()
            .any(|(name, disabled)| name == "Quit Photon" && !disabled));
        assert!(idle
            .iter()
            .any(|(name, disabled)| name == NO_SESSION_ITEM && *disabled));
        // The note is bound to no action with a key, so the menu shows no shortcut beside it.
        let note = menus(MenuState::blank(crate::device::Form::Mac))
            .into_iter()
            .flat_map(|menu| menu.items)
            .find_map(|item| match item {
                gpui::MenuItem::Action { name, action, .. } if name == NO_SESSION_ITEM => {
                    Some(action.name().to_owned())
                }
                _ => None,
            })
            .expect("the note");
        assert!(note.ends_with("NoSessionNote"), "{note}");
        assert!(!bindings.iter().any(|(_, action)| action == "NoSessionNote"));
    }

    /// The desktops, whose chords every menu item shows (a TV, phone or pad shows none).
    const DESKTOPS: [Os; 3] = [Os::MacOs, Os::Linux, Os::Windows];

    /// `keystroke` spelt as `platform::keys` writes it, the same on every target: the platform
    /// modifier is `cmd`. GPUI's own `Keystroke::unparse` spells it for the target it was built
    /// for (`cmd` on macOS, `super` on Linux, `win` on Windows), so a Mac chord checked on Linux
    /// would read `super-q` against the chord map's `cmd-q`.
    fn spelled(keystroke: &gpui::Keystroke) -> String {
        let modifiers = &keystroke.modifiers;
        let mut keys = String::new();
        for (on, name) in [
            (modifiers.function, "fn-"),
            (modifiers.control, "ctrl-"),
            (modifiers.alt, "alt-"),
            (modifiers.platform, "cmd-"),
            (modifiers.shift, "shift-"),
        ] {
            if on {
                keys.push_str(name);
            }
        }
        keys.push_str(&keystroke.key);
        keys
    }

    /// Every binding `key_bindings` registers on `os`, in its order: (keys, action's short name),
    /// the keys [`spelled`] as the chord map writes them.
    fn bindings_on(os: Os) -> Vec<(String, String)> {
        let bindings: Vec<(String, String)> = key_bindings(os)
            .iter()
            .map(|binding| {
                let keys: Vec<String> = binding
                    .keystrokes()
                    .iter()
                    .map(|keystroke| spelled(keystroke.inner()))
                    .collect();
                let action = binding.action().name();
                (
                    keys.join(" "),
                    action.rsplit("::").next().unwrap().to_owned(),
                )
            })
            .collect();
        assert!(bindings.len() >= 40, "{bindings:?}");
        bindings
    }

    /// Every binding on the Mac.
    fn all_bindings() -> Vec<(String, String)> {
        bindings_on(Os::MacOs)
    }

    /// A command, not a control's own key (Return, Escape, the arrows, Tab and Shift-Tab in the
    /// palette): a modifier other than Shift, Shift-S (Stats), or a function key (F11).
    fn is_chord(keys: &str) -> bool {
        keys.contains("cmd-")
            || keys.contains("ctrl-")
            || keys.contains("alt-")
            || keys == "shift-s"
            || keys == "f11"
    }

    /// The chords `key_bindings` registers on `os`: (keys, action).
    fn chords_on(os: Os) -> Vec<(String, String)> {
        bindings_on(os)
            .into_iter()
            .filter(|(keys, _)| is_chord(keys))
            .collect()
    }

    /// The Mac binds exactly what it bound before the platform layer: the same keys, actions and
    /// order (no change on macOS).
    #[test]
    fn the_mac_binds_what_it_did() {
        let keys: Vec<String> = all_bindings().into_iter().map(|(keys, _)| keys).collect();
        assert_eq!(
            keys,
            [
                "enter",
                "escape",
                "escape",
                "cmd-q",
                "cmd-h",
                "alt-cmd-h",
                "cmd-m",
                "cmd-z",
                "cmd-x",
                "cmd-c",
                "cmd-v",
                "cmd-a",
                "cmd-1",
                "cmd-2",
                "cmd-3",
                "cmd-4",
                "cmd-k",
                "cmd-[",
                "escape",
                "cmd-]",
                "cmd-,",
                "cmd-f",
                "up",
                "down",
                "left",
                "right",
                "escape",
                "up",
                "down",
                "enter",
                "cmd-enter",
                "escape",
                "cmd-k",
                "tab",
                "shift-tab",
                "escape",
                "up",
                "down",
                "left",
                "right",
                "ctrl-alt-shift-q",
                "ctrl-alt-shift-z",
                "shift-s",
                "ctrl-cmd-f",
                "ctrl-cmd-c",
                "up",
                "down",
                "left",
                "right",
                "enter",
                "escape",
                "backspace",
                "tab",
                "escape",
                "up",
                "down",
                "left",
                "right",
            ]
        );
    }

    /// Every action with a shortcut is said to repeat with a held key or to act once
    /// ([`toggles`]): a new one is in neither list, and this fails until it is.
    #[test]
    fn every_shortcut_says_whether_it_repeats() {
        // A repeat does what the press did once more, or finds nothing left to do.
        const REPEATS: &[&str] = &[
            "Submit",
            "Cancel",
            "Quit",
            "Hide",
            "HideOthers",
            "Minimize",
            "EditUndo",
            "EditCut",
            "EditCopy",
            "EditPaste",
            "EditSelectAll",
            "GoHome",
            "GoLibrary",
            "GoSearch",
            "GoAccount",
            "GoBack",
            "GoForward",
            "OpenSettings",
            "FindGames",
            "FocusUp",
            "FocusDown",
            "FocusLeft",
            "FocusRight",
            "ClearSearch",
            "PaletteUp",
            "PaletteDown",
            "PaletteRun",
            "PalettePlay",
            "PaletteClose",
            "KeyboardUp",
            "KeyboardDown",
            "KeyboardLeft",
            "KeyboardRight",
            "KeyboardPress",
            "KeyboardClose",
            "KeyboardDelete",
            "KeyboardDone",
        ];
        let short =
            |action: &dyn gpui::Action| action.name().rsplit("::").next().unwrap().to_owned();
        let once: Vec<String> = toggles()
            .iter()
            .map(|action| short(action.as_ref()))
            .collect();
        for os in Os::ALL {
            for binding in key_bindings(os) {
                let name = short(binding.action());
                assert!(
                    once.contains(&name) != REPEATS.contains(&name.as_str()),
                    "{os:?}: {name} is in one of the two lists"
                );
            }
        }
        for name in REPEATS {
            assert!(
                !name.starts_with("Toggle"),
                "{name} turns something on and off"
            );
        }
    }

    /// Issue #121: every Escape binding has a context. With nothing focused, Escape reaches the
    /// window root with an empty context stack and no binding takes it: the palette's fallback is
    /// a keystroke observer on the view (`view::install_palette_escape`), not a contextless
    /// binding whose handler would need to know where the key came from.
    #[test]
    fn escape_is_bound_only_inside_a_context() {
        for os in Os::ALL {
            for binding in key_bindings(os) {
                let keys: Vec<String> = binding
                    .keystrokes()
                    .iter()
                    .map(|keystroke| keystroke.unparse())
                    .collect();
                if keys == ["escape"] {
                    assert!(
                        binding.predicate().is_some(),
                        "{os:?}: {} is bound to Escape with no context",
                        binding.action().name()
                    );
                }
            }
        }
    }

    /// On an Apple TV the remote's Menu (`escape`) and Play/Pause (`space`) summon the session
    /// menu, and Play/Pause closes it from inside; the HUD's Escape stays its own Cancel (the
    /// shelf, then the bar). The Mac binds neither: its Escape is the game's.
    #[test]
    fn the_remote_summons_the_session_menu_on_a_tv() {
        let summons = |os: Os, keys: &str, context: &str| {
            key_bindings(os).iter().any(|binding| {
                binding.action().name().ends_with("HudSummon")
                    && binding
                        .keystrokes()
                        .iter()
                        .map(|keystroke| keystroke.unparse())
                        .collect::<Vec<_>>()
                        .join(" ")
                        == keys
                    && binding
                        .predicate()
                        .is_some_and(|predicate| predicate.to_string() == context)
            })
        };
        assert!(summons(Os::TvOs, "escape", SESSION_CONTEXT));
        assert!(summons(Os::TvOs, "space", SESSION_CONTEXT));
        assert!(summons(Os::TvOs, "space", HUD_CONTEXT));
        assert!(
            !summons(Os::TvOs, "escape", HUD_CONTEXT),
            "the HUD's Escape is Cancel"
        );
        assert!(summons(Os::IOs, "escape", SESSION_CONTEXT));
        for os in [Os::MacOs, Os::Linux, Os::Windows] {
            assert!(!summons(os, "escape", SESSION_CONTEXT), "{os:?}");
            assert!(!summons(os, "space", SESSION_CONTEXT), "{os:?}");
        }
    }

    /// Off the Mac every chord the Mac binds is bound too, through the platform layer's map,
    /// except the Mac's own app and window keys (Hide, Hide Others, Minimize).
    #[test]
    fn linux_and_windows_bind_the_macs_chords_mapped() {
        let mac = all_bindings();
        for os in [Os::Linux, Os::Windows] {
            let theirs = bindings_on(os);
            let unbound = ["Hide", "HideOthers", "Minimize"];
            assert_eq!(
                theirs.len() + unbound.len(),
                mac.len(),
                "{os:?}: {theirs:?}"
            );
            assert!(theirs.iter().all(|(keys, _)| !keys.contains("cmd")));
            for (_, action) in &mac {
                assert!(
                    unbound.contains(&action.as_str())
                        || theirs.iter().any(|(_, bound)| bound == action),
                    "{action} on {os:?}"
                );
            }
        }
        let linux = bindings_on(Os::Linux);
        let on = |action: &str| {
            linux
                .iter()
                .find(|(_, bound)| bound == action)
                .map(|(keys, _)| keys.as_str())
        };
        assert_eq!(on("TogglePalette"), Some("ctrl-k"));
        assert_eq!(on("ToggleFullscreen"), Some("f11"));
        assert_eq!(on("GoBack"), Some("alt-left"));
        assert_eq!(on("Quit"), Some("ctrl-q"));
        assert_eq!(on("HudCapture"), Some("ctrl-alt-shift-z"));
    }

    /// A menu item shows the keys of its action's first binding: for every item whose action is
    /// bound, that first binding is its chord (not Escape or an arrow), and the action has one
    /// chord only, so the menu shows the key that works.
    #[test]
    fn every_menu_item_shows_the_chord_it_is_bound_to() {
        for os in DESKTOPS {
            menu_items_show_their_chords(os);
        }
    }

    fn menu_items_show_their_chords(os: Os) {
        let bindings = bindings_on(os);
        let mut checked = 0;
        for state in menu_states() {
            for (menu, name, action, _, _) in menu_items(state) {
                let keys: Vec<&str> = bindings
                    .iter()
                    .filter(|(_, bound)| *bound == action)
                    .map(|(keys, _)| keys.as_str())
                    .collect();
                let Some(first) = keys.first() else {
                    continue;
                };
                assert!(
                    is_chord(first),
                    "{os:?}: {menu} > {name} would show {first}"
                );
                assert!(
                    keys.iter().filter(|k| is_chord(k)).all(|k| k == first),
                    "{os:?}: {menu} > {name} has two chords: {keys:?}"
                );
                checked += 1;
            }
        }
        // The Mac binds Hide, Hide Others and Minimize too (the other desktops leave them out).
        let least = if os == Os::MacOs { 36 } else { 30 };
        assert!(checked >= least, "{os:?}: {checked} items checked");
    }

    /// Every menu item in `state`: (menu, item, action's short name, disabled, checked).
    fn menu_items(state: MenuState) -> Vec<(String, String, String, bool, bool)> {
        menus(state)
            .into_iter()
            .flat_map(|menu| {
                let menu_name = menu.name.to_string();
                menu.items.into_iter().filter_map(move |item| match item {
                    gpui::MenuItem::Action {
                        name,
                        action,
                        disabled,
                        checked,
                        ..
                    } => Some((
                        menu_name.clone(),
                        name.to_string(),
                        action.name().rsplit("::").next().unwrap().to_owned(),
                        disabled,
                        checked,
                    )),
                    _ => None,
                })
            })
            .collect()
    }

    fn menu_states() -> Vec<MenuState> {
        let mut states = vec![
            MenuState::blank(crate::device::Form::Mac),
            MenuState {
                in_session: true,
                session_screen: true,
                ..MenuState::blank(crate::device::Form::Mac)
            },
            MenuState {
                session_screen: true,
                ..MenuState::blank(crate::device::Form::Mac)
            },
            MenuState {
                in_frame: true,
                ..MenuState::blank(crate::device::Form::Mac)
            },
            MenuState {
                in_frame: true,
                can_go_back: true,
                can_go_forward: true,
                continue_with: Some(crate::elements::HOME_HERO_LAUNCH),
                launch_fullscreen: true,
                ..MenuState::blank(crate::device::Form::Mac)
            },
            MenuState {
                in_frame: true,
                palette: true,
                ..MenuState::blank(crate::device::Form::Mac)
            },
        ];
        let flipped: Vec<MenuState> = states
            .iter()
            .map(|state| MenuState {
                launch_fullscreen: !state.launch_fullscreen,
                ..*state
            })
            .collect();
        states.extend(flipped);
        let couch: Vec<MenuState> = states
            .iter()
            .map(|state| MenuState {
                couch: true,
                ..*state
            })
            .collect();
        states.extend(couch);
        states
    }

    /// View > Couch Mode is bound to `model::couch::SHORTCUT`, live off the session screen and
    /// greyed with its reason on it, checked while Couch mode is on, and its chord is bound once.
    #[test]
    fn couch_mode_has_its_chord_and_its_checked_view_item() {
        for os in DESKTOPS {
            let bindings = bindings_on(os);
            let couch: Vec<&String> = bindings
                .iter()
                .filter(|(_, action)| action == "ToggleCouch")
                .map(|(keys, _)| keys)
                .collect();
            let shortcut = keys::keystroke(crate::model::couch::SHORTCUT, os).unwrap();
            assert_eq!(couch, [&shortcut], "{os:?}");
            assert_eq!(
                bindings
                    .iter()
                    .filter(|(keys, _)| *keys == shortcut)
                    .count(),
                1,
                "{os:?}: the chord is taken twice"
            );
        }
        // The Mac's chord, as it always was.
        assert_eq!(
            keys::keystroke(crate::model::couch::SHORTCUT, Os::MacOs).as_deref(),
            Some("ctrl-cmd-c")
        );
        for state in menu_states() {
            let item = menu_items(state)
                .into_iter()
                .find(|(menu, _, action, _, _)| menu == "View" && action == "ToggleCouch")
                .expect("View > Couch Mode");
            assert!(item.1.starts_with(crate::model::couch::MENU_ITEM));
            assert_eq!(
                item.3, state.session_screen,
                "greyed on the session screen only"
            );
            if state.session_screen {
                assert_eq!(item.1, "Couch Mode (not during a session)");
            } else {
                assert_eq!(item.1, crate::model::couch::MENU_ITEM);
            }
            assert_eq!(item.4, state.couch);
        }
    }

    /// Design language §4/§6 (U11): every chord the app binds has a menu bar item that runs the
    /// same action, live in the state the chord works in; the menus are the spec's, in order.
    #[test]
    fn every_bound_chord_has_a_menu_item_running_its_action() {
        for os in DESKTOPS {
            bound_chords_have_menu_items(os);
        }
        let names: Vec<String> = menus(MenuState::blank(crate::device::Form::Mac))
            .into_iter()
            .map(|menu| menu.name.to_string())
            .collect();
        assert_eq!(
            names,
            ["Photon", "File", "Edit", "View", "Go", "Stream", "Window", "Help"]
        );
    }

    fn bound_chords_have_menu_items(os: Os) {
        let chords = chords_on(os);
        assert!(chords.len() >= 18, "{os:?}: {chords:?}");
        let live = menu_items(MenuState {
            in_session: true,
            session_screen: true,
            ..MenuState::blank(crate::device::Form::Mac)
        });
        let frame = menu_items(MenuState {
            in_frame: true,
            can_go_back: true,
            can_go_forward: true,
            palette: true,
            ..MenuState::blank(crate::device::Form::Mac)
        });
        for (keys, action) in &chords {
            let found = live
                .iter()
                .chain(&frame)
                .any(|(_, _, item_action, disabled, _)| item_action == action && !disabled);
            assert!(found, "{os:?}: {keys} ({action}) has no live menu bar item");
        }
    }

    /// §6: "the menu bar never lists a disabled item without a reason in its state". A disabled
    /// item is a note that says why, sits in a menu that leads with such a note, or names its
    /// reason itself; Back and Forward in the frame are greyed by the history they show.
    #[test]
    fn no_disabled_item_without_its_reason() {
        let note = |action: &str| action == "NoSessionNote" || action == "NoFrameNote";
        for state in menu_states() {
            let items = menu_items(state);
            for (menu, name, action, disabled, _) in &items {
                if !disabled {
                    continue;
                }
                let menu_has_note = items
                    .iter()
                    .any(|(m, _, a, d, _)| m == menu && note(a) && *d);
                let history = state.in_frame && (action == "GoBack" || action == "GoForward");
                assert!(
                    note(action) || menu_has_note || name.contains('(') || history,
                    "{menu} > {name} is disabled with no reason in {state:?}"
                );
            }
            // The reason fits the state: a session, or no sign-in.
            if !state.in_frame {
                let reason = state.frame_reason();
                assert!(items
                    .iter()
                    .any(|(m, n, _, _, _)| m == "Go" && n.ends_with(reason)));
                assert_eq!(reason == NO_FRAME_IN_SESSION, state.session_screen);
            }
            // View's checked item follows the setting.
            assert!(items
                .iter()
                .any(|(_, n, _, _, checked)| n == LAUNCH_FULLSCREEN_ITEM
                    && *checked == state.launch_fullscreen));
        }
    }

    /// Help > Keyboard Shortcuts lists every chord the app binds, spelt as the menus show it.
    #[test]
    fn the_shortcut_sheet_lists_every_bound_chord() {
        for os in Os::ALL {
            let sheet = shortcut_sheet_for(os, true);
            let tokens: Vec<&str> = sheet.split_whitespace().collect();
            for (keys, action) in chords_on(os) {
                let shown = keys::label_keys(&keys, os);
                assert!(
                    tokens.contains(&shown.as_str()),
                    "{keys} ({action}) as {shown} is not in the {os:?} sheet"
                );
            }
        }
        // The Mac's sheet is the one it showed before the platform layer.
        assert!(shortcut_sheet_for(Os::MacOs, true).starts_with(
            "⌘1 ⌘2 ⌘3 ⌘4  Home, Library, Search, Account\n⌘K  Open or close the palette"
        ));
        assert!(
            shortcut_sheet_for(Os::MacOs, true).contains("\n⌘H ⌥⌘H  Hide Photon, hide others\n")
        );
        assert!(shortcut_sheet_for(Os::Linux, true).contains("\nF11  Enter or leave full screen\n"));
        // A controller's Home is named only where it turns Couch mode on.
        for os in Os::ALL {
            let without = shortcut_sheet_for(os, false);
            assert!(!without.contains("Home)"), "{os:?}: {without}");
            assert_eq!(
                shortcut_sheet_for(os, true).replace(" (also a controller's Home)", ""),
                without
            );
        }
    }

    /// Stream > Continue Playing is listed, enabled, only while the page offers it (U9), and a
    /// failure card's screen has no session for End Session to end.
    #[test]
    fn the_stream_menu_follows_the_sessions_lifecycle() {
        let stream = |state: MenuState| -> Vec<(String, bool)> {
            menus(state)
                .into_iter()
                .find(|menu| menu.name == "Stream")
                .expect("a Stream menu")
                .items
                .into_iter()
                .filter_map(|item| match item {
                    gpui::MenuItem::Action { name, disabled, .. } => {
                        Some((name.to_string(), disabled))
                    }
                    _ => None,
                })
                .collect()
        };
        assert!(!stream(MenuState::blank(crate::device::Form::Mac))
            .iter()
            .any(|(name, _)| name == CONTINUE_ITEM));
        let offered = stream(MenuState {
            in_frame: true,
            continue_with: Some(crate::elements::HOME_HERO_LAUNCH),
            ..MenuState::blank(crate::device::Form::Mac)
        });
        assert_eq!(offered.first(), Some(&(CONTINUE_ITEM.to_owned(), false)));
        let card = Screen::Session(Session {
            app_id: uuid::Uuid::nil(),
            app_name: String::new(),
            phase: "failed".into(),
            detail: None,
            stream: None,
            problem: None,
            captured: false,
            art: None,
            loader: None,
            failure: Some(FailurePanel {
                failure: crate::model::lifecycle::rejoin_expired(None),
                details_open: false,
                log_lines: 0,
                copied: false,
            }),
            hud: None,
            cues: SessionCues::default(),
            room: SessionRoom::default(),
            touch: None,
        });
        assert!(!MenuState::of(&card, crate::device::Form::Mac).in_session);
    }

    /// The Go menu is live only in the signed-in frame; Back and Forward only with history.
    #[test]
    fn the_go_menu_follows_the_screen_and_the_history() {
        let go = |state: MenuState| -> Vec<(String, bool)> {
            menus(state)
                .into_iter()
                .find(|menu| menu.name == "Go")
                .expect("a Go menu")
                .items
                .into_iter()
                .filter_map(|item| match item {
                    gpui::MenuItem::Action { name, disabled, .. } => {
                        Some((name.to_string(), disabled))
                    }
                    _ => None,
                })
                .collect()
        };
        assert!(
            go(MenuState::blank(crate::device::Form::Mac))
                .iter()
                .all(|(_, off)| *off),
            "outside the frame"
        );
        let root = go(MenuState {
            in_frame: true,
            ..MenuState::blank(crate::device::Form::Mac)
        });
        for (name, off) in &root {
            let held = name == "Back" || name == "Forward" || name.starts_with(PALETTE_PLAY_ITEM);
            assert_eq!(*off, held, "{name}");
        }
        let both = go(MenuState {
            in_frame: true,
            can_go_back: true,
            can_go_forward: true,
            palette: true,
            ..MenuState::blank(crate::device::Form::Mac)
        });
        assert!(both.iter().all(|(_, off)| !off));
    }

    /// Every frame navigation shortcut is bound to the action its Go menu item runs, in the
    /// order the menu lists them (§4: Home, Library, Search, Account, Search…, Back, Forward).
    #[test]
    fn the_go_menu_mirrors_the_frames_navigation_shortcuts() {
        for os in DESKTOPS {
            go_menu_mirrors_navigation_shortcuts(os);
        }
    }

    fn go_menu_mirrors_navigation_shortcuts(os: Os) {
        let bindings = bindings_on(os);
        let go = menus(MenuState {
            in_frame: true,
            can_go_back: true,
            can_go_forward: true,
            palette: true,
            ..MenuState::blank(crate::device::Form::Mac)
        })
        .into_iter()
        .find(|menu| menu.name == "Go")
        .expect("a Go menu");
        let items: Vec<(String, String, bool)> = go
            .items
            .into_iter()
            .filter_map(|item| match item {
                gpui::MenuItem::Action {
                    name,
                    action,
                    disabled,
                    ..
                } => Some((name.to_string(), action.name().to_owned(), disabled)),
                _ => None,
            })
            .collect();
        let actions = [
            "GoHome",
            "GoLibrary",
            "GoSearch",
            "GoAccount",
            "TogglePalette",
            "PalettePlay",
            "GoSearchPage",
            "GoBack",
            "GoForward",
        ];
        // Every shortcut's item, the palette's ⌘Return, and Search Page (no chord) after them:
        // the Search route's page stays reachable now the strip has no Search item.
        assert_eq!(items.len(), GO_SHORTCUTS.len() + 2);
        assert_eq!(items[5].0, PALETTE_PLAY_ITEM);
        assert_eq!(items[6].0, "Search Page");
        let keyed: Vec<_> = items
            .iter()
            .filter(|(name, _, _)| name != "Search Page" && name != PALETTE_PLAY_ITEM)
            .cloned()
            .collect();
        for ((chord, name), (item, action, disabled)) in GO_SHORTCUTS.iter().zip(&keyed) {
            assert_eq!(item, name);
            assert!(!disabled, "{name}");
            let keys = keys::keystroke(*chord, os).unwrap();
            let short = action.rsplit("::").next().unwrap();
            assert!(
                bindings
                    .iter()
                    .any(|(bound, bound_action)| *bound == keys && bound_action == short),
                "{os:?}: {keys} is not bound to {action}"
            );
        }
        let names: Vec<&str> = items
            .iter()
            .map(|(_, action, _)| action.rsplit("::").next().unwrap())
            .collect();
        assert_eq!(names, actions);
    }

    /// Every nav destination's Go menu item and shortcut labels derive from `Destination::label`
    /// (one source of truth across `GO_SHORTCUTS`, `menus`, `frame_keys`, and `Chord::does`).
    #[test]
    fn menu_and_shortcut_labels_match_destination_labels() {
        let go_menu: Vec<(String, String)> = menus(MenuState {
            in_frame: true,
            can_go_back: true,
            can_go_forward: true,
            palette: true,
            ..MenuState::blank(crate::device::Form::Mac)
        })
        .into_iter()
        .find(|menu| menu.name == "Go")
        .expect("a Go menu")
        .items
        .into_iter()
        .filter_map(|item| match item {
            gpui::MenuItem::Action { name, action, .. } => Some((
                action.name().rsplit("::").next().unwrap().to_owned(),
                name.to_string(),
            )),
            _ => None,
        })
        .collect();
        let go_item = |action: &str| {
            go_menu
                .iter()
                .find(|(a, _)| a == action)
                .map(|(_, n)| n.as_str())
                .unwrap_or_else(|| panic!("Go menu has no {action}"))
        };
        let go_shortcut = |chord: Chord| {
            GO_SHORTCUTS
                .iter()
                .find(|(c, _)| *c == chord)
                .map(|(_, n)| *n)
                .unwrap_or_else(|| panic!("GO_SHORTCUTS has no {chord:?}"))
        };
        let frame_key_label = |chord: Chord| {
            let shown = keys::label(chord, Os::MacOs).unwrap();
            frame_keys(Os::MacOs)
                .into_iter()
                .find(|(k, _)| *k == shown)
                .map(|(_, label)| label)
                .unwrap_or_else(|| panic!("frame_keys has no {chord:?}"))
        };
        for dest in Destination::ALL {
            let label = dest.label();
            match dest {
                Destination::Home => {
                    assert_eq!(go_shortcut(Chord::Home), label);
                    assert_eq!(go_item("GoHome"), label);
                    assert_eq!(Chord::Home.does(), label);
                    assert_eq!(frame_key_label(Chord::Home), label);
                }
                Destination::Library => {
                    assert_eq!(go_shortcut(Chord::Library), label);
                    assert_eq!(go_item("GoLibrary"), label);
                    assert_eq!(Chord::Library.does(), label);
                    assert_eq!(frame_key_label(Chord::Library), label);
                }
                Destination::Search => {
                    assert_eq!(go_shortcut(Chord::Search), format!("Focus {label}"));
                    assert_eq!(go_item("GoSearch"), format!("Focus {label}"));
                    assert_eq!(go_item("GoSearchPage"), format!("{label} Page"));
                    assert_eq!(Chord::FindGames.does(), label);
                    assert!(
                        Chord::Search
                            .does()
                            .eq_ignore_ascii_case(&format!("Focus {label}")),
                        "Chord::Search.does() = {:?}",
                        Chord::Search.does()
                    );
                    assert!(
                        frame_key_label(Chord::Search).starts_with(&format!("{label}:")),
                        "frame_keys Search = {:?}",
                        frame_key_label(Chord::Search)
                    );
                }
                Destination::Account => {
                    assert_eq!(go_shortcut(Chord::Account), label);
                    assert_eq!(go_item("GoAccount"), label);
                    assert_eq!(Chord::Account.does(), label);
                    assert_eq!(frame_key_label(Chord::Account), label);
                }
            }
        }
    }

    /// The window's title names the screen, in the words its heading uses, so a password
    /// manager's auto-type can match "Photon — Sign in" and "Photon — Add a server".
    #[test]
    fn the_window_title_names_the_screen() {
        let sign_in = Screen::SignIn(SignIn {
            server: "https://quasar.example".into(),
            notice: None,
            email: String::new(),
            password: Masked::new(""),
            remember_password: false,
            signing_in: false,
            saved_elsewhere: false,
            not_remembered: false,
            problems: Vec::new(),
        });
        assert_eq!(sign_in.window_title(), "Photon — Sign in");
        let add = Screen::AddServer(AddServer {
            address: "quasar.example".into(),
            step: AddStep::Entry {
                error: None,
                detail: None,
                details_open: false,
            },
            has_saved_servers: false,
        });
        assert_eq!(add.window_title(), "Photon — Add a server");
        // What is typed does not move the title.
        let typed = Screen::AddServer(AddServer {
            address: "other.example".into(),
            step: AddStep::Entry {
                error: None,
                detail: None,
                details_open: false,
            },
            has_saved_servers: true,
        });
        assert_eq!(typed.window_title(), add.window_title());
    }

    /// The sign-in props a render builds carry the password in a wiping buffer that never
    /// prints.
    #[test]
    fn the_sign_in_screen_carries_the_password_wiped_and_unprinted() {
        let screen = SignIn {
            server: "https://quasar.example".into(),
            notice: None,
            email: "alex@example.com".into(),
            password: Masked::new("correct horse"),
            remember_password: false,
            signing_in: false,
            saved_elsewhere: false,
            not_remembered: false,
            problems: Vec::new(),
        };
        let _: &zeroize::Zeroizing<String> = &screen.password.0;
        let printed = format!("{:?}", Screen::SignIn(screen.clone()));
        assert!(!printed.contains("correct horse"), "{printed}");
        assert_eq!(screen.password.as_str(), "correct horse");
    }

    /// Two server-layout sections of the same kind have independent scroll handles keyed by
    /// section `id`, while repeated lookups for the same id share the handle.
    #[test]
    fn rail_scroll_handles_are_independent_per_section_id() {
        let rails = std::cell::RefCell::new(std::collections::HashMap::new());
        let first = rail_scroll_for(&rails, "favs_1");
        let second = rail_scroll_for(&rails, "favs_2");
        first.set_offset(gpui::point(px(-120.0), px(0.0)));
        assert_eq!(first.offset(), gpui::point(px(-120.0), px(0.0)));
        assert_eq!(second.offset(), gpui::point(px(0.0), px(0.0)));
        // A second lookup for the same section id returns the same underlying handle.
        assert_eq!(
            rail_scroll_for(&rails, "favs_1").offset(),
            gpui::point(px(-120.0), px(0.0))
        );
    }
}
