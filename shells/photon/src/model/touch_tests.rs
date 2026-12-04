use super::*;
use crate::model::hud::Dock;

const PHONE_LANDSCAPE: Rect = Rect {
    x: 62.0,
    y: 0.0,
    width: 750.0,
    height: 381.0,
};

fn layouts() -> Vec<PadLayout> {
    vec![
        PadLayout::overlay(PHONE_LANDSCAPE),
        // Under a 56 pt title bar, above the home indicator.
        PadLayout::overlay(Rect {
            x: 62.0,
            y: 56.0,
            width: 750.0,
            height: 326.0,
        }),
        // A narrow split-view width on an iPad.
        PadLayout::overlay(Rect {
            x: 0.0,
            y: 24.0,
            width: 507.0,
            height: 700.0,
        }),
        // The split layout's lower half on a closed iPhone Duo's cover screen.
        PadLayout::panel(Rect {
            x: 0.0,
            y: 367.0,
            width: 380.0,
            height: 290.0,
        }),
        // An iPad Pro 11" in landscape.
        PadLayout::overlay(Rect {
            x: 0.0,
            y: 24.0,
            width: 1210.0,
            height: 810.0,
        }),
        // The split layout's lower half on an upright phone.
        PadLayout::panel(Rect {
            x: 0.0,
            y: 437.0,
            width: 402.0,
            height: 403.0,
        }),
    ]
}

/// Every control is at least a 44 pt target, inside its region, and no two overlap, so a finger
/// on one never also lands on another.
#[test]
fn every_control_is_a_whole_target_inside_its_region_and_apart() {
    for layout in layouts() {
        // The overlay and the panel alike: L3 and R3 too.
        assert_eq!(layout.controls.len(), 16, "{layout:?}");
        for placed in &layout.controls {
            let b = placed.bounds();
            assert!(
                b.width >= MIN_TARGET && b.height >= MIN_TARGET,
                "{placed:?}"
            );
            // Drawn inside its target.
            assert!(
                placed.draw_w > 0.0
                    && placed.draw_h > 0.0
                    && placed.draw_w <= placed.half_w
                    && placed.draw_h <= placed.half_h,
                "{placed:?}"
            );
            let r = layout.region;
            assert!(
                b.x >= r.x - 0.5
                    && b.y >= r.y - 0.5
                    && b.x + b.width <= r.x + r.width + 0.5
                    && b.y + b.height <= r.y + r.height + 0.5,
                "{placed:?} outside {r:?}"
            );
        }
        for (i, a) in layout.controls.iter().enumerate() {
            for b in &layout.controls[i + 1..] {
                let (ab, bb) = (a.bounds(), b.bounds());
                let apart = ab.x + ab.width <= bb.x
                    || bb.x + bb.width <= ab.x
                    || ab.y + ab.height <= bb.y
                    || bb.y + bb.height <= ab.y;
                // Round controls may share a box corner without touching.
                let round_apart = a.control.round()
                    && b.control.round()
                    && (a.cx - b.cx).hypot(a.cy - b.cy) >= a.half_w + b.half_w;
                assert!(apart || round_apart, "{a:?} overlaps {b:?}");
            }
        }
    }
}

/// The overlay leaves the middle of the picture to direct touch.
#[test]
fn the_overlay_leaves_the_middle_to_the_picture() {
    let layout = PadLayout::overlay(PHONE_LANDSCAPE);
    let (cx, cy) = (
        PHONE_LANDSCAPE.x + PHONE_LANDSCAPE.width / 2.0,
        PHONE_LANDSCAPE.y + PHONE_LANDSCAPE.height / 2.0,
    );
    assert_eq!(layout.hit(cx, cy), None);
    let mut pad = TouchPad::default();
    assert_eq!(pad.down(&layout, 1, cx, cy), PadTouch::Missed);
}

/// A button is held while its finger stays down, and released when it lifts.
#[test]
fn a_button_is_held_while_its_finger_is_down() {
    let layout = PadLayout::overlay(PHONE_LANDSCAPE);
    let a = layout.get(Control::Button(GamepadButton::South)).unwrap();
    let mut pad = TouchPad::default();
    assert_eq!(pad.down(&layout, 7, a.cx, a.cy), PadTouch::Changed);
    assert_eq!(pad.snapshot().buttons[GamepadButton::South as usize], 1.0);
    assert_eq!(pad.snapshot().id, TOUCH_PAD_ID);
    assert_eq!(pad.up(7), PadTouch::Changed);
    assert_eq!(pad.snapshot(), GamepadSnapshot::new(TOUCH_PAD_ID));
}

/// A stick follows its finger, y up-positive, clamped to the unit circle, and centres on lift.
#[test]
fn a_stick_follows_its_finger_and_centres_on_lift() {
    let layout = PadLayout::overlay(PHONE_LANDSCAPE);
    let stick = layout.get(Control::LeftStick).unwrap();
    let r = stick.half_w;
    let mut pad = TouchPad::default();
    pad.down(&layout, 1, stick.cx, stick.cy);
    assert_eq!(
        pad.moved(&layout, 1, stick.cx + r / 2.0, stick.cy),
        PadTouch::Changed
    );
    let snap = pad.snapshot();
    let half = (0.5 - STICK_DEAD_ZONE) / (1.0 - STICK_DEAD_ZONE);
    assert!((snap.left_x - half).abs() < 1e-9 && snap.left_y == 0.0);
    // Up on the screen is up on the stick.
    pad.moved(&layout, 1, stick.cx, stick.cy - r);
    assert!((pad.snapshot().left_y - 1.0).abs() < 1e-9);
    // Far beyond the ring: clamped to the circle.
    pad.moved(&layout, 1, stick.cx + 3.0 * r, stick.cy + 3.0 * r);
    let snap = pad.snapshot();
    assert!((snap.left_x.hypot(snap.left_y) - 1.0).abs() < 1e-9);
    assert!(snap.left_x > 0.0 && snap.left_y < 0.0);
    pad.up(1);
    assert_eq!(pad.snapshot().left_x, 0.0);
}

/// Two fingers at once: the stick and a face button together (multi-touch), each its own.
#[test]
fn a_stick_and_a_button_together() {
    let layout = PadLayout::overlay(PHONE_LANDSCAPE);
    let stick = layout.get(Control::LeftStick).unwrap();
    let x = layout.get(Control::Button(GamepadButton::West)).unwrap();
    let mut pad = TouchPad::default();
    pad.down(&layout, 1, stick.cx, stick.cy);
    pad.moved(&layout, 1, stick.cx - stick.half_w, stick.cy);
    pad.down(&layout, 2, x.cx, x.cy);
    let snap = pad.snapshot();
    assert_eq!(snap.left_x, -1.0);
    assert_eq!(snap.buttons[GamepadButton::West as usize], 1.0);
    pad.up(1);
    let snap = pad.snapshot();
    assert_eq!(snap.left_x, 0.0);
    assert_eq!(snap.buttons[GamepadButton::West as usize], 1.0);
}

/// The d-pad's eight sectors: a diagonal holds two directions; the centre holds none.
#[test]
fn the_dpad_has_eight_directions() {
    use GamepadButton::*;
    assert_eq!(dpad_buttons(10.0, 0.0, 2.0), vec![DpadRight]);
    assert_eq!(dpad_buttons(0.0, -10.0, 2.0), vec![DpadUp]);
    assert_eq!(dpad_buttons(-10.0, 0.0, 2.0), vec![DpadLeft]);
    assert_eq!(dpad_buttons(0.0, 10.0, 2.0), vec![DpadDown]);
    assert_eq!(dpad_buttons(10.0, -10.0, 2.0), vec![DpadUp, DpadRight]);
    assert_eq!(dpad_buttons(-10.0, 10.0, 2.0), vec![DpadDown, DpadLeft]);
    assert!(dpad_buttons(1.0, 1.0, 2.0).is_empty());
}

/// The HUD button summons the HUD and holds nothing.
#[test]
fn the_hud_button_summons_the_hud() {
    let layout = PadLayout::overlay(PHONE_LANDSCAPE);
    let hud = layout.get(Control::Hud).unwrap();
    let mut pad = TouchPad::default();
    assert_eq!(pad.down(&layout, 1, hud.cx, hud.cy), PadTouch::Hud);
    assert_eq!(pad.snapshot(), GamepadSnapshot::new(TOUCH_PAD_ID));
}

/// The pad shows on a phone or tablet with no controller connected, hides when one is, and
/// never shows on a desktop or a TV; the person's choice wins.
#[test]
fn the_pad_shows_while_no_controller_is_connected() {
    let auto = TouchPrefs::default();
    assert!(pad_shown(Form::Phone, auto, 0));
    assert!(pad_shown(Form::Pad, auto, 0));
    assert!(!pad_shown(Form::Phone, auto, 1));
    assert!(!pad_shown(Form::Mac, auto, 0));
    assert!(!pad_shown(Form::Tv, auto, 0));
    let shown = TouchPrefs {
        pad: PadChoice::Shown,
        ..auto
    };
    assert!(pad_shown(Form::Phone, shown, 2));
    let hidden = TouchPrefs {
        pad: PadChoice::Hidden,
        ..auto
    };
    assert!(!pad_shown(Form::Phone, hidden, 0));
}

fn area(width: f64, height: f64) -> Rect {
    Rect {
        x: 0.0,
        y: 0.0,
        width,
        height,
    }
}

/// Half folded: the stream above the fold, the pad below it, the fold band left out of both.
#[test]
fn half_folded_puts_the_stream_above_the_fold_and_the_pad_below() {
    let posture = Posture::HalfFolded {
        fold_top: 400.0,
        fold_bottom: 440.0,
    };
    // The session's area: under the status bar, above the home indicator.
    let session = Rect {
        x: 0.0,
        y: 59.0,
        width: 402.0,
        height: 874.0 - 59.0 - 34.0,
    };
    let split = session_split(Form::Phone, session, posture, TouchPrefs::default()).unwrap();
    assert_eq!(split.video.y, 59.0);
    assert_eq!(split.video.y + split.video.height, 400.0);
    assert_eq!(split.fold, (400.0, 440.0));
    assert_eq!(split.pad.y, 440.0);
    assert_eq!(split.pad.y + split.pad.height, 874.0 - 34.0);
    // Nothing of the pad's lands in the fold band.
    let layout = PadLayout::panel(split.pad);
    for placed in &layout.controls {
        assert!(placed.bounds().y >= 440.0, "{placed:?}");
    }
    // A fold outside the area is no split.
    let outside = Posture::HalfFolded {
        fold_top: 900.0,
        fold_bottom: 940.0,
    };
    assert_eq!(
        session_split(Form::Phone, session, outside, TouchPrefs::default()),
        None
    );
}

/// Split, the HUD is the controller's: it rests in a strip along the pad pane's top edge, just
/// under the fold, and the panel is laid under that strip, so no control's target meets the
/// resting pill. The same for a split by the setting, at the area's middle.
#[test]
fn split_the_hud_rests_in_a_strip_atop_the_pad() {
    let session = Rect {
        x: 0.0,
        y: 59.0,
        width: 402.0,
        height: 874.0 - 59.0 - 34.0,
    };
    let posture = Posture::HalfFolded {
        fold_top: 400.0,
        fold_bottom: 440.0,
    };
    let split = session_split(Form::Phone, session, posture, TouchPrefs::default()).unwrap();
    for scale in [1.0, 1.13] {
        let strip = split.hud_strip(scale);
        assert_eq!(strip.y, split.pad.y, "just under the fold");
        assert_eq!((strip.x, strip.width), (split.pad.x, split.pad.width));
        let pill = hud_rest_clear_at(split.pad, Dock::Top, None, None, scale);
        assert!(
            (strip.y + strip.height - (pill.y + pill.height)).abs() < 1e-9,
            "{strip:?} {pill:?}"
        );
        let region = split.panel(scale);
        assert_eq!(region.y, strip.y + strip.height);
        assert_eq!(region.y + region.height, split.pad.y + split.pad.height);
        let layout = PadLayout::panel(region);
        assert_eq!(layout.faults(None, Some(pill)), 0, "{layout:?}");
        // Summoned, the HUD may grow down the pane to the touch toggles' row at its foot.
        let toggles = f64::from(tokens::TOUCH_TOGGLE_H + 2.0 * tokens::TOUCH_TOGGLE_INSET) * scale;
        assert!((split.hud_room(scale) - (split.pad.height - toggles)).abs() < 1e-9);
        for placed in &layout.controls {
            assert!(!meets(placed.bounds(), strip), "{placed:?} in the strip");
        }
    }
    // A wide table (a Duo held landscape, half open): the same, and the panel still lays out.
    let wide = Rect {
        x: 0.0,
        y: 24.0,
        width: 820.0,
        height: 951.0 - 24.0 - 20.0,
    };
    let posture = Posture::HalfFolded {
        fold_top: 455.0,
        fold_bottom: 495.0,
    };
    let split = session_split(Form::Phone, wide, posture, TouchPrefs::default()).unwrap();
    let pill = hud_rest_clear_at(split.pad, Dock::Top, None, None, 1.0);
    assert_eq!(
        PadLayout::panel(split.panel(1.0)).faults(None, Some(pill)),
        0
    );
    // The person's split setting on a flat phone: the strip under the split's line.
    let prefs = TouchPrefs {
        split: true,
        ..TouchPrefs::default()
    };
    let split = session_split(Form::Phone, session, Posture::Flat, prefs).unwrap();
    let strip = split.hud_strip(1.0);
    assert_eq!(strip.y, split.fold.1);
    let pill = hud_rest_clear_at(split.pad, Dock::Top, None, None, 1.0);
    assert_eq!(
        PadLayout::panel(split.panel(1.0)).faults(None, Some(pill)),
        0
    );
}

/// Flat (or closed) is the normal layout; the person's split setting splits an upright phone at
/// its middle, not a landscape one or a tablet.
#[test]
fn flat_is_normal_and_the_split_setting_splits_an_upright_phone() {
    let flat = Posture::Flat;
    let none = session_split(Form::Phone, area(402.0, 874.0), flat, TouchPrefs::default());
    assert_eq!(none, None);
    let split = TouchPrefs {
        split: true,
        ..TouchPrefs::default()
    };
    let upright = session_split(Form::Phone, area(402.0, 874.0), flat, split);
    assert_eq!(upright.unwrap().fold, (437.0, 437.0));
    assert_eq!(
        session_split(Form::Phone, area(874.0, 402.0), flat, split),
        None
    );
    assert_eq!(
        session_split(Form::Pad, area(834.0, 1194.0), flat, split),
        None
    );
    assert_eq!(
        session_split(Form::Mac, area(800.0, 1200.0), flat, split),
        None
    );
}

/// One finger moving is relative pointer motion (a trackpad); a short still tap is a left click;
/// two fingers tapping are a right click; two moving scroll.
#[test]
fn direct_touch_is_a_trackpad() {
    let t0 = Instant::now();
    let ms = |n| t0 + Duration::from_millis(n);
    let mut mouse = TouchMouse::default();
    // Tap: left click on lift.
    assert!(mouse.down(1, 100.0, 100.0, t0).is_empty());
    assert_eq!(mouse.up(1, ms(80)), vec![button(0, true), button(0, false)]);
    // Drag: motion past the slop, no click.
    mouse.down(2, 100.0, 100.0, ms(200));
    assert!(mouse.moved(2, 104.0, 100.0).is_empty(), "inside the slop");
    let moved = mouse.moved(2, 120.0, 110.0);
    assert_eq!(
        moved,
        vec![RawInput::PointerDelta {
            dx: 16.0 * TRACKPAD_GAIN,
            dy: 10.0 * TRACKPAD_GAIN
        }]
    );
    assert!(mouse.up(2, ms(260)).is_empty());
    // A long press that stays put is no click.
    mouse.down(3, 50.0, 50.0, ms(1000));
    assert!(mouse.up(3, ms(1600)).is_empty());
    // Two fingers tapping: a right click once both lift.
    mouse.down(4, 50.0, 50.0, ms(2000));
    mouse.down(5, 90.0, 50.0, ms(2020));
    assert!(mouse.up(4, ms(2100)).is_empty());
    assert_eq!(
        mouse.up(5, ms(2110)),
        vec![button(1, true), button(1, false)]
    );
    // Two fingers moving scroll.
    mouse.down(6, 50.0, 50.0, ms(3000));
    mouse.down(7, 90.0, 50.0, ms(3000));
    let scrolled = mouse.moved(6, 50.0, 70.0);
    assert!(
        matches!(scrolled.as_slice(), [RawInput::Scroll { dy, precise: true, .. }] if *dy > 0.0)
    );
    mouse.up(6, ms(3100));
    assert!(mouse.up(7, ms(3100)).is_empty());
}

/// The Controls toggle goes Auto, On, Off and back to Auto, and its words round-trip.
#[test]
fn the_controls_choice_cycles_through_auto() {
    let mut choice = PadChoice::Auto;
    let mut seen = Vec::new();
    for _ in 0..3 {
        choice = choice.next();
        seen.push(choice);
        assert_eq!(PadChoice::parse(choice.key()), Some(choice));
    }
    assert_eq!(seen, [PadChoice::Shown, PadChoice::Hidden, PadChoice::Auto]);
    assert_eq!(PadChoice::parse("sideways"), None);
}

/// After two fingers scrolled, the finger left down when the other lifts moves nothing: the
/// gesture scrolls until both lift.
#[test]
fn a_scroll_stays_a_scroll_until_both_fingers_lift() {
    let t0 = Instant::now();
    let mut mouse = TouchMouse::default();
    mouse.down(1, 50.0, 50.0, t0);
    mouse.down(2, 90.0, 50.0, t0);
    assert!(!mouse.moved(1, 50.0, 80.0).is_empty(), "two fingers scroll");
    mouse.up(2, t0 + Duration::from_millis(400));
    assert!(mouse.moved(1, 50.0, 120.0).is_empty(), "no pointer motion");
    assert!(mouse.up(1, t0 + Duration::from_millis(500)).is_empty());
    // A new gesture moves the pointer again.
    mouse.down(3, 50.0, 50.0, t0 + Duration::from_millis(600));
    assert!(matches!(
        mouse.moved(3, 80.0, 50.0).as_slice(),
        [RawInput::PointerDelta { .. }]
    ));
}

/// Face buttons stay whole 44 pt targets on a narrow region (a phone held upright, a 320 pt
/// iPad split view).
#[test]
fn face_buttons_are_whole_targets_on_a_narrow_region() {
    for region in [area(320.0, 700.0), area(402.0, 300.0), area(320.0, 240.0)] {
        let layout = PadLayout::overlay(region);
        for button in [
            GamepadButton::South,
            GamepadButton::East,
            GamepadButton::West,
            GamepadButton::North,
        ] {
            let placed = layout.get(Control::Button(button)).unwrap();
            assert!(placed.half_w * 2.0 >= MIN_TARGET, "{region:?} {placed:?}");
        }
    }
}

/// Folded top to bottom: View, HUD and Menu move off the fold band; nothing else lies on it.
#[test]
fn an_upright_fold_keeps_the_pad_off_its_band() {
    let region = area(1000.0, 700.0);
    let band = (480.0, 520.0);
    let layout = PadLayout::overlay_beside(region, Some(band));
    for placed in &layout.controls {
        let b = placed.bounds();
        assert!(
            b.x + b.width <= band.0 || b.x >= band.1,
            "{placed:?} on the fold"
        );
    }
    assert_eq!(layout.controls.len(), 16);
}

/// The panels a split pad is laid in: a closed iPhone Duo's cover screen (the smallest), the Duo
/// half open (below its fold), the Duo open upright with the split setting, and phones upright.
fn panels() -> Vec<Rect> {
    vec![
        Rect {
            x: 0.0,
            y: 367.0,
            width: 380.0,
            height: 290.0,
        },
        Rect {
            x: 0.0,
            y: 440.0,
            width: 402.0,
            height: 400.0,
        },
        Rect {
            x: 0.0,
            y: 437.0,
            width: 402.0,
            height: 403.0,
        },
        Rect {
            x: 0.0,
            y: 470.0,
            width: 440.0,
            height: 430.0,
        },
        Rect {
            x: 0.0,
            y: 380.0,
            width: 520.0,
            height: 330.0,
        },
        Rect {
            x: 0.0,
            y: 300.0,
            width: 375.0,
            height: 270.0,
        },
    ]
}

/// Every panel: sixteen controls (L3 and R3 too), each a whole 44 pt target inside the panel, no
/// two targets overlapping, and a handheld's arrangement (the left stick above and outward of the
/// d-pad, the right stick inward of the face diamond, the gear under View and Menu).
#[test]
fn the_panel_is_a_handhelds_face_at_every_size() {
    use GamepadButton::*;
    for region in panels() {
        let layout = PadLayout::panel(region);
        assert_eq!(layout.controls.len(), 16, "{region:?}");
        for placed in &layout.controls {
            let b = placed.bounds();
            assert!(
                b.width >= MIN_TARGET && b.height >= MIN_TARGET,
                "{placed:?}"
            );
            assert!(
                b.x >= region.x
                    && b.y >= region.y
                    && b.x + b.width <= region.x + region.width
                    && b.y + b.height <= region.y + region.height,
                "{placed:?} outside {region:?}"
            );
            assert!(placed.draw_w <= placed.half_w && placed.draw_h <= placed.half_h);
        }
        for (i, a) in layout.controls.iter().enumerate() {
            for b in &layout.controls[i + 1..] {
                let (ab, bb) = (a.bounds(), b.bounds());
                let apart = ab.x + ab.width <= bb.x
                    || bb.x + bb.width <= ab.x
                    || ab.y + ab.height <= bb.y
                    || bb.y + bb.height <= ab.y;
                let round_apart = a.control.round()
                    && b.control.round()
                    && (a.cx - b.cx).hypot(a.cy - b.cy) >= a.half_w + b.half_w;
                assert!(apart || round_apart, "{region:?}: {a:?} overlaps {b:?}");
            }
        }
        let at = |control| layout.get(control).unwrap();
        let (ls, dpad, rs) = (
            at(Control::LeftStick),
            at(Control::Dpad),
            at(Control::RightStick),
        );
        assert!(ls.cy < dpad.cy && ls.cx < dpad.cx, "{region:?}");
        assert!(rs.cx > dpad.cx && rs.half_w >= ls.half_w, "{region:?}");
        let (x, y) = (at(Control::Button(West)), at(Control::Button(North)));
        assert!(rs.cx < x.cx && x.cx < y.cx, "{region:?}");
        let (view, menu, gear) = (
            at(Control::Button(Back)),
            at(Control::Button(Start)),
            at(Control::Hud),
        );
        assert!(view.cx < gear.cx && gear.cx < menu.cx && gear.cy > view.cy);
        // The triggers over the bumpers, L3 and R3 inward of the triggers.
        let (lt, lb, l3) = (
            at(Control::Button(LeftTrigger)),
            at(Control::Button(LeftShoulder)),
            at(Control::Button(LeftStick)),
        );
        assert!(lt.cy < lb.cy && (lt.cx - lb.cx).abs() < 1.0 && l3.cx > lt.cx);
        let (rt, r3) = (
            at(Control::Button(RightTrigger)),
            at(Control::Button(RightStick)),
        );
        assert!(r3.cx < rt.cx && (r3.cy - rt.cy).abs() < 1.0);
    }
}

/// L3 and R3 on the panel press the sticks' buttons.
#[test]
fn the_panels_stick_clicks_press_the_sticks() {
    let layout = PadLayout::panel(panels()[0]);
    let mut pad = TouchPad::default();
    let l3 = layout
        .get(Control::Button(GamepadButton::LeftStick))
        .unwrap();
    assert_eq!(pad.down(&layout, 1, l3.cx, l3.cy), PadTouch::Changed);
    let held = |pad: &TouchPad| pad.snapshot().buttons[GamepadButton::LeftStick as usize];
    assert_eq!(held(&pad), 1.0);
    pad.up(1);
    assert_eq!(held(&pad), 0.0);
}

/// The d-pad reports the directions it holds, for drawing.
#[test]
fn the_dpad_reports_its_directions() {
    let layout = PadLayout::panel(panels()[2]);
    let dpad = layout.get(Control::Dpad).unwrap();
    let mut pad = TouchPad::default();
    assert!(pad.dpad().is_empty());
    pad.down(&layout, 1, dpad.cx, dpad.cy - dpad.half_w * 0.8);
    assert_eq!(pad.dpad(), vec![GamepadButton::DpadUp]);
}

/// The session areas an overlay is laid in on a phone: an iPhone 18 Pro and a closed iPhone
/// Duo's cover screen, each in landscape and upright (inside the safe area), and the Duo open.
fn phone_areas() -> Vec<Rect> {
    vec![
        PHONE_LANDSCAPE,
        Rect {
            x: 0.0,
            y: 62.0,
            width: 402.0,
            height: 778.0,
        },
        Rect {
            x: 50.0,
            y: 0.0,
            width: 560.0,
            height: 360.0,
        },
        Rect {
            x: 0.0,
            y: 50.0,
            width: 380.0,
            height: 600.0,
        },
        Rect {
            x: 0.0,
            y: 24.0,
            width: 880.0,
            height: 680.0,
        },
        Rect {
            x: 0.0,
            y: 24.0,
            width: 680.0,
            height: 860.0,
        },
    ]
}

/// The HUD's rest pill is drawn over the pad and takes the touches on it: no control lies under
/// it, on any dock, landscape or upright, and the layout is otherwise whole.
#[test]
fn the_overlay_keeps_clear_of_the_resting_hud() {
    for area in phone_areas() {
        for dock in Dock::ALL {
            let clear = hud_rest_clear(area, dock, None);
            let layout = PadLayout::overlay_avoiding(area, None, Some(clear));
            for placed in &layout.controls {
                assert!(
                    !meets(placed.bounds(), clear),
                    "{area:?} {dock:?}: {placed:?} under the pill {clear:?}"
                );
            }
            assert_eq!(layout.faults(None, Some(clear)), 0, "{area:?} {dock:?}");
        }
    }
    // The pill as laid out, wider than the estimate, is kept clear too.
    let seen = Rect {
        x: 62.0 + 750.0 / 2.0 - 220.0,
        y: 381.0 - 12.0 - 36.0,
        width: 440.0,
        height: 36.0,
    };
    let clear = hud_rest_clear(PHONE_LANDSCAPE, Dock::Bottom, Some(seen));
    assert!(clear.width >= 440.0 + 2.0 * PAD_GAP);
    let layout = PadLayout::overlay_avoiding(PHONE_LANDSCAPE, None, Some(clear));
    assert!(layout
        .controls
        .iter()
        .all(|placed| !meets(placed.bounds(), clear)));
}

/// However small the region, a touch on a control's centre is that control's (at 320 × 240 X's
/// centre used to fall in the right stick's target); a phone's region lays out whole (every
/// target inside, none overlapping).
#[test]
fn every_controls_centre_is_its_own_at_compact_sizes() {
    for width in [320.0, 360.0, 400.0, 480.0, 568.0, 667.0] {
        for height in [240.0, 280.0, 320.0, 375.0, 480.0] {
            let region = area(width, height);
            for clear in [None, Some(hud_rest_clear(region, Dock::Bottom, None))] {
                let layout = PadLayout::overlay_avoiding(region, None, clear);
                assert_eq!(layout.controls.len(), 16);
                for placed in &layout.controls {
                    assert_eq!(
                        layout.hit(placed.cx, placed.cy).map(|hit| hit.control),
                        Some(placed.control),
                        "{region:?}: {placed:?}"
                    );
                }
            }
        }
    }
    let layout = PadLayout::overlay(area(320.0, 240.0));
    let x = layout.get(Control::Button(GamepadButton::West)).unwrap();
    let mut pad = TouchPad::default();
    pad.down(&layout, 1, x.cx, x.cy);
    assert_eq!(pad.held(), vec![Control::Button(GamepadButton::West)]);
    for region in [
        area(568.0, 320.0),
        area(667.0, 375.0),
        area(320.0, 480.0),
        area(360.0, 640.0),
    ] {
        assert_eq!(
            PadLayout::overlay(region).faults(None, None),
            0,
            "{region:?}"
        );
    }
}

/// A Duo open as a book (folded upright), every width it is drawn at: nothing (the d-pad and the
/// right stick included) lies on the fold band, every control stays inside the region, and no
/// two overlap.
#[test]
fn a_book_fold_keeps_every_control_off_its_band() {
    for width in (500..=850).step_by(25).map(f64::from) {
        for height in [600.0, 700.0] {
            let region = area(width, height);
            let middle = (width / 2.0).round();
            let band = (middle - 10.0, middle + 10.0);
            let layout = PadLayout::overlay_beside(region, Some(band));
            assert_eq!(layout.controls.len(), 16);
            assert_eq!(layout.faults(Some(band), None), 0, "{width} × {height}");
            for placed in &layout.controls {
                let b = placed.bounds();
                assert!(
                    b.x + b.width <= band.0 || b.x >= band.1,
                    "{width}: {placed:?} on the fold"
                );
            }
        }
    }
}

/// The lone HUD button on a book fold sits in a pane, it and its forgiveness clear of the band.
#[test]
fn the_summon_button_keeps_off_a_book_fold() {
    for width in (500..=850).step_by(25).map(f64::from) {
        for band in [(width / 2.0 - 10.0, width / 2.0 + 10.0), (300.0, 330.0)] {
            let region = area(width, 700.0);
            let button = Placed::summon(region, Some(band));
            let b = button.bounds();
            assert!(
                b.x + b.width + HIT_SLACK <= band.0 || b.x - HIT_SLACK >= band.1,
                "{width} {band:?}: {button:?}"
            );
            assert!(b.x >= region.x && b.x + b.width <= region.x + region.width);
        }
    }
    // No fold: the top middle.
    let button = Placed::summon(area(800.0, 600.0), None);
    assert_eq!(button.cx, 400.0);
}

/// A face button's finger slides as on a handheld: off the buttons it lets go, onto another it
/// presses that one; a stick keeps its finger wherever it goes.
#[test]
fn a_button_finger_slides_among_the_buttons() {
    use GamepadButton::*;
    let layout = PadLayout::overlay(PHONE_LANDSCAPE);
    let at = |button| layout.get(Control::Button(button)).unwrap();
    let pressed = |pad: &TouchPad, button: GamepadButton| pad.snapshot().buttons[button as usize];
    let mut pad = TouchPad::default();
    let (a, b) = (at(South), at(East));
    pad.down(&layout, 1, a.cx, a.cy);
    assert_eq!(pressed(&pad, South), 1.0);
    // Onto B: A lets go, B is pressed.
    assert_eq!(pad.moved(&layout, 1, b.cx, b.cy), PadTouch::Changed);
    assert_eq!((pressed(&pad, South), pressed(&pad, East)), (0.0, 1.0));
    // Off every button: nothing held, still the pad's contact.
    let middle = PHONE_LANDSCAPE.x + PHONE_LANDSCAPE.width / 2.0;
    assert_eq!(pad.moved(&layout, 1, middle, 200.0), PadTouch::Changed);
    assert_eq!(pad.snapshot(), GamepadSnapshot::new(TOUCH_PAD_ID));
    assert!(pad.holds(1));
    // Back onto A presses it again.
    pad.moved(&layout, 1, a.cx, a.cy);
    assert_eq!(pressed(&pad, South), 1.0);
    // Onto the right stick: a button's finger never takes a stick.
    let stick = layout.get(Control::RightStick).unwrap();
    pad.moved(&layout, 1, stick.cx, stick.cy);
    assert_eq!(pad.snapshot(), GamepadSnapshot::new(TOUCH_PAD_ID));
    assert_eq!(pad.up(1), PadTouch::Same);
    // A stick's finger keeps the stick over the buttons.
    let left = layout.get(Control::LeftStick).unwrap();
    pad.down(&layout, 2, left.cx, left.cy);
    pad.moved(&layout, 2, a.cx, a.cy);
    assert_eq!(pressed(&pad, South), 0.0);
    assert!(pad.snapshot().left_x > 0.9);
}

/// A second finger on a control another holds waits, tracked (it is the pad's, not the
/// picture's), and takes the control over when the first lifts.
#[test]
fn a_second_finger_on_a_held_control_takes_it_over() {
    let layout = PadLayout::overlay(PHONE_LANDSCAPE);
    let stick = layout.get(Control::LeftStick).unwrap();
    let mut pad = TouchPad::default();
    pad.down(&layout, 1, stick.cx, stick.cy);
    assert_eq!(
        pad.down(&layout, 2, stick.cx + stick.half_w / 2.0, stick.cy),
        PadTouch::Same
    );
    assert!(pad.holds(2));
    assert_eq!(pad.snapshot().left_x, 0.0);
    // The first lifts: the second has the stick, where it is.
    assert_eq!(pad.up(1), PadTouch::Changed);
    assert!(pad.snapshot().left_x > 0.4);
    assert_eq!(pad.held(), vec![Control::LeftStick]);
    assert_eq!(pad.up(2), PadTouch::Changed);
    assert_eq!(pad.snapshot(), GamepadSnapshot::new(TOUCH_PAD_ID));
    // A button: the waiting finger keeps it pressed after the first lifts.
    let a = layout.get(Control::Button(GamepadButton::South)).unwrap();
    pad.down(&layout, 3, a.cx, a.cy);
    pad.down(&layout, 4, a.cx + 2.0, a.cy);
    assert_eq!(pad.up(3), PadTouch::Same);
    assert_eq!(pad.snapshot().buttons[GamepadButton::South as usize], 1.0);
    assert_eq!(pad.up(4), PadTouch::Changed);
    // A waiting finger that slid off the control does not take it over.
    pad.down(&layout, 5, stick.cx, stick.cy);
    pad.down(&layout, 6, stick.cx, stick.cy);
    pad.moved(&layout, 6, stick.cx + stick.half_w * 3.0, stick.cy);
    pad.up(5);
    assert!(pad.held().is_empty() && pad.holds(6));
}

/// A finger waiting on a held button takes it over when the holding finger slides off it too,
/// not only when it lifts: hold A, a second finger on A, the first slides to B (A stays held, by
/// the second, and B is pressed); the second lifts and A lets go.
#[test]
fn a_waiting_finger_takes_over_when_the_holder_slides_away() {
    use GamepadButton::*;
    let layout = PadLayout::overlay(PHONE_LANDSCAPE);
    let at = |button| layout.get(Control::Button(button)).unwrap();
    let pressed = |pad: &TouchPad, button: GamepadButton| pad.snapshot().buttons[button as usize];
    let (a, b) = (at(South), at(East));
    let mut pad = TouchPad::default();
    pad.down(&layout, 1, a.cx, a.cy);
    pad.down(&layout, 2, a.cx + 2.0, a.cy);
    assert_eq!(pad.moved(&layout, 1, b.cx, b.cy), PadTouch::Changed);
    assert_eq!((pressed(&pad, South), pressed(&pad, East)), (1.0, 1.0));
    assert_eq!(pad.held().len(), 2);
    assert_eq!(pad.up(2), PadTouch::Changed);
    assert_eq!((pressed(&pad, South), pressed(&pad, East)), (0.0, 1.0));
    assert_eq!(pad.up(1), PadTouch::Changed);
    assert_eq!(pad.snapshot(), GamepadSnapshot::new(TOUCH_PAD_ID));
    // Sliding off every button hands over too.
    pad.down(&layout, 3, a.cx, a.cy);
    pad.down(&layout, 4, a.cx + 2.0, a.cy);
    let middle = PHONE_LANDSCAPE.x + PHONE_LANDSCAPE.width / 2.0;
    pad.moved(&layout, 3, middle, 200.0);
    assert_eq!(pressed(&pad, South), 1.0);
    assert_eq!(pad.held(), vec![Control::Button(South)]);
    // The first slides back onto A: the second still holds it; the first waits.
    pad.moved(&layout, 3, a.cx, a.cy);
    assert_eq!(pad.held(), vec![Control::Button(South)]);
    assert_eq!(pad.up(4), PadTouch::Same);
    assert_eq!(pressed(&pad, South), 1.0);
}

/// A stick's dead zone: a thumb resting near the centre moves nothing; past it the deflection
/// is rescaled, so the ring's edge is still full.
#[test]
fn a_stick_has_a_radial_dead_zone() {
    let layout = PadLayout::overlay(PHONE_LANDSCAPE);
    let stick = layout.get(Control::RightStick).unwrap();
    let r = stick.half_w;
    let mut pad = TouchPad::default();
    pad.down(&layout, 1, stick.cx, stick.cy);
    pad.moved(&layout, 1, stick.cx + r * 0.05, stick.cy - r * 0.05);
    let snap = pad.snapshot();
    assert_eq!((snap.right_x, snap.right_y), (0.0, 0.0));
    pad.moved(&layout, 1, stick.cx + r * 0.2, stick.cy);
    let just_past = pad.snapshot().right_x;
    assert!(just_past > 0.0 && just_past < 0.2, "{just_past}");
    pad.moved(&layout, 1, stick.cx, stick.cy + r);
    assert!((pad.snapshot().right_y + 1.0).abs() < 1e-9);
    let diagonal = r / 2.0_f64.sqrt();
    pad.moved(&layout, 1, stick.cx - diagonal, stick.cy - diagonal);
    let snap = pad.snapshot();
    assert!((snap.right_x.hypot(snap.right_y) - 1.0).abs() < 1e-9);
}

/// The overlay has L3 and R3 too: small round buttons with whole targets, beside their sticks.
#[test]
fn the_overlay_has_the_stick_clicks_beside_the_sticks() {
    for area in phone_areas() {
        let layout = PadLayout::overlay(area);
        for (click, stick) in [
            (GamepadButton::LeftStick, Control::LeftStick),
            (GamepadButton::RightStick, Control::RightStick),
        ] {
            let click = layout.get(Control::Button(click)).unwrap();
            let stick = layout.get(stick).unwrap();
            assert!(click.half_w * 2.0 >= MIN_TARGET && click.half_h * 2.0 >= MIN_TARGET);
            assert!(click.draw_w == click.draw_h && click.draw_w <= SMALL_DRAWN);
            let gap = (click.cx - stick.cx).hypot(click.cy - stick.cy) - stick.half_w;
            assert!(
                gap < MIN_TARGET + 2.0 * PAD_GAP,
                "{area:?}: {click:?} far from {stick:?}"
            );
        }
    }
}

/// The panel's lower body rests on its bottom margin: no empty band under the d-pad and the
/// face diamond (a closed Duo's cover screen left one).
#[test]
fn the_panels_lower_body_rests_on_its_bottom_margin() {
    for region in panels() {
        let layout = PadLayout::panel(region);
        let bottom = region.y + region.height;
        for control in [Control::Dpad, Control::Button(GamepadButton::South)] {
            let placed = layout.get(control).unwrap();
            let under = bottom - (placed.cy + placed.half_h);
            assert!(under <= 16.0 + 0.5, "{region:?}: {under} under {placed:?}");
        }
    }
}

/// An iPad draws the resting pill at its layout scale (1.13): the room kept clear for it is the
/// scaled pill's, not the token one's; on a book fold it is in the HUD's pane, the wider one, as
/// the lone HUD button's.
#[test]
fn the_rest_clear_follows_the_scale_and_the_pane() {
    let region = area(1024.0, 700.0);
    let plain = hud_rest_clear(region, Dock::Bottom, None);
    let scaled = hud_rest_clear_at(region, Dock::Bottom, None, None, 1.13);
    assert!((scaled.height - (plain.height - 2.0 * PAD_GAP) * 1.13 - 2.0 * PAD_GAP).abs() < 1e-9);
    assert!((scaled.width - (plain.width - 2.0 * PAD_GAP) * 1.13 - 2.0 * PAD_GAP).abs() < 1e-9);
    let reach = region.y + region.height - scaled.y - PAD_GAP;
    let token = f64::from(tokens::HUD_EDGE_INSET + tokens::HUD_BAR_H);
    assert!((reach - token * 1.13).abs() < 1e-9, "{reach}");

    for band in [(502.0, 522.0), (300.0, 330.0), (700.0, 720.0)] {
        let pane = hud_pane(region, Dock::Bottom, Some(band)).expect("a pane");
        assert_eq!(pane, wider_pane(region, band));
        let button = Placed::summon(region, Some(band));
        assert!(button.cx >= pane.0 && button.cx <= pane.1, "{band:?}");
        let clear = hud_rest_clear_at(region, Dock::Bottom, None, Some(pane), 1.0);
        assert!(
            clear.x + PAD_GAP >= pane.0 - 1e-9 && clear.x + clear.width - PAD_GAP <= pane.1 + 1e-9,
            "{band:?}: {clear:?} outside {pane:?}"
        );
        assert!(
            clear.x + clear.width <= band.0 || clear.x >= band.1,
            "{band:?} on the fold"
        );
    }
    // A side dock, no fold, or a fold outside the area: the whole width.
    assert_eq!(hud_pane(region, Dock::Left, Some((502.0, 522.0))), None);
    assert_eq!(hud_pane(region, Dock::Bottom, None), None);
    assert_eq!(hud_pane(region, Dock::Bottom, Some((2000.0, 2020.0))), None);
}
