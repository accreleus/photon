//! Touch as game input through the app model (`model::touch_ui`): what the session screen gets,
//! and what reaches the platform's game input.

use super::*;
use crate::model::hud::Dock;
use crate::model::touch::{Control, PadLayout, Phase, Posture};
use quasar_client_core::player::StripPosition;

/// A phone signed in to A with a session playing, its HUD at rest, the session's area laid out
/// as an iPhone in landscape (inside the safe area).
fn phone_rig(store: &Store, physical: usize) -> (Rig, Rc<ScriptedRuntime>) {
    let mut rig = Rig::assembled(
        store,
        TableReviewer::default().offering(A, 1),
        Form::Phone,
        TEST_LIFECYCLE,
        (true, Decoders::VideoToolbox),
    );
    rig.input.physical.set(physical);
    rig.add(A);
    rig.runtime(0).sign_in_state();
    rig.model.tick();
    let runtime = rig.runtime(0);
    let mut state = signed_in();
    state.library = library_of_names(&["Rally Forever"]);
    state.session = Some(crate::model::fixture::active_session(
        uuid::Uuid::from_u128(1),
    ));
    runtime.publish(state);
    rig.model.tick();
    let area = rig.model.touch_area_hook();
    area(LANDSCAPE);
    (rig, runtime)
}

const LANDSCAPE: Rect = Rect {
    x: 62.0,
    y: 0.0,
    width: 750.0,
    height: 382.0,
};

fn touch_of(rig: &Rig) -> Option<crate::model::touch::TouchView> {
    match rig.screen() {
        Screen::Session(session) => session.touch,
        other => panic!("not the session: {}", other.kind()),
    }
}

fn pad_lines(rig: &Rig) -> Vec<String> {
    entries(&rig.log)
        .into_iter()
        .filter(|line| line.starts_with("input.touch_pad") || line.starts_with("input.pointer"))
        .collect()
}

/// With no controller connected the pad shows over the picture and the platform has it (at
/// rest); a contact on A holds A, its lift lets go, and the HUD button summons the HUD.
#[test]
fn the_pad_shows_without_a_controller_and_drives_the_game() {
    let store = Store::new();
    let (rig, _runtime) = phone_rig(&store, 0);
    let touch = touch_of(&rig).expect("touch on a phone");
    let pad = touch.pad.expect("the pad shows");
    assert!(!pad.panel);
    assert!(touch.split.is_none());
    assert_eq!(
        pad_lines(&rig).last().unwrap(),
        &format!("input.touch_pad {:?} 0", [0u8; 17])
    );

    let contact = rig.model.touch_hook();
    let a = pad
        .layout
        .get(Control::Button(
            quasar_client_core::input::GamepadButton::South,
        ))
        .unwrap();
    let down = contact(Phase::Down, 9, a.cx, a.cy);
    assert!(down.claimed && down.redraw);
    let mut held = [0u8; 17];
    held[0] = 1;
    assert_eq!(
        pad_lines(&rig).last().unwrap(),
        &format!("input.touch_pad {held:?} 0")
    );
    assert!(contact(Phase::Up, 9, a.cx, a.cy).claimed);
    assert_eq!(
        pad_lines(&rig).last().unwrap(),
        &format!("input.touch_pad {:?} 0", [0u8; 17])
    );

    let hud = pad.layout.get(Control::Hud).unwrap();
    assert!(contact(Phase::Down, 10, hud.cx, hud.cy).claimed);
    assert_eq!(entries(&rig.log).last().unwrap(), "input.summon_hud");
}

/// A connected controller hides the pad, and the platform loses it; the person's Controls
/// toggle brings it back.
#[test]
fn a_controller_hides_the_pad_and_the_toggle_brings_it_back() {
    let store = Store::new();
    let (rig, _runtime) = phone_rig(&store, 0);
    assert!(touch_of(&rig).unwrap().pad.is_some());
    rig.input.physical.set(1);
    assert!(touch_of(&rig).unwrap().pad.is_none());
    assert_eq!(pad_lines(&rig).last().unwrap(), "input.touch_pad none");
    rig.model.toggle_touch_pad();
    assert!(touch_of(&rig).unwrap().pad.is_some());
}

/// A touch on the picture, off the pad's controls, is the trackpad: motion, then a tap's click.
#[test]
fn a_touch_on_the_picture_is_the_trackpad() {
    let store = Store::new();
    let (rig, _runtime) = phone_rig(&store, 1);
    assert!(touch_of(&rig).unwrap().pad.is_none());
    let contact = rig.model.touch_hook();
    let (x, y) = (437.0, 190.0);
    assert!(contact(Phase::Down, 1, x, y).claimed);
    contact(Phase::Move, 1, x + 30.0, y);
    assert!(contact(Phase::Up, 1, x + 30.0, y).claimed);
    let lines = pad_lines(&rig);
    assert!(
        lines.iter().any(|l| l.contains("PointerDelta")),
        "{lines:?}"
    );
    assert!(
        !lines.iter().any(|l| l.contains("Button")),
        "a drag is no click"
    );
    contact(Phase::Down, 2, x, y);
    contact(Phase::Up, 2, x, y);
    let lines = pad_lines(&rig);
    assert!(
        lines.last().unwrap().contains("Button")
            && lines.last().unwrap().contains("pressed: false")
    );
}

/// Half folded: the stream above the fold and the pad in a panel below it; flat again: the normal
/// layout. A Mac never has touch.
#[test]
fn half_folded_splits_the_session() {
    let store = Store::new();
    let (rig, _runtime) = phone_rig(&store, 0);
    let area = rig.model.touch_area_hook();
    area(Rect {
        x: 0.0,
        y: 59.0,
        width: 402.0,
        height: 781.0,
    });
    assert!(rig.model.set_posture(Posture::HalfFolded {
        fold_top: 420.0,
        fold_bottom: 452.0,
    }));
    let touch = touch_of(&rig).unwrap();
    let split = touch.split.expect("split at the fold");
    assert_eq!(split.video.y + split.video.height, 420.0);
    let pad = touch.pad.expect("the pad has the lower half");
    assert!(pad.panel);
    assert!(pad.layout.controls.iter().all(|c| c.bounds().y >= 452.0));
    rig.model.set_posture(Posture::Flat);
    assert!(touch_of(&rig).unwrap().split.is_none());
}

#[test]
fn a_mac_has_no_touch() {
    let store = Store::new();
    let (rig, _runtime) = hud_rig(&store);
    assert!(touch_of(&rig).is_none());
}

/// With a controller connected the split layout keeps to the Auto setting (no pad in the lower
/// half); the person's On brings it there.
#[test]
fn the_split_layout_honours_auto() {
    let store = Store::new();
    let (rig, _runtime) = phone_rig(&store, 1);
    rig.model.touch_area_hook()(UPRIGHT);
    rig.model.set_posture(Posture::HalfFolded {
        fold_top: 420.0,
        fold_bottom: 452.0,
    });
    let touch = touch_of(&rig).unwrap();
    assert!(touch.split.is_some());
    assert!(touch.pad.is_none());
    rig.model.toggle_touch_pad();
    assert!(touch_of(&rig).unwrap().pad.is_some());
}

const UPRIGHT: Rect = Rect {
    x: 0.0,
    y: 59.0,
    width: 402.0,
    height: 781.0,
};

/// In the split layout only the stream's half is the trackpad: a touch on the fold, or on the
/// pad's half off its controls, is taken and goes nowhere, down to its lift.
#[test]
fn in_the_split_only_the_stream_half_is_game_input() {
    let store = Store::new();
    let (rig, _runtime) = phone_rig(&store, 0);
    rig.model.touch_area_hook()(UPRIGHT);
    rig.model.set_posture(Posture::HalfFolded {
        fold_top: 420.0,
        fold_bottom: 452.0,
    });
    let touch = touch_of(&rig).unwrap();
    let pad = touch.pad.unwrap();
    let contact = rig.model.touch_hook();
    let before = pad_lines(&rig).len();
    // On the fold.
    assert!(contact(Phase::Down, 1, 200.0, 436.0).claimed);
    assert!(contact(Phase::Move, 1, 240.0, 436.0).claimed);
    assert!(contact(Phase::Up, 1, 240.0, 436.0).claimed);
    // On the pad's half, between its controls.
    let (x, y) = (201.0, 839.0);
    assert!(pad.layout.hit(x, y).is_none(), "a gap in the pad");
    assert!(contact(Phase::Down, 2, x, y).claimed);
    assert!(contact(Phase::Up, 2, x, y).claimed);
    assert_eq!(pad_lines(&rig).len(), before, "nothing reached the game");
    // The stream's half is the trackpad.
    contact(Phase::Down, 3, 200.0, 200.0);
    contact(Phase::Up, 3, 200.0, 200.0);
    assert!(pad_lines(&rig).last().unwrap().contains("Button"));
}

/// A summoned HUD ends the gestures in flight: a finger that went down on the picture before the
/// HUD came moves nothing after it.
#[test]
fn the_hud_coming_ends_the_gestures_in_flight() {
    let store = Store::new();
    let (mut rig, _runtime) = phone_rig(&store, 1);
    touch_of(&rig);
    let contact = rig.model.touch_hook();
    contact(Phase::Down, 1, 400.0, 200.0);
    contact(Phase::Move, 1, 440.0, 200.0);
    let moved = pad_lines(&rig).len();
    rig.model.hud_summon().expect("summoned");
    touch_of(&rig);
    rig.model.hud_summon().expect("closed");
    touch_of(&rig);
    assert!(!contact(Phase::Move, 1, 480.0, 200.0).claimed);
    assert_eq!(pad_lines(&rig).len(), moved);
}

/// Closing the HUD on a phone captures again, so the trackpad works at once; a click on the
/// picture (which on a phone is a tap the touch layer left alone) does not capture.
#[test]
fn closing_the_hud_on_a_phone_captures_again() {
    let store = Store::new();
    let (mut rig, _runtime) = phone_rig(&store, 1);
    rig.model.hud_summon().expect("summoned");
    let before = rig.input.engages.get();
    rig.model.hud_summon().expect("closed");
    assert_eq!(rig.input.engages.get(), before + 1);
    rig.model.engage_hook()();
    assert_eq!(rig.input.engages.get(), before + 1);
}

/// With the HUD's rest set to "Only when summoned" and the pad off, a lone HUD button stays on
/// screen and summons the HUD; with the pad on, the pad's own HUD button is the way.
#[test]
fn touch_alone_always_reaches_the_hud() {
    let store = Store::new();
    let (mut rig, _runtime) = phone_rig(&store, 1);
    rig.model
        .hud_activate(&crate::elements::hud_auto_hide(
            crate::model::hud::AutoHide::NeverVisible,
        ))
        .expect("set");
    let touch = touch_of(&rig).unwrap();
    assert!(touch.pad.is_none());
    let summon = touch.summon.expect("a lone HUD button");
    assert!(summon.half_w * 2.0 >= crate::model::touch::MIN_TARGET);
    let contact = rig.model.touch_hook();
    assert!(contact(Phase::Down, 4, summon.cx, summon.cy).claimed);
    assert_eq!(entries(&rig.log).last().unwrap(), "input.summon_hud");
    rig.input.physical.set(0);
    assert!(touch_of(&rig).unwrap().summon.is_none());
}

/// The phone in landscape, its HUD resting on the bottom edge: no control of the pad lies under
/// the pill (which is drawn over the pad and takes the touches on it), and the pill as laid out
/// is kept clear too once it has been.
#[test]
fn the_pad_keeps_clear_of_the_resting_hud_in_landscape() {
    let store = Store::new();
    let (rig, _runtime) = phone_rig(&store, 0);
    let screen = match rig.screen() {
        Screen::Session(session) => session,
        other => panic!("not the session: {}", other.kind()),
    };
    let hud = screen.hud.as_ref().expect("the HUD");
    assert_eq!(hud.level, crate::model::hud::Level::Pill);
    let clear = crate::model::touch::hud_rest_clear(LANDSCAPE, hud.prefs.dock, None);
    let pad = screen.touch.unwrap().pad.unwrap();
    for placed in &pad.layout.controls {
        assert!(
            !crate::model::touch::meets(placed.bounds(), clear),
            "{placed:?} under the pill"
        );
    }
    // The pill as laid out, wider than the estimate.
    let wide = Rect {
        x: 62.0 + 375.0 - 230.0,
        y: 382.0 - 48.0,
        width: 460.0,
        height: 36.0,
    };
    // Wider than the pad keeps clear of: the view is asked to draw again at once, not a frame
    // with a control under it.
    assert!(
        rig.model.hud_hook()(Some(wide)),
        "the pill outgrew the pad's room"
    );
    let pad = touch_of(&rig).unwrap().pad.unwrap();
    assert!(
        !rig.model.hud_hook()(Some(wide)),
        "the pad has made room for it"
    );
    let clear = crate::model::touch::hud_rest_clear(LANDSCAPE, hud.prefs.dock, Some(wide));
    assert!(pad
        .layout
        .controls
        .iter()
        .all(|placed| !crate::model::touch::meets(placed.bounds(), clear)));
}

/// What the pad keeps clear in `area` for a pill on `dock`, laid out at `seen`.
fn clear_of(area: Rect, dock: Dock, seen: Option<Rect>) -> Rect {
    crate::model::touch::hud_rest_clear(area, dock, seen)
}

/// The resting pill as `hud_view` lays it out, `long` points along its edge.
fn pill_on(area: Rect, dock: Dock, long: f64) -> Rect {
    let (clear, gap) = (clear_of(area, dock, None), crate::model::touch::PAD_GAP);
    if dock.horizontal() {
        Rect {
            x: area.x + (area.width - long) / 2.0,
            y: clear.y + gap,
            width: long,
            height: clear.height - gap * 2.0,
        }
    } else {
        Rect {
            x: clear.x + gap,
            y: area.y + (area.height - long) / 2.0,
            width: clear.width - gap * 2.0,
            height: long,
        }
    }
}

/// The pad is laid out for `clear` and for no more than that, without a fault. The screen is
/// presented twice, as it may be before any layout (a controller's press that is answered with the
/// screen after it, and then the frame).
fn assert_clears(rig: &Rig, area: Rect, band: Option<(f64, f64)>, clear: Rect, what: &str) {
    for presented in 1..=2 {
        let layout = touch_of(rig).unwrap().pad.expect("the pad").layout;
        assert_eq!(
            layout.faults(band, Some(clear)),
            0,
            "{what}, presented {presented}: {layout:?}"
        );
        assert_eq!(
            layout,
            PadLayout::overlay_avoiding(area, band, Some(clear)),
            "{what}, presented {presented}: laid out for something else"
        );
    }
}

/// The session's state with the account's dock at `position`, or not known yet.
fn docked(position: Option<StripPosition>) -> PlayerState {
    let mut state = signed_in();
    state.library = library_of_names(&["Rally Forever"]);
    state.session = Some(crate::model::fixture::active_session(
        uuid::Uuid::from_u128(1),
    ));
    state.account.ui_preferences.value = position.map(ui_prefs);
    state
}

/// The account's dock comes after the session's first pill, which rests on the default edge until
/// then. The pad is laid out for the pill where it rests now: not for all there is between the two
/// edges, which no layout can keep clear of, and which would stay for as long as the area does.
/// The same on every edge, and after the phone is turned and turned back on each.
#[test]
fn a_dock_that_changes_moves_the_pad_out_of_the_pill() {
    let store = Store::new();
    let (mut rig, runtime) = phone_rig(&store, 0);
    // Three frames, the pill laid out at the end of each: the pad is clear of it from the first.
    let settle = |rig: &Rig, area: Rect, dock: Dock| {
        rig.model.touch_area_hook()(area);
        assert_eq!(session_of(rig).hud.unwrap().prefs.dock, dock);
        for frame in 0..3 {
            let what = format!("{dock:?} in {area:?}, frame {frame}");
            assert_clears(rig, area, None, clear_of(area, dock, None), &what);
            rig.model.hud_hook()(Some(pill_on(area, dock, 298.0)));
        }
    };
    settle(&rig, UPRIGHT, Dock::Bottom);
    for (position, dock) in [
        (StripPosition::Top, Dock::Top),
        (StripPosition::Left, Dock::Left),
        (StripPosition::Right, Dock::Right),
        (StripPosition::Bottom, Dock::Bottom),
    ] {
        runtime.publish(docked(Some(position)));
        rig.model.tick();
        for area in [UPRIGHT, LANDSCAPE, UPRIGHT] {
            settle(&rig, area, dock);
        }
    }
}

/// The menu closed: the pad keeps clear of the pill, not of the section that was open, which is
/// what was laid out last until the next frame is.
#[test]
fn the_open_menu_is_not_kept_clear_once_it_closes() {
    let store = Store::new();
    let (mut rig, _runtime) = phone_rig(&store, 0);
    rig.model.touch_area_hook()(UPRIGHT);
    let clear = clear_of(UPRIGHT, Dock::Bottom, None);
    let pill = pill_on(UPRIGHT, Dock::Bottom, 298.0);
    assert_clears(&rig, UPRIGHT, None, clear, "at rest");
    rig.model.hud_hook()(Some(pill));
    rig.model.hud_summon().expect("summoned");
    rig.model
        .hud_activate(&crate::elements::hud_tab(
            crate::model::hud::HudTab::Display,
        ))
        .expect("a section");
    assert!(touch_of(&rig).unwrap().pad.is_none());
    rig.model.hud_hook()(Some(Rect {
        x: 0.0,
        y: 500.0,
        width: 402.0,
        height: 340.0,
    }));
    rig.model.hud_summon().expect("closed");
    assert_clears(&rig, UPRIGHT, None, clear, "closed");
    rig.model.hud_hook()(Some(pill));
    assert_clears(&rig, UPRIGHT, None, clear, "and laid out");
}

/// A pill longer than the estimate is kept clear as laid out, and while it stays at rest a shorter
/// one never moves the pad. Closing the menu, where the pill's figures are chosen, starts afresh
/// with the next pill laid out, and the view is asked to draw again for it.
#[test]
fn a_long_pill_is_kept_clear_until_the_menu_was_open() {
    let store = Store::new();
    let (mut rig, _runtime) = phone_rig(&store, 0);
    let long = pill_on(LANDSCAPE, Dock::Bottom, 460.0);
    let short = pill_on(LANDSCAPE, Dock::Bottom, 298.0);
    let estimate = clear_of(LANDSCAPE, Dock::Bottom, None);
    let whole = clear_of(LANDSCAPE, Dock::Bottom, Some(long));
    let laid_out = rig.model.hud_hook();
    assert_clears(&rig, LANDSCAPE, None, estimate, "not laid out yet");
    assert!(laid_out(Some(long)), "it outgrew the pad's room");
    assert_clears(&rig, LANDSCAPE, None, whole, "long");
    assert!(!laid_out(Some(long)), "the pad has made room for it");
    assert!(!laid_out(Some(short)));
    assert_clears(&rig, LANDSCAPE, None, whole, "short, still at rest");

    rig.model.hud_summon().expect("summoned");
    assert!(touch_of(&rig).unwrap().pad.is_none());
    rig.model.hud_summon().expect("closed");
    assert_clears(&rig, LANDSCAPE, None, whole, "closed, not laid out yet");
    assert!(laid_out(Some(short)), "the pad keeps more clear than that");
    assert_clears(&rig, LANDSCAPE, None, estimate, "afresh");
    assert!(!laid_out(Some(short)));
}

/// Opened flat from a table, the HUD leaves the pad's pane for the person's edge: where it rested
/// under the fold is not kept clear. Also with the person's dock at the top, as the pane's is.
#[test]
fn the_pill_of_the_table_layout_is_forgotten_flat() {
    let store = Store::new();
    let (mut rig, runtime) = phone_rig(&store, 0);
    rig.model.touch_area_hook()(UPRIGHT);
    for (position, dock) in [
        (StripPosition::Bottom, Dock::Bottom),
        (StripPosition::Top, Dock::Top),
    ] {
        runtime.publish(docked(Some(position)));
        rig.model.tick();
        let clear = clear_of(UPRIGHT, dock, None);
        assert_clears(&rig, UPRIGHT, None, clear, "flat");
        rig.model.hud_hook()(Some(pill_on(UPRIGHT, dock, 298.0)));
        rig.model.set_posture(Posture::HalfFolded {
            fold_top: 420.0,
            fold_bottom: 452.0,
        });
        assert!(touch_of(&rig).unwrap().split.is_some());
        rig.model.hud_hook()(Some(Rect {
            x: 52.0,
            y: 464.0,
            width: 298.0,
            height: 36.0,
        }));
        rig.model.set_posture(Posture::Flat);
        assert_clears(&rig, UPRIGHT, None, clear, "flat again");
    }
}

/// Beside an upright fold the pill keeps to the wider pane. When that is the other one, where it
/// rested in the first is not kept clear.
#[test]
fn the_pill_of_the_other_pane_is_forgotten() {
    let store = Store::new();
    let (rig, _runtime) = phone_rig(&store, 0);
    let gap = crate::model::touch::PAD_GAP;
    for band in [(407.0, 427.0), (447.0, 467.0), (407.0, 427.0)] {
        rig.model.set_posture(Posture::FoldedUpright {
            fold_left: band.0,
            fold_right: band.1,
        });
        let pane = crate::model::touch::hud_pane(LANDSCAPE, Dock::Bottom, Some(band));
        let clear =
            crate::model::touch::hud_rest_clear_at(LANDSCAPE, Dock::Bottom, None, pane, 1.0);
        assert_clears(&rig, LANDSCAPE, Some(band), clear, "folded");
        rig.model.hud_hook()(Some(Rect {
            x: clear.x + gap,
            y: clear.y + gap,
            width: clear.width - gap * 2.0,
            height: clear.height - gap * 2.0,
        }));
        assert_clears(&rig, LANDSCAPE, Some(band), clear, "and laid out");
    }
}

/// A session's long pill takes no room from the next session's pad.
#[test]
fn the_next_session_starts_without_the_last_ones_pill() {
    let store = Store::new();
    let (mut rig, runtime) = phone_rig(&store, 0);
    let long = pill_on(LANDSCAPE, Dock::Bottom, 460.0);
    let whole = clear_of(LANDSCAPE, Dock::Bottom, Some(long));
    assert!(touch_of(&rig).unwrap().pad.is_some());
    rig.model.hud_hook()(Some(long));
    assert_clears(&rig, LANDSCAPE, None, whole, "the first");

    let mut state = docked(None);
    let session = state.session.as_mut().expect("a session");
    session.id = Some(uuid::Uuid::from_u128(2));
    runtime.publish(state);
    rig.model.tick();
    let estimate = clear_of(LANDSCAPE, Dock::Bottom, None);
    assert_clears(&rig, LANDSCAPE, None, estimate, "the second");
}

/// The split toggle means something only on a phone held upright and not half folded.
#[test]
fn the_split_toggle_is_offered_only_upright_and_unfolded() {
    let store = Store::new();
    let (rig, _runtime) = phone_rig(&store, 0);
    assert!(!touch_of(&rig).unwrap().can_split, "landscape");
    rig.model.touch_area_hook()(UPRIGHT);
    assert!(touch_of(&rig).unwrap().can_split, "upright");
    rig.model.set_posture(Posture::HalfFolded {
        fold_top: 420.0,
        fold_bottom: 452.0,
    });
    assert!(!touch_of(&rig).unwrap().can_split, "half folded");
}

fn session_of(rig: &Rig) -> crate::screens::Session {
    match rig.screen() {
        Screen::Session(session) => session,
        other => panic!("not the session: {}", other.kind()),
    }
}

/// On an iPhone in landscape the HUD is laid in the safe area, above the home indicator: the
/// summoned bar's room is that inset plus its depth, so the picture's edge meets the bar's
/// (council round 2), and the HUD is told how much of it the inset accounts for.
#[test]
fn the_summoned_bar_makes_room_above_the_home_indicator() {
    let store = Store::new();
    let (mut rig, _runtime) = phone_rig(&store, 0);
    rig.model.set_reduce_motion(true);
    rig.model.set_overlay_safe(crate::model::room::Insets {
        top: 0.0,
        right: 62.0,
        bottom: 21.0,
        left: 62.0,
    });
    rig.model.hud_summon().expect("summoned");
    let session = session_of(&rig);
    let hud = session.hud.as_ref().expect("the HUD");
    assert_eq!(hud.level, crate::model::hud::Level::Bar);
    let dock = hud.prefs.dock;
    let depth = crate::model::room::hud_depth(hud.level, dock, None);
    let edge = match dock {
        crate::model::hud::Dock::Bottom => 21.0,
        crate::model::hud::Dock::Top => 0.0,
        _ => 62.0,
    };
    assert_eq!(session.room.hud_edge, edge);
    assert!((session.room.hud_depth - depth).abs() < 1e-9);
    assert!(
        (session.room.frame.insets.on(dock) - (edge + depth)).abs() < 1e-9,
        "{:?}",
        session.room.frame.insets
    );
}

/// A Duo open as a book: the resting pill keeps to one pane (the wider, as the lone HUD button
/// chooses), off the fold, and the pad keeps clear of it there.
#[test]
fn the_resting_hud_keeps_to_one_pane_of_a_book_fold() {
    let store = Store::new();
    let (rig, _runtime) = phone_rig(&store, 0);
    let middle = LANDSCAPE.x + LANDSCAPE.width / 2.0;
    let band = (middle - 30.0, middle - 10.0);
    rig.model.set_posture(Posture::FoldedUpright {
        fold_left: band.0,
        fold_right: band.1,
    });
    let session = session_of(&rig);
    let hud = session.hud.as_ref().expect("the HUD");
    assert_eq!(hud.level, crate::model::hud::Level::Pill);
    let dock = hud.prefs.dock;
    assert!(dock.horizontal());
    let (left, width) = session.room.hud_span.expect("one pane");
    let (pane_left, pane_right) = (LANDSCAPE.x + left, LANDSCAPE.x + left + width);
    // The wider pane: right of the fold.
    assert!((pane_left - band.1).abs() < 1e-9, "{pane_left} vs {band:?}");
    assert!((pane_right - (LANDSCAPE.x + LANDSCAPE.width)).abs() < 1e-9);
    assert_eq!(
        hud.region_w,
        Some(width),
        "the bar fits its parts to the pane"
    );
    let clear = crate::model::touch::hud_rest_clear_at(
        LANDSCAPE,
        dock,
        None,
        Some((pane_left, pane_right)),
        1.0,
    );
    assert!(
        clear.x >= band.1 - crate::model::touch::PAD_GAP - 1e-9,
        "{clear:?}"
    );
    let pad = session.touch.unwrap().pad.unwrap();
    for placed in &pad.layout.controls {
        assert!(
            !crate::model::touch::meets(placed.bounds(), clear),
            "{placed:?} under the pill"
        );
    }
    // Unfolded, the HUD spans the whole width again.
    rig.model.set_posture(Posture::Flat);
    assert_eq!(session_of(&rig).room.hud_span, None);
}

/// A Duo half open on a table: the HUD leaves the picture for the pad's pane. It rests on the
/// pane's top edge just under the fold (a top dock, whatever the person's dock, which is kept),
/// the pad's controls are laid under it, and the picture makes no room for it: summoned too, the
/// upper half is all the picture's. Unfolded, all is as before.
#[test]
fn on_a_table_the_hud_moves_into_the_pad_pane() {
    let store = Store::new();
    let (mut rig, _runtime) = phone_rig(&store, 0);
    rig.model.set_reduce_motion(true);
    rig.model.touch_area_hook()(UPRIGHT);
    let flat = session_of(&rig);
    let dock = flat.hud.as_ref().expect("the HUD").prefs.dock;
    assert_ne!(
        dock,
        crate::model::hud::Dock::Top,
        "a dock the table overrides"
    );
    assert!(!flat.hud.as_ref().unwrap().below);
    rig.model.set_posture(Posture::HalfFolded {
        fold_top: 420.0,
        fold_bottom: 452.0,
    });
    let session = session_of(&rig);
    let hud = session.hud.as_ref().expect("the HUD");
    assert_eq!(hud.level, crate::model::hud::Level::Pill);
    assert!(hud.below, "in the pad's pane");
    assert_eq!(hud.dock(), crate::model::hud::Dock::Top);
    assert_eq!(hud.prefs.dock, dock, "the person's dock is kept");
    assert_eq!(session.room.hud_span, None);
    let touch = session.touch.as_ref().unwrap();
    assert_eq!(
        touch.dock,
        crate::model::hud::Dock::Top,
        "the toggles keep off it"
    );
    let split = touch.split.expect("split at the fold");
    let strip = split.hud_strip(rig.model.layout_scale());
    assert_eq!(strip.y, 452.0);
    let pad = touch.pad.as_ref().expect("the pad");
    assert!(pad.panel);
    for placed in &pad.layout.controls {
        assert!(
            !crate::model::touch::meets(placed.bounds(), strip),
            "{placed:?} under the HUD"
        );
    }
    // Summoned: the bar in the pane, the pad aside, and the picture still the whole upper half.
    rig.model.hud_summon().expect("summoned");
    let session = session_of(&rig);
    let hud = session.hud.as_ref().unwrap();
    assert_eq!(hud.level, crate::model::hud::Level::Bar);
    assert!(hud.below);
    assert_eq!(session.room.frame.insets, crate::model::room::Insets::ZERO);
    assert_eq!(session.room.hud_edge, 0.0);
    assert!(
        (session.room.hud_depth
            - crate::model::room::hud_depth(hud.level, crate::model::hud::Dock::Top, None))
        .abs()
            < 1e-9
    );
    assert!(session.touch.unwrap().pad.is_none());
    // A section open: it grows down into the pane the pad has left, never past the toggles at
    // its foot, and the picture still makes no room.
    rig.model
        .hud_activate(&crate::elements::hud_tab(
            crate::model::hud::HudTab::Display,
        ))
        .expect("a section");
    let session = session_of(&rig);
    let hud = session.hud.as_ref().unwrap();
    assert_eq!(hud.level, crate::model::hud::Level::Shelf);
    let scale = rig.model.layout_scale();
    let split = session.touch.as_ref().unwrap().split.unwrap();
    let room = split.hud_room(scale);
    assert!(session.room.hud_depth * scale <= room + 1e-6, "{room}");
    assert!(
        session.room.hud_depth
            > crate::model::room::hud_depth(crate::model::hud::Level::Bar, hud.dock(), None),
        "deeper than the bar"
    );
    assert_eq!(session.room.frame.insets, crate::model::room::Insets::ZERO);
    assert!(session.touch.unwrap().pad.is_none(), "the pad aside");
    // Unfolded: over the picture again, on the person's dock.
    rig.model.set_posture(Posture::Flat);
    let session = session_of(&rig);
    let hud = session.hud.as_ref().unwrap();
    assert!(!hud.below);
    assert_eq!(hud.dock(), dock);
    assert_ne!(session.room.frame.insets, crate::model::room::Insets::ZERO);
}

/// The person's split setting on a flat phone puts the HUD in the pad's pane as the table does;
/// the full-bleed layout and a book fold keep it over the picture.
#[test]
fn the_hud_leaves_the_picture_only_when_split() {
    let store = Store::new();
    let (rig, _runtime) = phone_rig(&store, 0);
    assert!(!session_of(&rig).hud.as_ref().unwrap().below, "landscape");
    rig.model.touch_area_hook()(UPRIGHT);
    rig.model.toggle_split();
    let session = session_of(&rig);
    let split = session
        .touch
        .as_ref()
        .unwrap()
        .split
        .expect("split by the setting");
    assert!(session.hud.as_ref().unwrap().below);
    let pad = session.touch.as_ref().unwrap().pad.as_ref().unwrap();
    let strip = split.hud_strip(rig.model.layout_scale());
    assert!(pad
        .layout
        .controls
        .iter()
        .all(|placed| !crate::model::touch::meets(placed.bounds(), strip)));
    rig.model.toggle_split();
    assert!(!session_of(&rig).hud.as_ref().unwrap().below, "unsplit");
    rig.model.touch_area_hook()(LANDSCAPE);
    let middle = LANDSCAPE.x + LANDSCAPE.width / 2.0;
    rig.model.set_posture(Posture::FoldedUpright {
        fold_left: middle - 30.0,
        fold_right: middle - 10.0,
    });
    assert!(!session_of(&rig).hud.as_ref().unwrap().below, "a book");
}
