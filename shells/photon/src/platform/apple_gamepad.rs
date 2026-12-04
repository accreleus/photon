//! Gamepads through Apple's GameController framework, shared by the macOS and the iOS/tvOS
//! backends: read every connected pad's `GCExtendedGamepad` into a core [`GamepadSnapshot`].
//! Mapping to the wire, slots, rate, wait-for-neutral and the frontmost gate are core's
//! (`input_capture.rs`, "Gamepads").
//!
//! Polled rather than driven by `valueChangedHandler`, at the cadence core's rule gives
//! ([`quasar_client_core::input_capture::gamepad_poll_interval`]): the send rate while a pad is
//! known, slowly while none is, and not at all without a session, with core's input gate closed,
//! or with the window not key. The steady poll also gives core the clock its Start-hold timer
//! needs (the Swift client had to add a repeating timer for that,
//! `GamepadCapture.swift:396-410`).
//!
//! There is no `objc2-game-controller` in this crate's lock, so the few getters needed are sent
//! as plain Objective-C messages (`GCController.controllers`, `extendedGamepad`, the button and
//! axis inputs' `value`). Reading controllers needs no permission on any of the three systems,
//! and `shouldMonitorBackgroundEvents` stays at its default (`NO`), so the framework itself
//! reports nothing while another app is in front (macOS) or the app is in the background (iOS,
//! tvOS).
//!
//! Only extended gamepads are read. The Siri Remote is a `GCMicroGamepad` and is left out on
//! purpose: its presses already reach GPUI as arrow keys, Select and Menu (gpui-ios and the
//! host's Select recogniser), and reading it here too would move focus twice.
//!
//! **tvOS's own navigation.** On tvOS, UIKit also turns a controller's A, B, Menu, d-pad and left
//! stick into the remote's presses (Select, Menu, Play/Pause, the arrows) while the host's
//! `GCEventViewController` lets controller events through (`controllerUserInteractionEnabled`).
//! The UI's poll then reads a pad [`without_system_navigation`], so those reach the UI once,
//! through UIKit; the host turns the pass-through off while a session has the pads, and the poll
//! then reads every button.

use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::{msg_send, sel};
use objc2_foundation::NSArray;
use quasar_client_core::input::{GamepadButton, GamepadSnapshot};

#[link(name = "GameController", kind = "framework")]
extern "C" {
    /// Referenced so the framework is linked and `GCController` is registered.
    static GCControllerDidConnectNotification: *const AnyObject;
}

fn controller_class() -> Option<&'static AnyClass> {
    // SAFETY: reading an immutable framework constant; it only forces the link.
    let _ = unsafe { GCControllerDidConnectNotification };
    AnyClass::get(c"GCController")
}

/// An object-valued getter. `None` for a nil property (a pad without that control), or one this
/// macOS does not have.
fn object(receiver: &AnyObject, getter: Sel) -> Option<Retained<AnyObject>> {
    // SAFETY: `respondsToSelector:` is `NSObject`'s, and every receiver here is an `NSObject`.
    let responds: bool = unsafe { msg_send![receiver, respondsToSelector: getter] };
    if !responds {
        return None;
    }
    // SAFETY: every getter passed here is an object-returning, argument-free property of the
    // GameController class it is sent to.
    unsafe { msg_send![receiver, performSelector: getter] }
}

/// `GCControllerButtonInput.value` / `GCControllerAxisInput.value` (a `float`).
fn value(input: &AnyObject) -> f64 {
    // SAFETY: `value` is a `float` property of both input classes.
    let value: f32 = unsafe { msg_send![input, value] };
    f64::from(value)
}

/// An axis, or an analog button (the triggers).
fn input_value(receiver: &AnyObject, getter: Sel) -> f64 {
    object(receiver, getter).map_or(0.0, |input| value(&input))
}

/// A digital button: `isPressed` as `0.0` / `1.0`, as the Swift mapper sends every button but the
/// triggers. A pressure-sensitive face button would otherwise send fractions the host does not
/// expect for a digital button.
fn pressed(receiver: &AnyObject, getter: Sel) -> f64 {
    object(receiver, getter).map_or(0.0, |input| {
        // SAFETY: `isPressed` is a `BOOL` property of `GCControllerButtonInput`.
        let pressed: bool = unsafe { msg_send![&*input, isPressed] };
        if pressed {
            1.0
        } else {
            0.0
        }
    })
}

/// Reads the connected pads, keeping each poll's controllers alive until the next one.
///
/// A pad's id is its `GCController` object's address: `GCController` has no public, stable
/// identifier that needs no prompt (`vendorName` and `productCategory` repeat across identical
/// pads; `playerIndex` is ours to assign). An address alone can be reused: a pad unplugged and
/// another allocated at the same address between two polls would keep the old pad's slot without
/// waiting for neutral. Holding every controller the last poll saw until the next poll has read
/// its list rules that out: an address cannot be handed to a new object while the old one is
/// still retained, so a replacement pad always arrives with a new id, and the old id disappears
/// from the list (core zeroes it, if it was engaged on the host). Its address can be reused only
/// after the router has already let its slot go.
#[derive(Default)]
pub struct Gamepads {
    previous: Retainer<Retained<AnyObject>>,
}

impl Gamepads {
    /// The connected pads with an extended gamepad profile, in the framework's order.
    pub fn poll(&mut self) -> Vec<GamepadSnapshot> {
        let Some(class) = controller_class() else {
            self.previous.replace(Vec::new());
            return Vec::new();
        };
        autoreleasepool(|_| {
            // SAFETY: `+[GCController controllers]` returns an `NSArray<GCController *>`.
            let controllers: Option<Retained<NSArray<AnyObject>>> =
                unsafe { msg_send![class, controllers] };
            let controllers: Vec<Retained<AnyObject>> =
                controllers.map_or_else(Vec::new, |list| list.iter().collect());
            let pads = controllers
                .iter()
                .filter_map(|controller| {
                    let pad = object(controller, sel!(extendedGamepad))?;
                    Some(snapshot(Retained::as_ptr(controller) as usize as u64, &pad))
                })
                .collect();
            // Only now, with this poll's list read and held, may last poll's objects go.
            self.previous.replace(controllers);
            pads
        })
    }
}

/// Holds one poll's handles until the next poll hands over its own.
#[derive(Debug)]
struct Retainer<T>(Vec<T>);

impl<T> Default for Retainer<T> {
    fn default() -> Self {
        Retainer(Vec::new())
    }
}

impl<T> Retainer<T> {
    fn replace(&mut self, current: Vec<T>) {
        self.0 = current;
    }
}

/// How many controllers with an extended gamepad profile are connected (the ones [`Gamepads`]
/// reads; tvOS's Siri Remote is not one).
pub fn connected_count() -> usize {
    let Some(class) = controller_class() else {
        return 0;
    };
    autoreleasepool(|_| {
        // SAFETY: as in `Gamepads::poll`.
        let controllers: Option<Retained<NSArray<AnyObject>>> =
            unsafe { msg_send![class, controllers] };
        controllers.map_or(0, |controllers| {
            controllers
                .iter()
                .filter(|controller| object(controller, sel!(extendedGamepad)).is_some())
                .count()
        })
    })
}

/// The buttons tvOS's UIKit turns into the remote's presses while controller events pass through
/// it: A is Select, B is Menu (Back), the Menu button (`buttonMenu`, Start) is Play/Pause, and the
/// d-pad is the arrows. The left stick moves focus as the d-pad does.
const SYSTEM_NAVIGATION: [GamepadButton; 7] = [
    GamepadButton::South,
    GamepadButton::East,
    GamepadButton::Start,
    GamepadButton::DpadUp,
    GamepadButton::DpadDown,
    GamepadButton::DpadLeft,
    GamepadButton::DpadRight,
];

/// `pad` with what the system already navigates with let go (module docs, "tvOS's own
/// navigation"): the UI reads the rest (X plays, Y searches, the bumpers step the nav), so no
/// press acts twice. The right stick and the triggers stay as they are.
pub fn without_system_navigation(mut pad: GamepadSnapshot) -> GamepadSnapshot {
    for button in SYSTEM_NAVIGATION {
        pad.set(button, 0.0);
    }
    pad.left_x = 0.0;
    pad.left_y = 0.0;
    pad
}

/// `GCSystemGestureStateDisabled`: the element's presses reach the app, not the system.
#[cfg(photon_macos)]
const SYSTEM_GESTURE_DISABLED: isize = 2;

/// macOS: ask it to hand the Home (Guide) button's presses to Photon while it is in front, rather
/// than keep them for its own gesture (Launchpad): `preferredSystemGestureState` on the
/// element, macOS 11 and later (`model::couch`, the Home button rule). Outside a session a press
/// is Couch mode's; in one it reaches the game as W3C 16, which a streaming client wants anyway.
/// The framework reports nothing while another app is in front, so this never takes the button
/// from another app. Idempotent; a pad without a Home button, or a macOS without the property,
/// is left alone. Not on iOS or tvOS, where the Home button is the system's (Control Center, the
/// Home screen) and an app must not take it.
#[cfg(not(photon_macos))]
fn keep_home_button(_: &AnyObject) {}

#[cfg(photon_macos)]
fn keep_home_button(pad: &AnyObject) {
    let Some(home) = object(pad, sel!(buttonHome)) else {
        return;
    };
    let setter = sel!(setPreferredSystemGestureState:);
    // SAFETY: `respondsToSelector:` is `NSObject`'s.
    let responds: bool = unsafe { msg_send![&*home, respondsToSelector: setter] };
    if responds {
        // SAFETY: `preferredSystemGestureState` is an `NSInteger`-backed enum property of
        // `GCControllerElement`, which `GCControllerButtonInput` is.
        let () =
            unsafe { msg_send![&*home, setPreferredSystemGestureState: SYSTEM_GESTURE_DISABLED] };
    }
}

/// One `GCExtendedGamepad` as a snapshot, mapped as the Swift client's `GamepadMapper`
/// (`QuasarGamepadMapping/GamepadMapper.swift:94-121`) mapped it, guide button (`buttonHome`, W3C
/// 16) included. The sticks keep GameController's up-positive y; core negates it for the wire.
fn snapshot(id: u64, pad: &AnyObject) -> GamepadSnapshot {
    let mut snapshot = GamepadSnapshot::new(id);
    keep_home_button(pad);
    let buttons = [
        (GamepadButton::South, sel!(buttonA)),
        (GamepadButton::East, sel!(buttonB)),
        (GamepadButton::West, sel!(buttonX)),
        (GamepadButton::North, sel!(buttonY)),
        (GamepadButton::LeftShoulder, sel!(leftShoulder)),
        (GamepadButton::RightShoulder, sel!(rightShoulder)),
        (GamepadButton::Back, sel!(buttonOptions)),
        (GamepadButton::Start, sel!(buttonMenu)),
        (GamepadButton::LeftStick, sel!(leftThumbstickButton)),
        (GamepadButton::RightStick, sel!(rightThumbstickButton)),
        // Nil on a pad without one; the property itself exists from macOS 11.
        (GamepadButton::Guide, sel!(buttonHome)),
    ];
    for (button, getter) in buttons {
        snapshot.set(button, pressed(pad, getter));
    }
    // The triggers are analog (W3C 6 and 7; POL-14).
    snapshot.set(
        GamepadButton::LeftTrigger,
        input_value(pad, sel!(leftTrigger)),
    );
    snapshot.set(
        GamepadButton::RightTrigger,
        input_value(pad, sel!(rightTrigger)),
    );
    if let Some(dpad) = object(pad, sel!(dpad)) {
        for (button, getter) in [
            (GamepadButton::DpadUp, sel!(up)),
            (GamepadButton::DpadDown, sel!(down)),
            (GamepadButton::DpadLeft, sel!(left)),
            (GamepadButton::DpadRight, sel!(right)),
        ] {
            snapshot.set(button, pressed(&dpad, getter));
        }
    }
    if let Some(stick) = object(pad, sel!(leftThumbstick)) {
        snapshot.left_x = input_value(&stick, sel!(xAxis));
        snapshot.left_y = input_value(&stick, sel!(yAxis));
    }
    if let Some(stick) = object(pad, sel!(rightThumbstick)) {
        snapshot.right_x = input_value(&stick, sel!(xAxis));
        snapshot.right_y = input_value(&stick, sel!(yAxis));
    }
    snapshot
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use quasar_client_core::input::{GamepadButton, GamepadSnapshot};

    use super::{without_system_navigation, Retainer};

    #[test]
    fn tvos_navigation_is_left_to_the_system_and_the_rest_is_read() {
        let mut pad = GamepadSnapshot::new(7);
        for button in [
            GamepadButton::South,
            GamepadButton::East,
            GamepadButton::West,
            GamepadButton::North,
            GamepadButton::LeftShoulder,
            GamepadButton::RightShoulder,
            GamepadButton::Start,
            GamepadButton::DpadUp,
            GamepadButton::DpadLeft,
            GamepadButton::RightTrigger,
        ] {
            pad.set(button, 1.0);
        }
        pad.left_x = 0.9;
        pad.left_y = -0.8;
        pad.right_x = 0.5;
        let read = without_system_navigation(pad);
        // UIKit's: Select, Menu, Play/Pause, the arrows, the stick that moves focus.
        for button in [
            GamepadButton::South,
            GamepadButton::East,
            GamepadButton::Start,
            GamepadButton::DpadUp,
            GamepadButton::DpadLeft,
        ] {
            assert_eq!(read.buttons[button as usize], 0.0, "{button:?}");
        }
        assert_eq!((read.left_x, read.left_y), (0.0, 0.0));
        // The UI's own: X plays, Y searches, the bumpers step the nav.
        for button in [
            GamepadButton::West,
            GamepadButton::North,
            GamepadButton::LeftShoulder,
            GamepadButton::RightShoulder,
            GamepadButton::RightTrigger,
        ] {
            assert_eq!(read.buttons[button as usize], 1.0, "{button:?}");
        }
        assert_eq!(read.right_x, 0.5);
        assert_eq!(read.id, 7);
    }

    #[test]
    fn a_polled_controller_outlives_its_unplugging_until_the_next_poll() {
        // While held, its address cannot be given to a new controller, so a pad allocated
        // between two polls cannot inherit an unplugged pad's id.
        let mut retainer = Retainer::default();
        let pad = Rc::new(());
        retainer.replace(vec![Rc::clone(&pad)]);
        let weak = Rc::downgrade(&pad);
        drop(pad); // the framework lets go: unplugged
        assert!(weak.upgrade().is_some(), "still alive until the next poll");
        retainer.replace(Vec::new());
        assert!(weak.upgrade().is_none(), "the next poll lets it go");
    }
}
