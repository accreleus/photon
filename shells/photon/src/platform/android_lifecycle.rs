//! What the activity's life means for the app: iOS's rules (`apple-mobile/src/lib.rs`, its scene
//! calls), through the same shared entry points (`frames::Scene`, `AppModel::{window_key_changed,
//! entered_background, entering_foreground}`), so there is one policy for a session left behind.
//! The host (`android/src/lib.rs`) hands over what `gpui_android` makes of Android's callbacks.
//! Nothing here is Android's, so it is tested on any host.
//!
//! | Android | iOS | What it does |
//! |---|---|---|
//! | paused, or without the focus: a dialog, the notification shade, a split screen's other half | `sceneWillResignActive` | input stops and what is held is released; the stream and the frames go on ([`Foreground::deactivated`]) |
//! | stopped: the home screen, another app, the lock screen | `sceneDidEnterBackground` | frames and timers stop; a session playing is left running on the host and its media dropped, a launch on its way is ended ([`Foreground::{hidden, leave, left}`]) |
//! | started | `sceneWillEnterForeground` | frames and timers again ([`Foreground::shown`]) |
//! | resumed with the focus | `sceneDidBecomeActive` | input again; a session left running is rejoined within the server's grace, and past it the could-not-rejoin card shows ([`Foreground::activated`]) |

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::sync::mpsc;
use std::task::{Poll, Waker};

use quasar_client_core::thread::recv_timeout;
use quasar_client_core::timing::{Duration, Instant};

use crate::frames::Scene;
use crate::model::{AppModel, Backgrounded, Backgrounding, QuitBudget};

/// How long a quit may hold GPUI's thread in all, while Java's `onDestroy` waits for it: what
/// `QuitBudget::MOBILE` takes by itself.
const QUIT_WITHIN: Duration = Duration::from_secs(3);

/// What a quit has left for the sessions and the storage at the least, however long the leaving
/// before it took.
const QUIT_FLOOR: Duration = Duration::from_millis(300);

/// `QuitBudget::MOBILE`, cut down to `left` in all. Storage has a third, as there.
fn quit_budget(left: Duration) -> QuitBudget {
    let whole = QuitBudget::MOBILE;
    let storage = whole.storage.min(left / 3);
    QuitBudget {
        storage,
        sessions: whole.sessions.min(left.saturating_sub(storage)),
        ..whole
    }
}

/// The software keyboard goes with the app, and Android may take it before it says that the app is
/// leaving. One that went no longer than this before is taken to have gone so.
const KEYBOARD_GOES_WITH_APP: Duration = Duration::from_secs(1);

/// The software keyboard as the app left the front.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum KeyboardLeft {
    /// The app had asked for none, or the person had closed it.
    #[default]
    Away,
    /// It went just before: with the app if it is stopping, by the person if it only lost the focus.
    JustGone,
    /// It was up, as far as is known.
    Up,
}

impl KeyboardLeft {
    /// `asked`: when the app asked for it last. `gone`: when it last went, none while it is up or where
    /// nothing ever showed that it was.
    fn at(left: Instant, asked: Option<Instant>, gone: Option<Instant>) -> Self {
        match (asked, gone) {
            (None, _) => KeyboardLeft::Away,
            (Some(asked), Some(gone)) if gone > asked => {
                if left.saturating_duration_since(gone) < KEYBOARD_GOES_WITH_APP {
                    KeyboardLeft::JustGone
                } else {
                    KeyboardLeft::Away
                }
            }
            _ => KeyboardLeft::Up,
        }
    }

    /// Whether it is to be asked for again. Also after a return without a stop, for one that was up: from
    /// Home and back within a moment Android brings the window forward and hides it.
    fn comes_back(self, stopped: bool) -> bool {
        match self {
            KeyboardLeft::Away => false,
            KeyboardLeft::JustGone => stopped,
            KeyboardLeft::Up => true,
        }
    }
}

/// The host's view, as far as these rules reach into it.
pub trait App {
    fn model(&mut self) -> &mut AppModel;
    /// Give the display's wake hold back. A frame that shows a stream takes it again.
    fn release_wake(&mut self);
    /// When the app last asked for the software keyboard, none once it wants none; and when it last
    /// went, none while it is up, or where nothing ever showed that it was.
    fn keyboard(&self) -> (Option<Instant>, Option<Instant>);
    /// The app is in front again, and the software keyboard is to be as it was: ask for it if a field
    /// has the focus. Android asks for none by itself (`GpuiActivity.appAsksForKeyboard`).
    fn ask_for_keyboard_again(&mut self);
}

/// Whether the app is on screen and in front, and what waits for it to be. GPUI's thread only.
#[derive(Default)]
pub struct Foreground {
    scene: Scene,
    active: Cell<bool>,
    keyboard: Cell<KeyboardLeft>,
    /// The activity stopped since it was last in front.
    stopped: Cell<bool>,
    waiting: RefCell<Vec<Waker>>,
    /// Ends with the last [`Leaving`]'s wait.
    leaving: RefCell<Option<mpsc::Receiver<()>>>,
}

/// What leaving the screen left running. The wait blocks: off GPUI's thread.
#[must_use = "the session's media is gone only once it was waited for"]
pub struct Leaving {
    model: Backgrounding,
    _over: mpsc::Sender<()>,
}

impl Leaving {
    /// At most `BackgroundBudget::MOBILE`. Android lets a process run on for some time after its
    /// last activity stopped, before it may freeze it.
    pub fn wait(self) -> Backgrounded {
        self.model.wait()
    }
}

impl Foreground {
    /// Frames may be drawn and timers may run: from the activity's start to its stop.
    pub fn on_screen(&self) -> bool {
        self.scene.may_draw()
    }

    /// In front, with the input focus.
    pub fn is_active(&self) -> bool {
        self.active.get()
    }

    /// Resolves while the app is on screen: at once, or when it is back. What repeats waits here,
    /// so that nothing of the app's wakes a phone that shows something else.
    pub fn until_on_screen(&self) -> impl Future<Output = ()> + '_ {
        self.until(Self::on_screen)
    }

    /// Resolves while the app is active: at once, or when it is again.
    pub fn until_active(&self) -> impl Future<Output = ()> + '_ {
        self.until(Self::is_active)
    }

    fn until(&self, reached: fn(&Self) -> bool) -> impl Future<Output = ()> + '_ {
        std::future::poll_fn(move |cx| {
            if reached(self) {
                return Poll::Ready(());
            }
            self.waiting.borrow_mut().push(cx.waker().clone());
            Poll::Pending
        })
    }

    fn wake(&self) {
        for waiting in self.waiting.take() {
            waiting.wake();
        }
    }

    pub fn shown(&self) {
        self.scene.entering_foreground();
        self.wake();
    }

    /// The refresh runs here rather than at the next one, so that the loader of a session being
    /// rejoined, or the card, is on the frame this asks for, never Home first.
    pub fn activated(&self, app: Option<&mut impl App>) {
        self.active.set(true);
        let comes_back = self.keyboard.take().comes_back(self.stopped.take());
        if let Some(app) = app {
            if comes_back {
                app.ask_for_keyboard_again();
            }
            let model = app.model();
            model.window_key_changed(true);
            model.entering_foreground();
            model.tick();
        }
        self.wake();
    }

    pub fn deactivated(&self, app: Option<&mut impl App>) {
        self.active.set(false);
        if let Some(app) = app {
            let (asked, gone) = app.keyboard();
            self.keyboard
                .set(KeyboardLeft::at(Instant::now(), asked, gone));
            app.model().window_key_changed(false);
        }
    }

    /// Nothing is drawn from now on; the app was deactivated before. `task` ([`Foreground::leave`],
    /// and [`Foreground::left`] after its wait) is handed to `queue`; a return before its turn makes
    /// it stale, and it is dropped unrun, so a session is not let go for a stop that is over
    /// (`frames::Scene::entered_background`).
    pub fn hidden<C>(
        &self,
        queue: impl FnOnce(Box<dyn FnOnce(&mut C)>),
        task: impl FnOnce(&mut C) + 'static,
    ) {
        self.stopped.set(true);
        self.scene.entered_background(queue, task);
    }

    /// What the app does about being off screen. Wait for what this returns, then call
    /// [`Foreground::left`].
    pub fn leave(&self, app: &mut impl App) -> Leaving {
        let model = app.model().entered_background();
        let (over, leaving) = mpsc::channel();
        self.leaving.replace(Some(leaving));
        Leaving { model, _over: over }
    }

    /// The activity is being destroyed, which may follow its stop at once (swiped from the recent
    /// apps, or made again for a change the manifest does not list). Call it before the runtime is
    /// closed: closing drops what the worker has not come to, the detach of a session left running
    /// included, and then ends the session. Blocks while a leaving is under way, and not at all
    /// without one. What it answers is what the quit has left (`QuitHandle::quit_within`), so that
    /// the two together stay within [`QUIT_WITHIN`].
    pub fn before_quit(&self) -> QuitBudget {
        self.before_quit_within(QUIT_WITHIN)
    }

    fn before_quit_within(&self, whole: Duration) -> QuitBudget {
        let started = Instant::now();
        if let Some(leaving) = self.leaving.take() {
            let _ = recv_timeout(&leaving, whole.saturating_sub(QUIT_FLOOR));
        }
        quit_budget(whole.saturating_sub(started.elapsed()).max(QUIT_FLOOR))
    }

    /// The wait is over and the stream's media is gone. No frame follows the model while the app is
    /// off screen, so what the end of the stream gives back is given back here: the model's display
    /// link, and the wake hold. An app that is back already keeps the hold, which its frames follow.
    pub fn left(&self, app: &mut impl App) {
        app.model().tick();
        if !self.on_screen() {
            app.release_wake();
        }
    }
}

/// What `gpui_android` makes of Android's callbacks, so that the tests below start from those. The
/// file stands alone, and its own tests run here too.
#[cfg(test)]
#[path = "../../../../third_party/gpui_android/src/lifecycle.rs"]
mod activity;

#[cfg(test)]
#[path = "android_lifecycle/tests.rs"]
mod tests;
