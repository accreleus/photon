//! What every platform's GPUI view does with the app model, written once: the model's host
//! ([`GpuiHost`]) and refresh ([`refresh`]), the screens' actions as calls on the model, and the
//! model's focus requests as the screens' focus handles. The macOS view (`src/app.rs`) and the
//! iOS/tvOS view (`apple-mobile`) each hold an [`AppModel`] and implement [`ModelView`].

use quasar_client_core::timing::Duration;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    px, AnyWindowHandle, App, AsyncApp, BackgroundExecutor, Bounds, Context, FocusHandle,
    ForegroundExecutor, InputPreference, Pixels, RenderImage, SharedString, Subscription, Task,
    WeakEntity, Window,
};
use quasar_client_core::artwork::{backing_px, Decoded};

use crate::model::nav::Route;
use crate::model::platform::{Host, Job};
use crate::model::spatial::{Direction, FocusMap};
use crate::model::{
    AppModel, ArtImage, Artwork, FocusTarget, Rect, ScrollRequest, UiCommand, PREFETCH_ROWS,
};
use crate::screens::{
    Actions, Art, ArtSet, BoolCb, Cb, DirectionCb, Focus, GridFrame, PaletteCb, PaletteCommand,
    Ring, RouteCb, Screen, StrCb, TextCb, TileArt,
};
use crate::theme::tokens;

/// A GPUI view that owns an [`AppModel`].
pub trait ModelView: Sized + 'static {
    fn model(&mut self) -> &mut AppModel;

    /// The focus handles of the forms' fields (`ui.focus`), where the view has them: a
    /// controller moves focus onto a field by one of these, as onto a button by the kit's.
    fn focus(&self) -> Option<&Focus> {
        None
    }

    /// Draw the redraw just asked for now rather than at the next display refresh, where the
    /// platform can (macOS: `PaintNow`). Called when a model job's result changed what is shown.
    fn paint_now(&self) {}

    /// A controller's d-pad moved focus ([`apply_ui_commands`]): macOS draws the scroll that
    /// reveals it at once rather than gliding it in (`ScrollSmoothing`).
    fn pad_stepped(&mut self) {}

    /// The focus map of the screen the view last drew, where it keeps one. A controller's command
    /// carried out as the events are drained ([`GpuiHost::in_window`]) runs only while the model's
    /// screen still has this map: the focus handles are the last frame's, so a move after a press
    /// that changed the screen (or after an event that did) waits for the frame that draws it.
    fn drawn_map(&self) -> Option<&FocusMap> {
        None
    }

    /// Whether the view's window is out of sight (minimised, hidden, on another Space, the
    /// display asleep), where the platform knows it: [`refresh`] then runs every
    /// [`HIDDEN_REFRESH`], since nothing is drawn and a runtime's publish wakes the model anyway.
    fn hidden(&self) -> bool {
        false
    }
}

/// The model's [`Host`] on GPUI: a job on the background executor, a wait on its timer, and then
/// a view update on the main thread that drains the model's events (and redraws if any was acted
/// on). Nothing runs once the view is gone.
pub struct GpuiHost<V: ModelView> {
    background: BackgroundExecutor,
    foreground: ForegroundExecutor,
    app: AsyncApp,
    view: WeakEntity<V>,
    /// The view's window, where the host knows it ([`GpuiHost::in_window`]): what a controller
    /// asked of the UI is carried out as the events are drained, not a frame later.
    window: Option<AnyWindowHandle>,
}

impl<V: ModelView> GpuiHost<V> {
    pub fn new(cx: &mut Context<V>) -> Self {
        GpuiHost {
            background: cx.background_executor().clone(),
            foreground: cx.foreground_executor().clone(),
            app: cx.to_async(),
            view: cx.weak_entity(),
            window: None,
        }
    }

    /// [`GpuiHost::new`] for a view in `window`. A controller's move (the UI's pad poll, a model
    /// event) then moves focus as the events are drained ([`apply_ui_commands`]), as a key's does,
    /// so the frame drawn for it already shows it. Without the window the move waits for the
    /// frame after the one the poll's redraw draws: two frames a press, the d-pad walk's
    /// press-to-paint a refresh longer once the page stopped drawing every refresh.
    pub fn in_window(window: &Window, cx: &mut Context<V>) -> Self {
        GpuiHost {
            window: Some(window.window_handle()),
            ..Self::new(cx)
        }
    }

    /// Once `ready` resolves, drain the model's events on the main thread.
    fn then_drain(&self, ready: impl std::future::Future<Output = ()> + 'static) {
        let (view, mut app, window) = (self.view.clone(), self.app.clone(), self.window);
        self.foreground
            .spawn(async move {
                ready.await;
                let drain = |view: &mut V, cx: &mut Context<V>| {
                    let acted = view.model().drain();
                    if acted {
                        cx.notify();
                    }
                    acted
                };
                if let Some(handle) = window {
                    let done = handle.update(&mut app, |_, window, cx| {
                        view.update(cx, |view, cx| {
                            if drain(view, cx) {
                                apply_drained_ui_commands(view, window, cx);
                                view.paint_now();
                            }
                        })
                    });
                    if matches!(done, Ok(Ok(()))) {
                        return;
                    }
                }
                let _ = view.update(&mut app, |view, cx| {
                    if drain(view, cx) {
                        view.paint_now();
                    }
                });
            })
            .detach();
    }
}

impl<V: ModelView> Host for GpuiHost<V> {
    fn background(&self, job: Job) {
        let task = self.background.spawn(async move { job() });
        self.then_drain(task);
    }

    fn after(&self, wait: Duration, job: Job) {
        let timer = self.background.timer(wait);
        self.then_drain(async move {
            timer.await;
            job();
        });
    }
}

/// How often the view looks for a new snapshot from the worker: a counter compare.
const REFRESH: Duration = Duration::from_millis(tokens::VIEW_REFRESH);

/// How often the view looks while its window is out of sight ([`ModelView::hidden`]): nothing is
/// drawn, and a runtime's publish wakes the model at once anyway (PF-1: the 100 ms refresh was
/// most of a minimised app's wakeups).
pub const HIDDEN_REFRESH: Duration = Duration::from_millis(tokens::VIEW_REFRESH_HIDDEN);

/// The view's refresh, every [`REFRESH`] ([`HIDDEN_REFRESH`] while its window is out of sight):
/// [`AppModel::tick`], and a redraw when it says something changed. Ends when the view does; keep
/// the task.
pub fn refresh<V: ModelView>(cx: &mut Context<V>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        let mut every = REFRESH;
        loop {
            cx.background_executor().timer(every).await;
            let Ok(next) = this.update(cx, |view, cx| {
                if view.model().tick() {
                    cx.notify();
                }
                if view.hidden() {
                    HIDDEN_REFRESH
                } else {
                    REFRESH
                }
            }) else {
                break;
            };
            every = next;
        }
    })
}

/// An action that runs a model method, then redraws.
fn cb<V: ModelView>(cx: &mut Context<V>, run: impl Fn(&mut AppModel) + 'static) -> Cb {
    let listener = cx.listener(move |this: &mut V, _: &(), _, cx| {
        run(this.model());
        cx.notify();
    });
    Rc::new(move |window, app| listener(&(), window, app))
}

thread_local! {
    /// The model's count of ended forms as the view last saw it ([`end_closed_forms`]).
    static FORM_ENDS_SEEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A form with a secure field ended in the model (`AppModel::form_ends`): the edits the kit
/// keeps for those fields end too, before the next frame is built, so each field starts from
/// the model's value. The kit sees a field's value only once a frame, and a form that is
/// filled and sent within one frame never showed it the value it took.
fn end_closed_forms(model: &AppModel) {
    let ends = model.form_ends();
    if FORM_ENDS_SEEN.with(|seen| seen.replace(ends)) == ends {
        return;
    }
    for id in [
        crate::elements::SIGN_IN_PASSWORD,
        crate::model::account::PASSWORD_CURRENT,
        crate::model::account::PASSWORD_NEW,
        crate::model::account::PASSWORD_CONFIRM,
    ] {
        gpui_ui_kit::input::close_input_edit(&gpui::ElementId::Name(id.into()));
    }
}

/// A field's `on_text_change`: keep the text, and re-render so the kit input gets it back as its
/// value (a controlled input keeps uncommitted edits only while its value is unchanged).
fn field<V: ModelView>(
    cx: &mut Context<V>,
    store: impl Fn(&mut AppModel, &str) + 'static,
) -> TextCb {
    let listener = cx.listener(move |this: &mut V, text: &str, _, cx| {
        store(this.model(), text);
        cx.notify();
    });
    Rc::new(move |text, window, app| listener(text, window, app))
}

/// What an Escape that no control used does in a window ([`install_unclaimed_escape`]). This is the
/// one place a host chooses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnclaimedEscape {
    /// It closes a visible palette, and only while nothing has focus (issue #100).
    Palette,
    /// It goes to the model as one step back on whatever is drawn
    /// ([`AppModel::unclaimed_escape`]), wherever focus is. For a host where Escape is the
    /// system's own way back, which has to work with no control focused.
    Everything,
}

/// [`install_unclaimed_escape`] for the palette alone.
#[must_use = "the fallback lives as long as this subscription: keep it on the view"]
pub fn install_palette_escape<V: ModelView>(window: &Window, cx: &mut Context<V>) -> Subscription {
    install_unclaimed_escape(UnclaimedEscape::Palette, window, cx)
}

/// Window-scoped fallback for an Escape that no control used (issues #100, #121). When no GPUI
/// element has focus in `window`, or the one that has it is no longer drawn, Escape is dispatched
/// at the window root with an empty context stack, outside `PhotonPalette`, `PhotonFrame` and every
/// other context that binds it, so no binding takes it. This keystroke observer runs after
/// GPUI has dispatched the key: also after a binding consumed it (then `event.action` is
/// `Some(action)`, which the guard below skips), but not after an interceptor or a raw key handler
/// stopped it. It takes an unmodified Escape that no binding claimed (`event.action` is `None`) and
/// that came from `window`, does with it what `answer` says, and consumes the key only when that
/// did something.
///
/// A focused control's own Escape runs first and claims the key, so the fallback never preempts it
/// and one press is never two steps: a dialog with focus inside closes by its own `Cancel`, and
/// nothing behind it moves. With no focus to claim the key, `Palette` closes the palette alone, and
/// `Everything` leaves the order to the model, which closes the top layer first.
///
/// `Everything` does not ask whether something has focus: `window.focused(cx)` also answers with a
/// control that is no longer drawn, such as the tile a tap has just opened a page from. No drawn
/// control is passed over by that. Every context that holds a focusable control binds Escape, and
/// no handler in the screens or the kit lets it through, but for an empty field in a dialog
/// (`kit::Field::escape_leaves_when_empty`), which hands it on to the frame's own binding. The one
/// context that leaves it unbound is a session's, where the model does nothing. A control that does
/// let Escape through one day gets the model's one step back.
///
/// Install one per window. GPUI calls every keystroke observer for a key, even after one has
/// stopped it, so `Palette` beside `Everything` would take two steps for one press.
///
/// No binding or app-wide listener is involved, so nothing is left armed between keystrokes
/// (a programmatic `PaletteClose`, or GPUI replaying pending keystrokes, finds no stale state),
/// and the subscription owns the callback: GPUI keeps the observer in an app-wide registry only
/// while the subscription lives, so keep it on the view, so it drops with the view and its window
/// rather than piling up when windows are recreated.
///
/// A keystroke GPUI resolved as character input (`InputPreference::CharacterInput`) skipped the
/// bindings; it is a text field's, not the fallback's.
#[must_use = "the fallback lives as long as this subscription: keep it on the view"]
pub fn install_unclaimed_escape<V: ModelView>(
    answer: UnclaimedEscape,
    window: &Window,
    cx: &mut Context<V>,
) -> Subscription {
    let target = window.window_handle();
    cx.observe_keystrokes(move |view, event, window, cx| {
        let keystroke = &event.keystroke;
        let unclaimed_escape = event.action.is_none()
            && event.input_preference == InputPreference::KeyBindings
            && keystroke.key == "escape"
            && !keystroke.modifiers.modified();
        if !unclaimed_escape || window.window_handle() != target {
            return;
        }
        let stepped = match answer {
            UnclaimedEscape::Palette => {
                window.focused(cx).is_none() && view.model().escape_palette()
            }
            UnclaimedEscape::Everything => view.model().unclaimed_escape(),
        };
        if stepped {
            cx.notify();
            cx.stop_propagation();
        }
    })
}

/// Whether a host whose focus follows touch moves the focus where the model asks. Into a dialog, always.
/// Into a text field it would raise the software keyboard unasked, so only into the palette's, and only
/// where a key opened the palette (#367): that person types on, and the focus would stay behind it.
/// In a session, into its menu as that opens and to the picture as it closes: else a key would still go
/// to what had the focus before, and Return end the session from a menu that is closed.
pub fn touch_takes_focus(target: &FocusTarget, window: &Window) -> bool {
    use crate::elements::{HUD_TAB_PREFIX, PALETTE_SEARCH, SESSION_VIDEO};
    match target {
        FocusTarget::Dialog => true,
        FocusTarget::Element(id) => {
            id == SESSION_VIDEO
                || id.starts_with(HUD_TAB_PREFIX)
                || (id == PALETTE_SEARCH && window.last_input_was_keyboard())
        }
        _ => false,
    }
}

/// Whether something lies over `frame`'s page that has keys of its own.
fn covered(frame: &crate::screens::Frame) -> bool {
    use crate::screens::Page;
    frame.palette.is_some()
        || frame.account_menu
        || frame.couch_leave
        || match &frame.page {
            Page::Game(game) => game.options_open,
            Page::Account(account) => account.dialog.is_some(),
            _ => false,
        }
}

/// Keys on a host whose focus follows touch (#367): nothing has the focus there after a start, after
/// a tap on an empty place, or once a tap has opened another page, and GPUI then sends a key to the
/// window's root, where no context binds it. Install it once per window and keep the subscription on
/// the view.
///
/// On the frame, with nothing over its page, Tab gives the lit navigation item the focus, and a key the
/// frame binds (an arrow, a shortcut) does the same and then goes on from there. In a session's menu
/// and on its loader or card the first control stands for it, and for the session's chords the picture
/// ([`crate::screens::Keys`]). On a form, Tab goes to its first control. Every other key stays unused,
/// also with a modifier: it may be the system's. Escape has its own rule ([`install_unclaimed_escape`]),
/// but for the picture: an iPad's Escape opens the session's menu.
#[must_use = "it lives as long as this subscription: keep it on the view"]
pub fn install_keys_without_focus<V: ModelView>(
    window: &Window,
    cx: &mut Context<V>,
) -> Subscription {
    let target = window.window_handle();
    cx.set_global(KeysWithoutFocus(target));
    let view = cx.weak_entity();
    cx.intercept_keystrokes(move |event, window, cx| {
        // No context: no control that is drawn has the focus. `window.focused` also answers with one
        // that is gone. The picture keeps the focus under a loader or a card that comes over it, where
        // it stands for nothing.
        if window.window_handle() != target {
            return;
        }
        let contexts = window.context_stack();
        let drawn = !contexts.is_empty();
        let in_session =
            |context: &gpui::KeyContext| context.contains(crate::screens::SESSION_CONTEXT);
        if drawn && !contexts.iter().any(in_session) {
            return;
        }
        // One of the session's own buttons has it. Those take a key only while the menu is open: the
        // focus is still at End session where the menu closed and the picture's focus is on its way.
        let button = drawn
            && !gpui_ui_kit::Button::focus_handle_for(crate::elements::SESSION_VIDEO, cx)
                .is_focused(window);
        let (key, held) = (event.keystroke.key.as_str(), event.keystroke.modifiers);
        let tab = key == "tab" && !(held.platform || held.control || held.alt);
        // What a button listens for (`kit::pressable`).
        let pressed = button && matches!(key, "enter" | "space" | "tab");
        // Nothing binds it anywhere, as most of what is typed: no screen is asked for.
        if !(tab || pressed)
            && cx
                .all_bindings_for_input(std::slice::from_ref(&event.keystroke))
                .is_empty()
        {
            return;
        }
        let Ok((screen, keyboard)) = view.update(cx, |view, _| {
            let model = view.model();
            (model.screen(), model.keyboard_open())
        }) else {
            return;
        };
        // The on-screen keyboard a controller opens is modal over any screen.
        if keyboard {
            return;
        }
        if matches!(&screen, Screen::Frame(frame) if covered(frame)) {
            return;
        }
        let keys = crate::screens::Keys::of(&screen);
        let picture = keys
            .as_ref()
            .is_some_and(|keys| keys.control == crate::elements::SESSION_VIDEO);
        // An open menu's button keeps its keys, and the picture with the focus on it needs no help.
        if drawn && button != picture || key == "escape" && !picture {
            return;
        }
        let Some(keys) = keys else {
            // A form.
            if tab {
                cx.stop_propagation();
                if held.shift {
                    window.focus_prev(cx);
                } else {
                    window.focus_next(cx);
                }
            }
            return;
        };
        let tab = tab && keys.tab;
        let bound = keys.bind(&event.keystroke, cx);
        if pressed && !bound {
            // Not the closed menu's button: nobody's.
            cx.stop_propagation();
            window.focus(&gpui_ui_kit::Button::focus_handle_for(keys.control, cx), cx);
            return;
        }
        if !(tab || bound) {
            return;
        }
        let handle = gpui_ui_kit::Button::focus_handle_for(keys.control, cx);
        window.focus(&handle, cx);
        // Not drawn: sent on, the key would come back here.
        if window.context_stack().is_empty() {
            return;
        }
        cx.stop_propagation();
        if !tab {
            // GPUI has chosen this dispatch's path already.
            let keystroke = event.keystroke.clone();
            window.defer(cx, move |window, cx| {
                window.dispatch_keystroke(keystroke, cx);
            });
        }
    })
}

/// One press of a shortcut that turns something on and off is one action, however long its key is
/// held ([`crate::screens::acts_once`]): GPUI runs a key's binding for each repeat as for the press,
/// and neither the action nor this interceptor is told which it was. `repeats` says, while a key is
/// dispatched, whether it is a repeat. For the hosts whose repeats reach GPUI: the Mac, Linux on
/// Wayland and the browser (Android's backend drops those of a key that acts, and iOS and tvOS send
/// none). On X11 nothing marks a repeat, and there a held shortcut still acts again and again.
///
/// Nothing here waits for the key to be let go. A press is never marked as a repeat, so the next
/// one acts at once, whether or not the release was seen, and the repeats of a press that the game
/// or another program had do not act.
///
/// It is an interceptor, so a repeat it takes reaches no binding, and on the Mac not the menu bar's
/// item for the same keys either.
#[must_use = "it lives as long as this subscription: keep it on the view"]
pub fn install_held_shortcuts(repeats: impl Fn() -> bool + 'static, cx: &mut App) -> Subscription {
    cx.intercept_keystrokes(move |event, _, cx| {
        if repeats() && crate::screens::acts_once(&event.keystroke, &event.context_stack, cx) {
            cx.stop_propagation();
        }
    })
}

/// A press of what GPUI calls Escape, on a system whose own Back arrives as the same key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EscapePress {
    /// The system's Back, not a keyboard's Escape.
    pub back: bool,
    /// A repeat of a key that is held down, not a press of its own.
    pub held: bool,
}

/// Escape before anything on screen sees it, for a host whose system has a Back that arrives as
/// Escape. `pressed` says, while a key is dispatched, which of the two it is, and `None` is an
/// Escape pressed anew; `leave` takes the person out of the app. In order:
///
/// 1. Either key held down does nothing more: one press is one step, and never on out of the app.
/// 2. A keyboard's Escape while a text field has focus is the field's, on every screen.
/// 3. Where nothing in the app is left to go back to ([`AppModel::back_leaves_app`]: never in a
///    session, nor with anything open), either key leaves the app.
/// 4. A Back while a text field has focus is the model's one step back
///    ([`AppModel::unclaimed_escape`]), and never the field's own Escape, which clears a search or
///    keeps the key for the field. The field lets go of the focus; where the step leads to another
///    screen, the model says what gets it. The text is left as it is.
/// 5. Anything else goes on as Escape: to the focused control's own binding, a dialog's Cancel
///    say, or to [`install_unclaimed_escape`], which such a host has too.
///
/// It is an interceptor, so what it takes
/// reaches no binding and no observer, and one press is never two steps. For a host with one
/// window: it hears the keys of every window.
#[must_use = "Back is heard as long as this subscription lives: keep it on the view"]
pub fn install_system_back<V: ModelView>(
    pressed: impl Fn() -> Option<EscapePress> + 'static,
    leave: impl Fn() + 'static,
    cx: &mut Context<V>,
) -> Subscription {
    let view = cx.weak_entity();
    cx.intercept_keystrokes(move |event, window, cx| {
        if event.keystroke.key != "escape" || event.keystroke.modifiers.modified() {
            return;
        }
        let Some(view) = view.upgrade() else {
            return;
        };
        let (back, held) = pressed().map_or((false, false), |press| (press.back, press.held));
        if held {
            cx.stop_propagation();
            return;
        }
        let (screen, focus) =
            view.update(cx, |view, _| (view.model().screen(), view.focus().cloned()));
        let in_a_field = focus.is_some_and(|focus| text_field_focused(&screen, &focus, window, cx));
        if in_a_field && !back {
            return;
        }
        if view.update(cx, |view, _| view.model().back_leaves_app()) {
            cx.stop_propagation();
            leave();
            return;
        }
        if !in_a_field {
            return;
        }
        cx.stop_propagation();
        window.blur(cx);
        view.update(cx, |view, cx| {
            view.model().unclaimed_escape();
            cx.notify();
        });
    })
}

/// The window whose host gives a key its place as the key comes ([`install_keys_without_focus`]), by
/// rules of its own for Tab, the picture and a screen reader's cursor: [`keys_keep_a_place`] leaves
/// that window alone. One for the app: a host that installs it has one window.
struct KeysWithoutFocus(gpui::AnyWindowHandle);

impl gpui::Global for KeysWithoutFocus {}

/// A session's frame that draws nothing the focus is on gives the keys a place once it is drawn
/// ([`crate::screens::Keys::place`]). A control that goes while it has the focus (a banner pressed
/// away, a bar that is hidden at rest) would leave them at the window's root otherwise, where no
/// context binds an arrow, Escape or a shortcut of the session, for every later frame.
///
/// Not on a host that finds the place as a key comes, and not under a prompt the window draws, whose
/// buttons have the focus and no context. What the model asked for stands wherever this frame
/// draws it.
fn keys_keep_a_place(model: &AppModel, screen: &Screen, window: &mut Window, cx: &mut App) {
    let asked_as_keys_come = cx
        .try_global::<KeysWithoutFocus>()
        .is_some_and(|keys| keys.0 == window.window_handle());
    if asked_as_keys_come {
        return;
    }
    let place = crate::screens::Keys::place(screen, model.keyboard_open());
    let Some(place) = place else {
        return;
    };
    let place = gpui_ui_kit::Button::focus_handle_for(place, cx);
    window.defer(cx, move |window, cx| {
        // No context: nothing that is drawn has the focus. A place that is not drawn either is
        // asked once, and no frame follows that.
        if window.context_stack().is_empty() && !window.has_active_prompt() {
            window.focus(&place, cx);
        }
    });
}

/// The screens' actions, each a call on `model`'s methods. Launch and End session hold the live
/// runtime as it is now (`AppModel::runtime_actions`); the video region reports its layout
/// through `AppModel::video_hook`, which a layout may call.
/// `drawn` is the screen this frame draws: the arrows' focus map is made from it, so a move can
/// only land on an element that is on screen.
pub fn actions<V: ModelView>(model: &AppModel, drawn: &Rc<Screen>, cx: &mut Context<V>) -> Actions {
    end_closed_forms(model);
    let mut actions = Actions::inert();
    actions.address_changed = field(cx, AppModel::address_changed);
    actions.email_changed = field(cx, AppModel::email_changed);
    // Text for a secure field is taken only from the form that was drawn: once the model has
    // ended that form (`AppModel::form_ends`), what its field still sends before the next frame
    // is refused, whatever sends it (a key, an input method, a fill, a paste).
    let drawn_ends = model.form_ends();
    let password = cx.listener(move |this: &mut V, text: &str, _, cx| {
        if this.model().form_ends() == drawn_ends {
            this.model().password_changed(text);
        }
        cx.notify();
    });
    actions.password_changed = Rc::new(move |text, window, app| password(text, window, app));
    let remember = cx.listener(|this: &mut V, checked: &bool, _, cx| {
        this.model().remember_changed(*checked);
        cx.notify();
    });
    let remember: BoolCb = Rc::new(move |checked, window, app| remember(&checked, window, app));
    actions.remember_changed = remember;
    actions.submit_address = cb(cx, AppModel::submit_address);
    actions.back = cb(cx, AppModel::back);
    actions.form_back = cb(cx, |model| {
        model.form_escape();
    });
    actions.sign_in = cb(cx, AppModel::sign_in);
    actions.cancel_remove = cb(cx, AppModel::cancel_remove);
    if let Some(runtime) = model.runtime_actions() {
        let launch = runtime.launch;
        actions.launch = Rc::new(move |id, _, _| launch(id));
        actions.end_session = cb(cx, |model| {
            model.end_session();
        });
    }
    let engage = model.engage_hook();
    actions.engage = Rc::new(move |_, _| engage());
    let navigate = cx.listener(|this: &mut V, route: &Route, _, cx| {
        let _ = this.model().navigate(*route);
        cx.notify();
    });
    let navigate: RouteCb = Rc::new(move |route, window, app| navigate(&route, window, app));
    actions.navigate = navigate;
    actions.go_back = cb(cx, |model| {
        model.go_back();
    });
    actions.go_forward = cb(cx, |model| {
        model.go_forward();
    });
    actions.pointer_used = cb(cx, AppModel::pointer_used);
    // The arrows' focus map is the drawn frame's: on a library/search page reuse the cached
    // `Arc<FocusMap>` already built for this frame; elsewhere compute it lazily on the first arrow
    // press and keep it until the next frame (owner review 2026-11-25, "scrolling feels rigid").
    let drawn = Rc::clone(drawn);
    let map: Rc<std::cell::OnceCell<Arc<crate::model::spatial::FocusMap>>> = Rc::default();
    if let Some(cached) = model.cached_focus_map(&drawn) {
        let _ = map.set(cached);
    }
    let moved = cx.listener(move |this: &mut V, direction: &Direction, window, cx| {
        let map = map.get_or_init(|| Arc::new(crate::elements::focus_map(&drawn)));
        if let Some(to) = move_focus(map, *direction, window, cx) {
            this.model().reveal(&to);
            ask_hud_reveal(this.focus(), &to);
            cx.notify();
        }
    });
    let move_focus: DirectionCb =
        Rc::new(move |direction, window, app| moved(&direction, window, app));
    actions.move_focus = move_focus;
    let activate = cx.listener(|this: &mut V, id: &str, _, cx| {
        if let Err(refused) = this.model().activate(id) {
            crate::log_line!("photon: \"{id}\" did nothing: {refused}");
        }
        cx.notify();
    });
    let activate: StrCb = Rc::new(move |id, window, app| activate(id, window, app));
    actions.activate = activate;
    actions.library_query = field(cx, AppModel::library_query_changed);
    actions.palette_query = field(cx, AppModel::palette_query_changed);
    let account_field = cx.listener(move |this: &mut V, change: &(String, String), _, cx| {
        use crate::model::account::{PASSWORD_CONFIRM, PASSWORD_CURRENT, PASSWORD_NEW};
        let secure =
            [PASSWORD_CURRENT, PASSWORD_NEW, PASSWORD_CONFIRM].contains(&change.0.as_str());
        if !secure || this.model().form_ends() == drawn_ends {
            this.model().account_field_changed(&change.0, &change.1);
        }
        cx.notify();
    });
    actions.account_field = Rc::new(move |id, text, window, app| {
        account_field(&(id.to_owned(), text.to_owned()), window, app)
    });
    let keyboard = cx.listener(
        |this: &mut V, input: &crate::model::keyboard::Input, _, cx| {
            this.model().keyboard_input(*input);
            cx.notify();
        },
    );
    actions.keyboard = Rc::new(move |input, window, app| keyboard(&input, window, app));
    let palette = cx.listener(|this: &mut V, command: &PaletteCommand, _, cx| {
        this.model().palette_command(*command);
        cx.notify();
    });
    let palette: PaletteCb = Rc::new(move |command, window, app| palette(&command, window, app));
    actions.palette = palette;
    let hud = model.hud_hook();
    actions.hud_placed = Some(Rc::new(move |bounds: Bounds<Pixels>, window| {
        // The resting pill outgrew what the pad keeps clear: draw again now (`hud_hook`).
        if hud(Some(rect(bounds))) {
            window.refresh();
        }
    }));
    // The shelf's content depth: a change redraws, so the picture's room follows it.
    let shelf = model.shelf_hook();
    actions.shelf_fit = Some(Rc::new(move |key, depth, window| {
        if shelf(key, depth) {
            window.refresh();
        }
    }));
    // Touch as game input (phones and tablets): contacts go straight to the model's hook (no
    // listener round trip, so a stick follows its finger within the frame), and a change that
    // shows redraws.
    if crate::model::touch::touch_form(model.form()) {
        let contact = model.touch_hook();
        let area = model.touch_area_hook();
        actions.touch = Some(crate::screens::TouchActions {
            contact: Rc::new(move |phase, pointer, x, y, window| {
                let outcome = contact(phase, pointer, x, y);
                if outcome.redraw {
                    window.refresh();
                }
                outcome
            }),
            area: Rc::new(move |bounds, window| {
                if area(rect(bounds)) {
                    window.refresh();
                }
            }),
            toggle_pad: cb(cx, |model| model.toggle_touch_pad()),
            toggle_split: cb(cx, |model| model.toggle_split()),
        });
    }
    let place = model.video_hook();
    actions.place_video = Some(Rc::new(move |bounds: Bounds<Pixels>, window| {
        place(rect(bounds), f64::from(window.scale_factor()))
    }));
    actions
}

/// The model's artwork setup on GPUI: the disk cache in `dir`, and each decoded image turned into
/// gpui's `RenderImage` (BGRA, one frame) on the cache's worker thread, so the UI thread only ever
/// draws an image that is ready.
pub fn artwork(dir: Option<PathBuf>) -> Artwork {
    Artwork {
        dir,
        prepare: Arc::new(|decoded: Decoded| Arc::new(render_image(decoded)) as ArtImage),
    }
}

/// `decoded` as gpui's image: its pixels in the BGRA order gpui's atlas takes.
pub fn render_image(decoded: Decoded) -> RenderImage {
    let Decoded {
        width,
        height,
        mut rgba,
    } = decoded;
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(width, height, rgba)
        // A size that does not match its pixels cannot come from core's decoder; a clear pixel
        // rather than a panic on a worker.
        .unwrap_or_else(|| image::RgbaImage::new(1, 1));
    RenderImage::new(vec![image::Frame::new(buffer)])
}

/// What each library tile shows this frame (`screens::Ui::art`), asked of the model's artwork
/// cache for the tile's backing size. The grid draws only the rows near the viewport (from where
/// its scroll container laid them out last, `screens::GridFrame`); those tiles ask for their art
/// (the ones on screen or within a screen of it queue a load), the next rows are prefetched, and
/// nothing else is asked. Off the library, ends the model's visit instead (the next library frame
/// reports its paints afresh).
pub fn library_art(
    model: &mut AppModel,
    screen: &Screen,
    window_w: f32,
    scale: f32,
    focus: &Focus,
    focused: Option<&str>,
) -> Art {
    let stage = stage_px(window_w, scale);
    let art = page_art(model, screen, stage, scale, focus, focused);
    model.note_stage_subject(stage_subject(screen, focused), stage);
    let Screen::Frame(crate::screens::Frame {
        palette: Some(palette),
        ..
    }) = screen
    else {
        return art;
    };
    // The open palette's game rows: their 32 × 48 covers, asked for at that size (a tile the
    // page draws already keeps its own).
    let slot = backing_px(crate::theme::metrics::PALETTE_COVER_W, scale);
    let mut set = ArtSet::clone(&art);
    for row in palette.rows() {
        let Some(app_id) = row.app_id else {
            continue;
        };
        if let std::collections::hash_map::Entry::Vacant(entry) = set.tiles.entry(app_id) {
            entry.insert(tile_art(model.home_art(row.art.as_ref(), slot, true)));
        }
    }
    Rc::new(set)
}

/// The width a game's stage art is drawn at, in device pixels: the window's width (`window_w`,
/// points), at least the design's. Home's hero band, the game page's hero and the session's stage
/// all use it, so the hero Home or a game page is drawing is the image the loader draws at once,
/// and a tile's Play finds what [`AppModel::note_stage_subject`] decoded ahead. The window's
/// own size, never a scroll container's last layout (stale away from its page, zero before it).
pub fn stage_px(window_w: f32, scale: f32) -> u32 {
    backing_px(window_w.max(crate::design::WINDOW_W), scale)
}

/// The game a Play would start from what has focus (`focused`): the palette's selected row while
/// the palette is open, else a library tile, a Home rail tile or a game page's Play. `None` off
/// any game, and while a session is on screen.
fn stage_subject(screen: &Screen, focused: Option<&str>) -> Option<uuid::Uuid> {
    use crate::elements::Target;
    let Screen::Frame(frame) = screen else {
        return None;
    };
    if let Some(palette) = &frame.palette {
        return palette
            .rows()
            .find(|row| row.selected)
            .and_then(|row| row.app_id);
    }
    if let crate::screens::Page::Game(game) = &frame.page {
        return Some(game.app_id);
    }
    match focused.and_then(Target::parse)? {
        Target::Open(id)
        | Target::Launch(id)
        | Target::Favourite(id)
        | Target::HomeTile(_, id)
        | Target::HomeTileLaunch(_, id) => Some(id),
        _ => None,
    }
}

/// What the page under the palette shows this frame.
fn page_art(
    model: &mut AppModel,
    screen: &Screen,
    stage: u32,
    scale: f32,
    focus: &Focus,
    focused: Option<&str>,
) -> Art {
    let scroll = &focus.library_scroll;
    let Some(library_arc) = screen.library_arc() else {
        // Known before any tile is drawn, so a prefetch asks for the size the tiles will.
        let width = crate::model::grid::Layout::new(
            &[],
            crate::design::WINDOW_W - tokens::PAGE_PAD - tokens::PAGE_PAD,
        )
        .tile_width;
        model.set_art_slot(backing_px(width, scale));
        model.art_off_screen();
        return match screen {
            Screen::Frame(crate::screens::Frame {
                page: crate::screens::Page::Home(home),
                ..
            }) => home_art(model, home, stage, scale, focus),
            Screen::Frame(crate::screens::Frame {
                page: crate::screens::Page::Game(game),
                ..
            }) => game_art(model, game, stage, scale, focus),
            // The loader and the failure card sit over the game's hero art.
            // The HUD's beam takes the game's accent, and a swap holds the target's art.
            Screen::Session(session) => {
                let slot = stage;
                let scene = session.loader.is_some()
                    || session.failure.is_some()
                    || session.hud.as_ref().is_some_and(|hud| hud.swap.is_some());
                let hero = session
                    .art
                    .as_ref()
                    .filter(|_| scene)
                    .map(|art| model.home_art(Some(art), slot, true));
                model.note_stage_art(hero.as_ref().map(crate::model::TileArt::kind));
                let hero = hero.map(tile_art);
                // Switch game's covers, through the library's cache at their tile size: what
                // memory has, a load queued for the rest while the section is open.
                let cover = backing_px(crate::theme::hud::GAME_TILE_W, scale);
                let mut kinds = std::collections::HashMap::new();
                let tiles = session
                    .hud
                    .as_ref()
                    .filter(|hud| hud.tab == Some(crate::model::hud::HudTab::Games))
                    .map(|hud| {
                        hud.games
                            .iter()
                            .map(|game| {
                                let shown = model.home_art(game.art.as_ref(), cover, true);
                                kinds.insert(game.app_id, shown.kind());
                                (game.app_id, tile_art(shown))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                model.note_hud_art(kinds);
                Rc::new(ArtSet {
                    hero,
                    tiles,
                    accent: model.art_accent(session.art.as_ref(), slot),
                    ..ArtSet::default()
                })
            }
            _ => Art::default(),
        };
    };
    let library = library_arc.as_ref();
    let (width, fit) = GridFrame::params(library, scroll);
    let layout = model.grid_layout(library_arc, width, fit);
    let frame = GridFrame::with_layout(layout, scroll);
    let slot = backing_px(frame.layout.tile_width, scale);
    model.set_art_slot(slot);
    // Whether the grid is moving: first draws are spread over frames only then.
    model.note_library_offset(f64::from(scroll.offset().y));
    let count = library.items.len();
    let ahead = PREFETCH_ROWS * frame.layout.columns;
    let (visible, prefetch) =
        frame
            .layout
            .items_wanted((frame.top, frame.top + frame.height), count, ahead);
    model.prefetch_rows(
        library.items[prefetch]
            .iter()
            .filter_map(|item| item.art.clone())
            .collect(),
    );
    let tiles = frame
        .items()
        .into_iter()
        .filter_map(|index| library.items.get(index).map(|item| (index, item)))
        .map(|(index, item)| {
            let on_screen = visible.contains(&index);
            let shown = tile_art(model.tile_art(item.id, item.art.as_ref(), slot, on_screen));
            (item.id, shown)
        })
        .collect();
    // The subject's accent (§3.1): the ring and glow take the focused tile's art.
    let accent = screen
        .library_subject(focused)
        .and_then(|item| model.art_accent(item.art.as_ref(), slot));
    Rc::new(ArtSet {
        tiles,
        accent,
        grid_frame: Some((Arc::clone(library_arc), Rc::new(frame))),
        ..ArtSet::default()
    })
}

/// What Home's tiles, hero and logo show this frame. Each rail builds only the tiles near its
/// viewport (`home_view`); those inside it queue a load, the margin shows what memory has. The
/// hero's art is asked for at the band's width, the logo at its box's.
fn home_art(
    model: &mut AppModel,
    home: &crate::screens::Home,
    stage: u32,
    scale: f32,
    focus: &Focus,
) -> Art {
    use crate::model::home::{tiles_near, tiles_visible, TILE_W};
    let slot = backing_px(TILE_W, scale);
    let mut tiles = std::collections::HashMap::new();
    for rail in &home.rails {
        let scroll = focus.rail_scroll(rail);
        let (left, width) = crate::screens::rail_viewport(&scroll);
        let count = rail.tiles.len();
        let visible = tiles_visible(count, left, width);
        for index in tiles_near(count, left, width) {
            let tile = &rail.tiles[index];
            if tiles.contains_key(&tile.app_id) {
                continue;
            }
            let shown = model.home_art(tile.art.as_ref(), slot, visible.contains(&index));
            tiles.insert(tile.app_id, tile_art(shown));
        }
    }
    let (hero, logo, accent) = match &home.hero {
        crate::screens::HeroPanel::Featured(featured) => {
            let band = stage;
            let hero = model.home_art(featured.art.as_ref(), band, true);
            let logo = featured.logo.as_ref().map(|logo| {
                model.home_art(Some(logo), backing_px(tokens::STAGE_LOGO_W, scale), true)
            });
            (
                featured.art.as_ref().map(|_| tile_art(hero)),
                logo.map(tile_art),
                model.art_accent(featured.art.as_ref(), band),
            )
        }
        _ => (None, None, None),
    };
    Rc::new(ArtSet {
        tiles,
        hero,
        logo,
        accent,
        grid_frame: None,
    })
}

/// What a game page's hero, logo and More like this tiles show this frame: the hero at the band's
/// width, the logo at its box's, the rail's tiles as Home's are.
fn game_art(
    model: &mut AppModel,
    game: &crate::screens::Game,
    stage: u32,
    scale: f32,
    focus: &Focus,
) -> Art {
    use crate::model::home::{tiles_near, tiles_visible, TILE_W};
    let mut tiles = std::collections::HashMap::new();
    if let Some(rail) = &game.related {
        let slot = backing_px(TILE_W, scale);
        let scroll = focus.rail_scroll(rail);
        let (left, width) = crate::screens::rail_viewport(&scroll);
        let count = rail.tiles.len();
        let visible = tiles_visible(count, left, width);
        for index in tiles_near(count, left, width) {
            let tile = &rail.tiles[index];
            let shown = model.home_art(tile.art.as_ref(), slot, visible.contains(&index));
            tiles.insert(tile.app_id, tile_art(shown));
        }
    }
    let hero = game
        .art
        .as_ref()
        .map(|art| tile_art(model.home_art(Some(art), stage, true)));
    let logo = game.logo.as_ref().map(|logo| {
        tile_art(model.home_art(Some(logo), backing_px(tokens::STAGE_LOGO_W, scale), true))
    });
    Rc::new(ArtSet {
        tiles,
        hero,
        logo,
        accent: model.art_accent(game.art.as_ref(), stage),
        grid_frame: None,
    })
}

/// The model's art as the screens draw it.
fn tile_art(shown: crate::model::TileArt) -> TileArt {
    match shown {
        crate::model::TileArt::Image(image) => image
            .downcast::<RenderImage>()
            .map_or(TileArt::Placeholder, TileArt::Image),
        crate::model::TileArt::Loading => TileArt::Loading,
        crate::model::TileArt::Placeholder => TileArt::Placeholder,
    }
}

/// Carry out the model's scroll request for the grid (`AppModel::take_scroll_request`): back to
/// the top, to a letter's first heading, or just far enough to show a tile focus moved to. Call
/// before the frame's art and render, which read the same scroll handle.
pub fn apply_scroll(model: &mut AppModel, screen: &Screen, focus: &Focus) {
    let Some(request) = model.take_scroll_request() else {
        return;
    };
    if let Screen::Frame(crate::screens::Frame {
        page: crate::screens::Page::Home(home),
        ..
    }) = screen
    {
        if let ScrollRequest::Reveal(id) = request {
            reveal_on_home(home, &id, focus);
        }
        return;
    }
    if let Screen::Frame(crate::screens::Frame {
        page: crate::screens::Page::Game(game),
        ..
    }) = screen
    {
        if let ScrollRequest::Reveal(id) = request {
            reveal_on_game(game, &id, focus);
        }
        return;
    }
    let scroll = &focus.library_scroll;
    let Some(library_arc) = screen.library_arc() else {
        return;
    };
    let library = library_arc.as_ref();
    let (width, fit) = GridFrame::params(library, scroll);
    let layout = model.grid_layout(library_arc, width, fit);
    let frame = GridFrame::with_layout(layout, scroll);
    let to = match request {
        ScrollRequest::Top => Some(0.0),
        ScrollRequest::Letter(letter) => frame.layout.letter_top(&library.blocks, letter),
        ScrollRequest::Reveal(id) => library
            .items
            .iter()
            .position(|item| crate::elements::app_open(item.id) == id)
            .and_then(|index| frame.layout.item_top(index))
            .and_then(|(top, height)| {
                crate::model::grid::Layout::reveal(top, height, frame.top, frame.height)
            }),
    };
    if let Some(to) = to {
        let current = scroll.offset();
        scroll.set_offset(gpui::point(current.x, crate::theme::len(-to.max(0.0))));
    }
}

/// Bring Home's element `id` into view: the page down to its section (the hero for its buttons,
/// a rail for its tiles, the foot), and a rail across to the tile.
fn reveal_on_home(home: &crate::screens::Home, id: &str, focus: &Focus) {
    use crate::model::grid::Layout;
    use crate::model::home::{tile_left, HomeLayout, RAIL_PAD, TILE_W};
    let page = &focus.home_scroll;
    let viewport = crate::theme::unscaled(page.bounds().size.height);
    let tv = crate::theme::layout().tv;
    let stage = crate::design::stage_height_on(crate::design::Stage::Home, viewport, tv);
    let layout = HomeLayout::of(home, stage);
    let found = home.rails.iter().enumerate().find_map(|(at, rail)| {
        rail.tiles
            .iter()
            .position(|tile| crate::elements::rail_tile(rail, tile.app_id) == id)
            .map(|index| (at, rail, index))
    });
    let span = match found {
        Some((at, _, _)) => layout.rails.get(at).copied(),
        None if id == crate::elements::HOME_OPEN_LIBRARY => layout.foot,
        None => layout.hero,
    };
    if let Some(span) = span {
        // The strip is laid over the page's top (the stage bleeds under it): what is under the
        // strip is not in view. On the TV layout the strip is the overscan margin taller, and the
        // bottom margin is not in view either (`design::reveal_insets`).
        let (above, below) = crate::design::reveal_insets(tv);
        let strip = crate::theme::tokens::TOPBAR_H + above;
        let top = (-crate::theme::unscaled(page.offset().y)).max(0.0);
        // On the TV layout a rail that takes focus comes up under the strip, as a TV's rows do
        // (the focused row in one place, the page moving under it): revealed just enough, the
        // stage's kicker came to rest under the faded strip's label.
        let reveal = if tv && found.is_some() {
            Some(span.top - strip).filter(|to| (to - top).abs() > crate::theme::hud::SCROLL_SLACK)
        } else {
            Layout::reveal(span.top - strip, span.height, top, viewport - strip - below)
        };
        if let Some(to) = reveal {
            page.set_offset(gpui::point(
                page.offset().x,
                crate::theme::len(-to.max(0.0)),
            ));
        }
    }
    if let Some((_, rail, index)) = found {
        let track = focus.rail_scroll(rail);
        let left = (-crate::theme::unscaled(track.offset().x)).max(0.0);
        // Inside the TV layout's ring room, which pads the track's ends.
        let width =
            crate::theme::unscaled(track.bounds().size.width) - crate::theme::ring_room_both();
        // The track's padding on both sides keeps the focus ring inside it.
        let x = tile_left(index);
        if let Some(to) = Layout::reveal(x, TILE_W + RAIL_PAD + RAIL_PAD, left, width) {
            track.set_offset(gpui::point(
                crate::theme::len(-to.max(0.0)),
                track.offset().y,
            ));
        }
    }
}

/// Bring a game page's element `id` into view: the page to the top for the hero's controls, down
/// to More like this for its tiles, and the rail across to the tile.
fn reveal_on_game(game: &crate::screens::Game, id: &str, focus: &Focus) {
    use crate::model::home::{tile_left, RAIL_PAD, TILE_W};
    let page = &focus.game_scroll;
    let Some((index, rail)) = game.related.as_ref().and_then(|rail| {
        rail.tiles
            .iter()
            .position(|tile| crate::elements::rail_tile(rail, tile.app_id) == id)
            .map(|index| (index, rail))
    }) else {
        // A hero control: the hero is the page's top.
        page.set_offset(gpui::point(page.offset().x, px(0.0)));
        return;
    };
    // The rail is the page's last section: scroll to the bottom (the scroll handle clamps).
    page.set_offset(gpui::point(page.offset().x, -page.max_offset().y));
    let track = focus.rail_scroll(rail);
    let left = (-crate::theme::unscaled(track.offset().x)).max(0.0);
    let width = crate::theme::unscaled(track.bounds().size.width) - crate::theme::ring_room_both();
    let x = tile_left(index);
    if let Some(to) =
        crate::model::grid::Layout::reveal(x, TILE_W + RAIL_PAD + RAIL_PAD, left, width)
    {
        track.set_offset(gpui::point(
            crate::theme::len(-to.max(0.0)),
            track.offset().y,
        ));
    }
}

/// Hand the frame's art back to the model once the frame is presented (gpui's next frame
/// callback, as the driver's other painted stamps: README, "Events and timings"): what each tile
/// shows, and the art it drew for the first time. Then free the GPU textures of the images no
/// longer drawn and of those the cache evicted (`Window::drop_image`; drawn again later, an image
/// is uploaded again).
pub fn report_art_paints<V: ModelView>(view: &mut V, window: &mut Window, cx: &mut Context<V>) {
    let frame = view.model().take_art_frame();
    for image in view.model().take_released_art() {
        if let Ok(image) = image.downcast::<RenderImage>() {
            let _ = window.drop_image(image);
        }
    }
    let Some(frame) = frame else {
        return;
    };
    let this = cx.weak_entity();
    window.on_next_frame(move |_, cx| {
        let _ = this.update(cx, |view, _| view.model().art_drawn(frame));
    });
}

/// GPUI bounds as the model's [`Rect`].
pub fn rect(bounds: Bounds<Pixels>) -> Rect {
    Rect {
        x: f64::from(bounds.origin.x),
        y: f64::from(bounds.origin.y),
        width: f64::from(bounds.size.width),
        height: f64::from(bounds.size.height),
    }
}

/// The model's [`Rect`] as GPUI bounds (the inverse of [`rect`]: points are `f32` both ways).
pub fn bounds(rect: Rect) -> Bounds<Pixels> {
    Bounds {
        origin: gpui::point(px(rect.x as f32), px(rect.y as f32)),
        size: gpui::size(px(rect.width as f32), px(rect.height as f32)),
    }
}

/// The focus handle the model asks for.
pub fn focus_handle(focus: &Focus, target: FocusTarget, cx: &mut App) -> FocusHandle {
    match target {
        FocusTarget::Address => focus.address.clone(),
        FocusTarget::Email => focus.email.clone(),
        FocusTarget::Password => focus.password.clone(),
        FocusTarget::Dialog => focus.dialog.clone(),
        // Kit buttons and the frame's bar items share the kit's handle registry by element id.
        FocusTarget::Element(id) => {
            gpui_ui_kit::Button::focus_handle_for(SharedString::from(id), cx)
        }
    }
}

/// The element of `map` that has GPUI focus, by its id. Asked of each spot's handle rather than
/// read from `Window::focused_element_id`: in the gpui fork at this rev a view whose prepaint is
/// reused (not re-rendered this frame) drops its element-focus registrations
/// (`Window::reuse_prepaint` copies hitboxes, tooltips and the dispatch tree, not the
/// `element_focus_registry`), so that query answers `None` for a focused element of an unchanged
/// view. To report upstream.
/// Nothing focused (the common case after a click elsewhere, or a window with no focus yet)
/// answers at once, with no handle looked up.
pub fn focused_in(map: &FocusMap, window: &Window, cx: &mut App) -> Option<String> {
    focused_among(map.spots.iter().map(|spot| spot.id.as_str()), window, cx)
}

/// Whether a text field on `screen` (a plain or a secure one) has GPUI focus: the Edit menu's
/// items are live only then. Asked every frame: nothing focused answers at once, and the fields
/// are listed without the screen's per-row elements (`elements::text_fields`).
pub fn text_field_focused(screen: &Screen, focus: &Focus, window: &Window, cx: &mut App) -> bool {
    focused_text_field(screen, focus, window, cx).is_some()
}

/// The element id of the text field on `screen` that has GPUI focus, if one has: tvOS's Select
/// opens the on-screen keyboard on it (`AppModel::pad_activate`).
pub fn focused_text_field(
    screen: &Screen,
    focus: &Focus,
    window: &Window,
    cx: &mut App,
) -> Option<String> {
    window.focused(cx)?;
    let fields = crate::elements::text_fields(screen);
    let ids = fields.iter().map(|element| element.id.as_str());
    focused_among_with(Some(focus), ids, window, cx)
}

/// Which of `ids` (kit buttons and the frame's bar items, by element id) has GPUI focus.
fn focused_among<'a>(
    ids: impl Iterator<Item = &'a str>,
    window: &Window,
    cx: &mut App,
) -> Option<String> {
    focused_among_with(None, ids, window, cx)
}

/// The focus handle of the element `id`: a form's field by the view's own handle (`focus`), any
/// other by the kit's registry.
fn handle_of(focus: Option<&Focus>, id: &str, cx: &mut App) -> FocusHandle {
    use crate::elements::{ADD_SERVER_ADDRESS, SIGN_IN_EMAIL, SIGN_IN_PASSWORD, SIGN_IN_REMEMBER};
    if let Some(focus) = focus {
        match id {
            ADD_SERVER_ADDRESS => return focus.address.clone(),
            SIGN_IN_EMAIL => return focus.email.clone(),
            SIGN_IN_PASSWORD => return focus.password.clone(),
            SIGN_IN_REMEMBER => return focus.remember.clone(),
            _ => {}
        }
    }
    gpui_ui_kit::Button::focus_handle_for(SharedString::from(id.to_owned()), cx)
}

fn focused_among_with<'a>(
    focus: Option<&Focus>,
    ids: impl Iterator<Item = &'a str>,
    window: &Window,
    cx: &mut App,
) -> Option<String> {
    window.focused(cx)?;
    for id in ids {
        if handle_of(focus, id, cx).is_focused(window) {
            return Some(id.to_owned());
        }
    }
    None
}

/// Move focus by `map` from what is focused now (`model::spatial`); the element focus went to.
pub fn move_focus(
    map: &FocusMap,
    direction: Direction,
    window: &mut Window,
    cx: &mut App,
) -> Option<String> {
    move_focus_with(None, map, direction, window, cx)
}

/// [`move_focus`], with the forms' field handles (`focus`) known.
fn move_focus_with(
    focus: Option<&Focus>,
    map: &FocusMap,
    direction: Direction,
    window: &mut Window,
    cx: &mut App,
) -> Option<String> {
    let from = focused_among_with(
        focus,
        map.spots.iter().map(|spot| spot.id.as_str()),
        window,
        cx,
    );
    let to = map.step(from.as_deref(), direction)?.to_owned();
    let handle = handle_of(focus, &to, cx);
    window.focus(&handle, cx);
    Some(to)
}

/// A key or pad move put focus on `to`: when it is one of the HUD's controls, bring it into the
/// shelf's view on the frames after it is drawn ([`reveal_hud`]). A hover or a click never does.
fn ask_hud_reveal(focus: Option<&Focus>, to: &str) {
    if let Some(focus) = focus.filter(|_| to.starts_with("hud.")) {
        focus.hud_reveal.set(true);
    }
}

/// The shelf scrolled just far enough to show the control a key or pad move focused (council
/// round 2): its anchor records where it was laid out this frame, so the scroll is the next
/// frame's. Call from the view's `render`.
pub fn reveal_hud(focus: &Focus, window: &mut Window) {
    // This frame's shelf says again whether its focused control holds the anchor.
    focus.hud_anchored.set(false);
    if focus.hud_reveal.take() {
        let anchor = focus.hud_anchor.clone();
        let anchored = Rc::clone(&focus.hud_anchored);
        window.on_next_frame(move |window, cx| {
            // A bar glyph holds no anchor: its last place is another control's.
            if anchored.get() {
                anchor.scroll_into_view(window, cx);
            }
        });
    }
}

/// Carry out what the controller asked for since the last frame (`AppModel::take_ui_commands`):
/// move focus, or press the focused element. Call from the view's `render`, deferred past the
/// frame: that frame's screen is the one focus moves on.
pub fn apply_ui_commands<V: ModelView>(view: &mut V, window: &mut Window, cx: &mut Context<V>) {
    apply_ui_commands_on(view, None, window, cx);
}

/// [`apply_ui_commands`] as the model's events are drained, between frames: only while the
/// model's screen is still the one the view last drew ([`ModelView::drawn_map`]). The rest is left
/// queued for the deferred call after the next frame (the drain asked for that frame).
fn apply_drained_ui_commands<V: ModelView>(view: &mut V, window: &mut Window, cx: &mut Context<V>) {
    let drawn = view.drawn_map().cloned();
    apply_ui_commands_on(view, drawn, window, cx);
}

/// Whether the focus handles drawn for the screen whose map is `drawn` are good for the screen
/// whose map is `now`: the same focusable elements in the same places.
pub(crate) fn still_drawn(drawn: &FocusMap, now: &FocusMap) -> bool {
    drawn == now
}

/// `drawn`: the map of the screen last drawn; `None` when the model's screen is that screen
/// (the call deferred past a frame).
fn apply_ui_commands_on<V: ModelView>(
    view: &mut V,
    drawn: Option<FocusMap>,
    window: &mut Window,
    cx: &mut Context<V>,
) {
    let commands = view.model().take_ui_commands();
    if commands.is_empty() {
        return;
    }
    let mut map = {
        let screen = view.model().screen();
        view.model().focus_map(&screen)
    };
    let drawn = drawn.map(Arc::new).unwrap_or_else(|| Arc::clone(&map));
    let focus = view.focus().cloned();
    let mut commands = commands.into_iter();
    while let Some(command) = commands.next() {
        // The screen changed since the frame was drawn (a press before this one navigated, or an
        // event drained before the batch did): its elements have no focus handles on screen yet,
        // so this command and the rest wait for the frame that draws it.
        if !(Arc::ptr_eq(&drawn, &map) || still_drawn(&drawn, &map)) {
            view.model()
                .requeue_ui_commands(std::iter::once(command).chain(commands).collect());
            cx.notify();
            return;
        }
        let focused = |window: &Window, cx: &mut App| {
            focused_among_with(
                focus.as_ref(),
                map.spots.iter().map(|spot| spot.id.as_str()),
                window,
                cx,
            )
        };
        match command {
            UiCommand::Move(direction) => {
                if let Some(to) = move_focus_with(focus.as_ref(), &map, direction, window, cx) {
                    // The stick chose End session: its ring, drawn by the next frame, is one the
                    // person asked for (`screens::seen_ring`).
                    if let Some(focus) = focus.as_ref().filter(|_| to == crate::elements::HUD_EXIT)
                    {
                        focus.end_ring.pad_moved_here();
                    }
                    view.model().reveal(&to);
                    view.pad_stepped();
                    ask_hud_reveal(focus.as_ref(), &to);
                    cx.notify();
                }
            }
            UiCommand::Activate => {
                let Some(id) = focused(window, cx) else {
                    continue;
                };
                // End session is pressed only under a ring the person saw (`screens::seen_ring`).
                // The model shows the controller's ring for this press already: the frame after
                // it draws the ring, and the next press ends the session.
                if id == crate::elements::HUD_EXIT
                    && !focus
                        .as_ref()
                        .is_none_or(|focus| focus.end_ring.pad_press())
                {
                    cx.notify();
                    continue;
                }
                if let Err(refused) = view.model().pad_activate(&id) {
                    crate::log_line!("photon: the controller's press did nothing: {refused}");
                }
                cx.notify();
            }
            // X and Menu / Start act on the focused tile or page: the model reads its id.
            UiCommand::Play | UiCommand::GameActions => {
                let Some(id) = focused(window, cx) else {
                    continue;
                };
                let model = view.model();
                if command == UiCommand::Play {
                    model.pad_play(&id);
                } else {
                    model.pad_game_actions(&id);
                }
                cx.notify();
            }
        }
        let screen = view.model().screen();
        map = view.model().focus_map(&screen);
    }
}

/// The TV form's strip fades while focus is down the page (§4, Couch mode): on the frame, with
/// focus on a content spot below its first row.
pub fn strip_faded(screen: &Screen, focused: Option<&str>) -> bool {
    crate::theme::layout().tv
        && match (screen, focused) {
            (Screen::Frame(_), Some(id)) => strip_faded_in(&crate::elements::focus_map(screen), id),
            _ => false,
        }
}

fn strip_faded_in(map: &FocusMap, id: &str) -> bool {
    crate::theme::layout().tv
        && map
            .spots
            .iter()
            .find(|spot| spot.id == id)
            .is_some_and(|spot| {
                spot.region == crate::model::spatial::Region::Content && spot.row > 0
            })
}

/// Focus left the open account menu (Tab past its items, an arrow to the side of its avatar): the
/// menu closes. Every host asks in its view's `render`, with the frame's ring. This frame still
/// draws the menu, and a notify in a `render` is lost, so it asks for the frame after it.
pub fn menu_follows_focus(model: &mut AppModel, ring: &Ring, window: &Window) {
    if !model.account_menu_open() {
        return;
    }
    model.account_menu_focus_moved(ring.focused.as_deref());
    if !model.account_menu_open() {
        let view = window.current_view();
        window.on_next_frame(move |_, cx| cx.notify(view));
    }
}

/// The focus ring for this frame: on the focused element of `screen`'s focus map, after a key
/// press or a controller's move (not after a click).
///
/// End session keeps the focus only while a session's frame draws it. Where it does not (a loader
/// or a card over the picture, a game being swapped, the bar hidden), the focus goes to where it
/// rests ([`crate::model::hud::rest_focus`]) after this frame: the button that comes back into
/// view is then not the one a key presses. While the game has the input the model has asked the
/// focus onto the picture already (`AppModel::follow_capture`), from End session as from Menu.
///
/// The bar's chevron is one button with two names: Menu at rest, Close while the menu is open. A
/// focus that rests on the one this frame does not draw goes to the other, where the frame draws
/// it, and in this very frame, not after it: the toolkit draws a changed window for a key before
/// it looks for the key's place, and a focus on a control that frame does not draw leaves the key
/// outside the session's menu (a pilot's summon and Escape with no frame between them). It is no
/// move of the person's: nothing is armed by it, and where the model asks the focus to go after
/// the menu opens or closes is unchanged. Where the frame draws neither (the input captured, a
/// loader) nothing happens here. Under a loader End session's rule above may then rest the focus
/// on Menu, and the frame that draws the bar again, open or closed, finds it by this one; while
/// the game has the input the focus is on the picture, and this rule has nothing to move.
pub fn ring(model: &AppModel, screen: &Screen, window: &mut Window, cx: &mut App) -> Ring {
    let end = gpui_ui_kit::Button::focus_handle_for(crate::elements::HUD_EXIT, cx);
    let end_focused = end.is_focused(window);
    // In the frame, its focus map (every focusable element there, and only those: a tile's heart
    // and Play take no focus). Elsewhere every button the screen draws: the forms' and dialogs'
    // buttons wear the ring too. Fields and checkboxes keep the kit's own focus style.
    let map = matches!(screen, Screen::Frame(_)).then(|| model.focus_map(screen));
    let focused = if let Some(map) = &map {
        focused_in(map, window, cx)
    } else {
        let elements = crate::elements::elements(screen);
        let end_drawn = elements
            .iter()
            .any(|element| element.id == crate::elements::HUD_EXIT);
        if end_focused && !end_drawn && screen.is_session() {
            let rest = crate::model::hud::rest_focus(model.form());
            let rest = gpui_ui_kit::Button::focus_handle_for(SharedString::from(rest), cx);
            window.defer(cx, move |window, cx| {
                if end.is_focused(window) {
                    window.focus(&rest, cx);
                }
            });
        }
        let drawn = |id: &str| elements.iter().any(|element| element.id == id);
        for (gone, shown) in [
            (crate::elements::HUD_MENU, crate::elements::HUD_CLOSE),
            (crate::elements::HUD_CLOSE, crate::elements::HUD_MENU),
        ] {
            if !drawn(gone)
                && drawn(shown)
                && gpui_ui_kit::Button::focus_handle_for(gone, cx).is_focused(window)
            {
                let shown = gpui_ui_kit::Button::focus_handle_for(shown, cx);
                window.focus(&shown, cx);
            }
        }
        keys_keep_a_place(model, screen, window, cx);
        let buttons = elements
            .iter()
            .filter(|element| element.kind == crate::elements::ElementKind::Button)
            .map(|element| element.id.as_str());
        focused_among(buttons, window, cx)
    };
    let strip_faded = match (&map, focused.as_deref()) {
        (Some(map), Some(id)) => strip_faded_in(map, id),
        _ => false,
    };
    Ring {
        focused: focused.map(SharedString::from),
        visible: window.last_input_was_keyboard() || model.pad_focus_visible(),
        inactive: !window.is_window_active(),
        end_focused,
        strip_faded,
        contrast: crate::theme::high_contrast(cx),
        appearance: crate::theme::appearance(cx),
    }
}
