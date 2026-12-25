//! The model's side of touch as game input (`model::touch`): what the session screen draws for
//! it, and the contacts the view reports, turned into the platform's game input (the on-screen
//! pad as a controller, direct touch as pointer events). Touch is game input on the phone and
//! tablet forms only; elsewhere every call here is a no-op.

use quasar_client_core::timing::Instant;
use std::rc::Rc;

use quasar_client_core::input::GamepadSnapshot;

use super::hud::{Dock, Level};
use super::platform::Rect;
use super::touch::{
    hud_pane, hud_rest_clear_at, pad_shown, session_split, touch_form, union, PadLayout, PadTouch,
    PadView, Phase, Placed, Posture, SessionSplit, TouchMouse, TouchOutcome, TouchPad, TouchPrefs,
    TouchView,
};
use super::{AppModel, Live};

/// Where the HUD rests.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RestPlace {
    /// The session's area it rests in.
    area: Rect,
    dock: Dock,
    /// The pane it keeps to beside an upright fold (`hud_pane`).
    pane: Option<(f64, f64)>,
    /// In the split layout's pad pane.
    split: bool,
}

/// The rest pill as laid out: it says nothing of the pill in any other place.
#[derive(Debug, Clone, Copy)]
struct Pill {
    place: RestPlace,
    /// The box round every pill laid out there since the HUD came to rest: it only grows, so a
    /// figure's width changing never moves the pad.
    rect: Rect,
    /// The HUD was opened or hidden since: the next pill laid out starts the box afresh.
    over: bool,
}

/// Touch state that lives across frames.
#[derive(Debug, Default)]
pub(super) struct TouchLive {
    pad: TouchPad,
    mouse: TouchMouse,
    prefs: TouchPrefs,
    posture: Posture,
    /// The session's area (window points, inside the safe area) as last laid out.
    area: Option<Rect>,
    /// The pad's layout as last presented, for hit testing; `None` while it is hidden.
    layout: Option<PadLayout>,
    /// The split layout as last presented: game input comes from its stream half only.
    split: Option<SessionSplit>,
    /// The lone HUD button as last presented (neither the HUD nor the pad offers one).
    summon: Option<Placed>,
    /// Contacts taken and dropped: on the fold, or on the split's pad half off its controls.
    /// Nothing else sees them until they lift.
    swallowed: Vec<u64>,
    /// Whether the pad shows by the person's choice and the controllers (before the HUD hides it
    /// while summoned): what the HUD's toggle flips.
    pad_on: bool,
    /// Touches on the picture go to the game (the HUD is not summoned).
    trackpad: bool,
    /// The pad state last handed to the platform; `None` when it has none.
    sent: Option<GamepadSnapshot>,
    /// Where the HUD rests in the frame last presented; `None`: it is not at rest.
    rest_at: Option<RestPlace>,
    /// What that frame's overlay keeps clear for it.
    clear: Option<Rect>,
    /// The pill as last laid out. Set by a layout alone ([`Live::pill_laid_out`]), however often a
    /// screen is presented before one.
    pill: Option<Pill>,
}

impl Live {
    fn send_pad(&self, touch: &mut TouchLive) {
        let pad = touch.pad.snapshot();
        if touch.sent != Some(pad) {
            touch.sent = Some(pad);
            self.input.set_touch_pad(Some(pad));
        }
    }

    fn pad_away(&self, touch: &mut TouchLive) {
        touch.pad.clear();
        touch.layout = None;
        if touch.sent.take().is_some() {
            self.input.set_touch_pad(None);
        }
    }

    /// One contact from the view: on the pad's controls first, else (when touch is the game's) on
    /// the picture as a trackpad. In the split layout only the stream's half is the picture; a
    /// contact on the fold or on the pad's half (off its controls) is taken and goes nowhere.
    pub(super) fn touch(&self, phase: Phase, pointer: u64, x: f64, y: f64) -> TouchOutcome {
        let now = Instant::now();
        let mut touch = self.touch.borrow_mut();
        let touch = &mut *touch;
        let taken = TouchOutcome {
            claimed: true,
            redraw: false,
        };
        match phase {
            Phase::Down => {
                if touch.summon.is_some_and(|button| button.hit(x, y, 8.0)) {
                    self.input.summon_hud();
                    return TouchOutcome {
                        claimed: true,
                        redraw: true,
                    };
                }
                if let Some(layout) = touch.layout.clone() {
                    match touch.pad.down(&layout, pointer, x, y) {
                        PadTouch::Missed => {}
                        PadTouch::Hud => {
                            self.input.summon_hud();
                            return TouchOutcome {
                                claimed: true,
                                redraw: true,
                            };
                        }
                        PadTouch::Changed => {
                            self.send_pad(touch);
                            return TouchOutcome {
                                claimed: true,
                                redraw: true,
                            };
                        }
                        PadTouch::Same => {
                            return TouchOutcome {
                                claimed: true,
                                redraw: false,
                            };
                        }
                    }
                }
                if !touch.trackpad {
                    return TouchOutcome::default();
                }
                let on_fold = touch
                    .posture
                    .upright_band()
                    .is_some_and(|(left, right)| x >= left && x <= right);
                // The whole layer is the picture's (it is full bleed), except in the split layout,
                // where the stream's half alone is.
                let on_picture =
                    !on_fold && touch.split.is_none_or(|split| contains(split.video, x, y));
                if on_picture {
                    let raw = touch.mouse.down(pointer, x, y, now);
                    self.input.touch_pointer(&raw);
                } else if !touch.swallowed.contains(&pointer) {
                    touch.swallowed.push(pointer);
                }
                taken
            }
            Phase::Move | Phase::Up | Phase::Cancel if touch.swallowed.contains(&pointer) => {
                if phase != Phase::Move {
                    touch.swallowed.retain(|held| *held != pointer);
                }
                taken
            }
            Phase::Move | Phase::Up | Phase::Cancel if touch.pad.holds(pointer) => {
                let changed = match (phase, touch.layout.as_ref()) {
                    (Phase::Move, Some(layout)) => touch.pad.moved(layout, pointer, x, y),
                    (Phase::Move, None) => PadTouch::Same,
                    (_, _) => touch.pad.up(pointer),
                };
                if changed == PadTouch::Changed {
                    self.send_pad(touch);
                }
                TouchOutcome {
                    claimed: true,
                    redraw: changed == PadTouch::Changed,
                }
            }
            Phase::Move | Phase::Up | Phase::Cancel if touch.mouse.holds(pointer) => {
                let raw = match phase {
                    Phase::Move => touch.mouse.moved(pointer, x, y),
                    Phase::Up => touch.mouse.up(pointer, now),
                    _ => {
                        touch.mouse.cancel(pointer);
                        Vec::new()
                    }
                };
                if !raw.is_empty() {
                    self.input.touch_pointer(&raw);
                }
                TouchOutcome {
                    claimed: true,
                    redraw: false,
                }
            }
            _ => TouchOutcome::default(),
        }
    }
}

impl Live {
    /// The HUD was laid out at `rect` (window points) by the frame last presented. At rest it is the
    /// pill, which the pad keeps clear of from the next frame on. True when the view should draw
    /// that one at once: this frame's pad keeps less clear than the pill needs, so a control may lie
    /// under it, or it still kept clear of a bigger one from before the menu was open.
    pub(super) fn pill_laid_out(&self, rect: Rect) -> bool {
        let mut touch = self.touch.borrow_mut();
        let Some(place) = touch.rest_at else {
            return false;
        };
        let before = touch.pill.filter(|pill| pill.place == place);
        touch.pill = Some(Pill {
            place,
            rect: match before {
                Some(pill) if !pill.over => union(pill.rect, rect),
                _ => rect,
            },
            over: false,
        });
        let gap = super::touch::PAD_GAP;
        let needed = Rect {
            x: rect.x - gap,
            y: rect.y - gap,
            width: rect.width + gap * 2.0,
            height: rect.height + gap * 2.0,
        };
        touch.clear.is_some_and(|clear| {
            sticks_out(needed, clear)
                || before.is_some_and(|pill| pill.over && sticks_out(pill.rect, rect))
        })
    }

    /// The HUD starts over for another session, or for none: the last one's pill is no measure for it.
    /// The area stays, since the pill goes by it: a stale one is corrected by the first layout.
    pub(super) fn forget_pill(&self) {
        self.touch.borrow_mut().pill = None;
    }
}

impl AppModel {
    /// What the session screen draws for touch this frame, with the HUD at `hud` (`None`: no HUD
    /// yet) on `dock`. Shows or takes away the on-screen pad (the platform's controller list
    /// follows).
    pub(super) fn touch_view(&self, hud: Option<Level>, dock: Dock) -> Option<TouchView> {
        let form = self.form();
        let mut touch = self.live.touch.borrow_mut();
        let touch = &mut *touch;
        if !touch_form(form) {
            self.live.pad_away(touch);
            touch.trackpad = false;
            return None;
        }
        let area = touch.area.or_else(|| self.last_region())?;
        let split = session_split(form, area, touch.posture, touch.prefs);
        let summoned = matches!(hud, Some(Level::Bar | Level::Shelf));
        touch.pad_on = pad_shown(form, touch.prefs, self.live.input.physical_pads());
        let trackpad = hud.is_some() && !summoned;
        // Who owns the contacts changed (the HUD came or went, the layout moved): every gesture
        // in flight ends here rather than carrying on into the new owner.
        if trackpad != touch.trackpad || split != touch.split {
            touch.mouse = TouchMouse::default();
            touch.pad.clear();
        }
        touch.trackpad = trackpad;
        touch.split = split;
        // Split, the HUD is the controller's (`SessionSplit`): in the pad's pane on its top
        // edge, whatever the person's dock (their choice is kept for the whole screen).
        let dock = if split.is_some() { Dock::Top } else { dock };
        // Drawn at the layout scale, in one pane on a screen folded upright (`hud_view` places it
        // there too).
        let place = RestPlace {
            area,
            dock,
            pane: hud_pane(area, dock, touch.posture.upright_band()),
            split: split.is_some(),
        };
        touch.rest_at = (hud == Some(Level::Pill)).then_some(place);
        if touch.rest_at.is_none() {
            if let Some(pill) = touch.pill.as_mut() {
                pill.over = true;
            }
        }
        touch.clear = None;
        let pad = if touch.pad_on && !summoned {
            let layout = match split {
                Some(split) => PadLayout::panel(split.panel(self.layout_scale())),
                None => {
                    // The HUD resting over the picture takes the touches on its pill: the pad
                    // keeps clear of it, in every orientation.
                    let seen = touch.pill.filter(|pill| pill.place == place);
                    let seen = seen.map(|pill| pill.rect);
                    touch.clear = touch.rest_at.map(|place| {
                        hud_rest_clear_at(area, dock, seen, place.pane, self.layout_scale())
                    });
                    PadLayout::overlay_avoiding(area, touch.posture.upright_band(), touch.clear)
                }
            };
            touch.layout = Some(layout.clone());
            // Shown: the platform has the pad (at rest until touched).
            self.live.send_pad(touch);
            Some(PadView {
                held: touch.pad.held(),
                left: touch.pad.stick(super::touch::Control::LeftStick),
                right: touch.pad.stick(super::touch::Control::RightStick),
                dpad: touch.pad.dpad(),
                panel: split.is_some(),
                layout,
            })
        } else if touch.pad_on {
            // The HUD has the pads while summoned: the touch pad rests, still connected.
            touch.pad.clear();
            touch.layout = None;
            self.live.send_pad(touch);
            None
        } else {
            self.live.pad_away(touch);
            None
        };
        // Neither the HUD at rest nor the pad offers a HUD button: one of its own, so touch alone
        // always reaches the HUD.
        touch.summon = (hud == Some(Level::Hidden) && pad.is_none()).then(|| {
            Placed::summon(
                split.map_or(area, |split| split.pad),
                touch.posture.upright_band(),
            )
        });
        // The split setting means something only on a phone held upright and not half folded
        // (folded, the fold splits it whatever the setting says).
        let can_split = form == crate::device::Form::Phone
            && area.height > area.width
            && !matches!(touch.posture, Posture::HalfFolded { .. });
        Some(TouchView {
            area,
            summoned,
            pad_on: touch.pad_on,
            pad,
            split,
            prefs: touch.prefs,
            can_split,
            dock,
            summon: touch.summon,
        })
    }

    /// No session on screen: the pad goes away and no contact is held.
    pub(super) fn touch_off(&self) {
        let mut touch = self.live.touch.borrow_mut();
        let touch = &mut *touch;
        self.live.pad_away(touch);
        touch.mouse = TouchMouse::default();
        touch.trackpad = false;
        touch.split = None;
        touch.summon = None;
        touch.swallowed.clear();
    }

    /// The view's touch callback: a contact's phase, its id and where it is (window points).
    pub fn touch_hook(&self) -> Rc<dyn Fn(Phase, u64, f64, f64) -> TouchOutcome> {
        let live = Rc::clone(&self.live);
        Rc::new(move |phase, pointer, x, y| live.touch(phase, pointer, x, y))
    }

    /// The session's area as laid out this frame (window points). True when it changed, so the
    /// view draws again with the pad and the split laid out for it.
    pub fn touch_area_hook(&self) -> Rc<dyn Fn(Rect) -> bool> {
        let live = Rc::clone(&self.live);
        Rc::new(move |area| {
            let mut touch = live.touch.borrow_mut();
            let changed = touch.area != Some(area);
            touch.area = Some(area);
            changed
        })
    }

    /// The screen's fold, as the host last read it. True when it changed.
    pub fn set_posture(&self, posture: Posture) -> bool {
        let mut touch = self.live.touch.borrow_mut();
        let changed = touch.posture != posture;
        touch.posture = posture;
        changed
    }

    /// The screen's fold, as the host last said.
    pub fn posture(&self) -> Posture {
        self.live.touch.borrow().posture
    }

    pub fn touch_prefs(&self) -> TouchPrefs {
        self.live.touch.borrow().prefs
    }

    /// The touch settings this device kept (`LocalPrefs::touch`).
    pub(super) fn set_touch_prefs(&self, prefs: TouchPrefs) {
        self.live.touch.borrow_mut().prefs = prefs;
    }

    /// The HUD's Controls toggle: Auto (while no controller is connected), On, Off, and back.
    /// Kept on this device.
    pub fn toggle_touch_pad(&self) {
        {
            let mut touch = self.live.touch.borrow_mut();
            touch.prefs.pad = touch.prefs.pad.next();
        }
        self.save_local_prefs();
    }

    /// The HUD's Split toggle: the stream on top and the controls below on a phone held upright.
    /// Kept on this device.
    pub fn toggle_split(&self) {
        {
            let mut touch = self.live.touch.borrow_mut();
            touch.prefs.split = !touch.prefs.split;
        }
        self.save_local_prefs();
    }

    /// Set the on-screen pad's setting (the host's debug launch option), not kept.
    pub fn set_touch_controls(&self, choice: super::touch::PadChoice) {
        self.live.touch.borrow_mut().prefs.pad = choice;
    }

    /// Set the split setting (the host's launch option, for a run without the HUD at hand).
    pub fn set_touch_split(&self, on: bool) {
        self.live.touch.borrow_mut().prefs.split = on;
    }
}

/// Whether `rect` reaches out of `of` on any side.
fn sticks_out(rect: Rect, of: Rect) -> bool {
    let slack = 0.5;
    rect.x < of.x - slack
        || rect.y < of.y - slack
        || rect.x + rect.width > of.x + of.width + slack
        || rect.y + rect.height > of.y + of.height + slack
}

fn contains(rect: Rect, x: f64, y: f64) -> bool {
    x >= rect.x && y >= rect.y && x <= rect.x + rect.width && y <= rect.y + rect.height
}
