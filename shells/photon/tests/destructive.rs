//! A destructive action is never drawn neutral (#13, owner decisions 1 and 3), and every registry
//! action is drawn in the style its role resolves to.
//!
//! - The HUD's End session: every HUD fixture drawn offscreen (the snapshot renderer's headless
//!   path) once per form × dock × level (pill, bar, shelf open); the colour token the HUD recorded
//!   for `session.end` while drawing it must be `DANGER_TEXT`.
//! - The account menu's Sign out, open, on every form: `DANGER_TEXT`.
//! - Registry × form: every `ActionId` drawn through the kit (`kit::action_button`) on every form
//!   records its action, its registry words and the ink `kit::style` resolves its role and tone to;
//!   a destructive one `DANGER_TEXT`, a neutral one anything else.
//!
//! A form that drew one neutral, or did not draw it at all, fails.

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui::{
    px, size, AnyWindowHandle, App, AppContext as _, Context, HeadlessAppContext, IntoElement,
    Platform as _, PlatformHeadlessRenderer, Render, Window,
};
use gpui_macos::metal_renderer::MetalHeadlessRenderer;
use photon::design::tokens;
use photon::device::Form;
use photon::elements;
use photon::model::hud::{Dock, Level};
use photon::screens::{self, Actions, Focus, Screen, Ui};

const W: f32 = 1120.0;
const H: f32 = 700.0;

struct View {
    /// A screen, or (`None`) every registry action through the kit.
    screen: Option<Screen>,
    ui: Ui,
    layout: photon::theme::Layout,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        photon::theme::sync_layout(self.layout, window, cx);
        match &self.screen {
            Some(screen) => screens::render(screen, &self.ui, cx),
            None => every_action(&self.ui, cx),
        }
    }
}

/// Every registry action drawn through the kit, each at a control named by its own id.
fn every_action(ui: &Ui, cx: &mut App) -> gpui::AnyElement {
    use gpui::{div, prelude::*};
    use photon::screens::kit::{self, At, DeviceRow, ServerRow};
    use quasar_client_core::ui::{ActionId, TargetKind};
    let mut row = div().flex().flex_wrap();
    for &id in ActionId::ALL {
        let row_id = uuid::Uuid::nil();
        row = match id.spec().target() {
            TargetKind::None => row.child(kit::action_button(id, At::new(id.as_str()), ui, cx)),
            TargetKind::Device => row.child(kit::action_button(
                id,
                DeviceRow::new(row_id, id.as_str()),
                ui,
                cx,
            )),
            TargetKind::Server => row.child(kit::action_button(
                id,
                ServerRow::new(row_id, id.as_str()),
                ui,
                cx,
            )),
        };
    }
    row.into_any_element()
}

/// The colour token each action control was drawn in for `screen` (every registry action when
/// `None`) on `form`, by element id.
fn inks(cx: &mut HeadlessAppContext, screen: Option<&Screen>, form: Form) -> BTreeMap<String, u32> {
    let _ = photon::theme::take_inks();
    let _ = photon::theme::take_actions();
    let screen = screen.cloned();
    let handle = cx
        .open_window(size(px(W), px(H)), move |_, app: &mut App| {
            let ui = Ui {
                actions: Actions::inert(),
                focus: Focus::new(app),
                chrome: screens::Chrome::macos(),
                form,
                ring: photon::screens::Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            let layout = photon::theme::Layout::of(form, W, H);
            app.new(|_| View { screen, ui, layout })
        })
        .expect("open the window");
    let any: AnyWindowHandle = handle.into();
    cx.update_window(any, |_, window, app| {
        let _ = window.draw(app);
    })
    .expect("draw");
    cx.update_window(any, |_, window, _| window.remove_window())
        .expect("close the window");
    photon::theme::take_inks()
}

/// The colour token `session.end` was drawn in for `screen` on `form`, if it was drawn.
fn end_ink(cx: &mut HeadlessAppContext, screen: &Screen, form: Form) -> Option<u32> {
    inks(cx, Some(screen), form)
        .get(elements::SESSION_END)
        .copied()
}

fn main() {
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || {
        Ok(MetalHeadlessRenderer::try_new().map(|renderer| {
            let renderer: Box<dyn PlatformHeadlessRenderer> = Box::new(renderer);
            renderer
        }))
    });
    cx.update(|app| {
        photon::theme::install(app);
        screens::bind_keys(app);
    });

    // A HUD fixture with the full item set (End session among them).
    let base = photon::fixtures::all()
        .into_iter()
        .find_map(|fixture| match fixture.screen {
            Screen::Session(session) if session.hud.is_some() && !session.captured => Some(session),
            _ => None,
        })
        .expect("a HUD fixture");

    let mut failures = Vec::new();
    let mut drawn = 0;
    for form in Form::ALL {
        for dock in [Dock::Bottom, Dock::Top, Dock::Left, Dock::Right] {
            // The pill, the bar, and the bar with a section's shelf open.
            for level in [Level::Pill, Level::Bar, Level::Shelf] {
                let mut session = base.clone();
                let hud = session.hud.as_mut().expect("a HUD");
                hud.level = level;
                hud.tab = (level == Level::Shelf).then_some(photon::model::hud::HudTab::Games);
                hud.prefs.dock = dock;
                hud.prefs.items.exit = true;
                hud.below = false;
                assert_eq!(hud.dock(), dock, "the case draws the dock it names");
                let ink = end_ink(&mut cx, &Screen::Session(session), form);
                match ink {
                    Some(ink) if ink == tokens::DANGER_TEXT => drawn += 1,
                    Some(ink) => failures.push(format!(
                        "{form:?} {dock:?} {level:?}: End session drawn in {ink:#010x}, not the \
                         danger colour"
                    )),
                    None => failures.push(format!(
                        "{form:?} {dock:?} {level:?}: End session not drawn"
                    )),
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} HUD(s) drew End session neutral or not at all:\n{}",
        failures.len(),
        failures.join("\n")
    );
    assert_eq!(drawn, Form::ALL.len() * 4 * 3, "every case drawn");

    // Sign out (owner decision 3): the account menu's item, open, on every form.
    let all_fixtures = photon::fixtures::all();
    let fixture_screen = |name: &str| -> Screen {
        all_fixtures
            .iter()
            .find(|fixture| fixture.name == name)
            .unwrap_or_else(|| panic!("missing fixture {name}"))
            .screen
            .clone()
    };

    let menu = fixture_screen("frame-account-menu");
    let mut failures = Vec::new();
    for form in Form::ALL {
        match inks(&mut cx, Some(&menu), form).get(elements::FRAME_SIGN_OUT) {
            Some(&ink) if ink == tokens::DANGER_TEXT => {}
            Some(ink) => failures.push(format!(
                "{form:?}: Sign out drawn in {ink:#010x}, not the danger colour"
            )),
            None => failures.push(format!("{form:?}: Sign out not drawn")),
        }
    }
    assert!(
        failures.is_empty(),
        "Sign out drawn neutral or not at all:\n{}",
        failures.join("\n")
    );

    // Real Devices, My sessions, and Servers screens AND their confirm dialogs across every form:
    // every destructive action (`account.sign_out`, `device.revoke`, `account.session_end`,
    // `server.remove`) must be drawn through the kit in `DANGER_TEXT`.
    use photon::screens::kit;
    use quasar_client_core::ui::{ActionId, Role};
    let real_screen_expectations: &[(&str, &[ActionId])] = &[
        (
            "account-devices",
            &[ActionId::AccountSignOut, ActionId::DeviceRevoke],
        ),
        ("account-revoke-confirm", &[ActionId::DeviceRevoke]),
        ("account-signout-confirm", &[ActionId::AccountSignOut]),
        ("account-sessions", &[ActionId::AccountSessionEnd]),
        ("account-end-confirm", &[ActionId::AccountSessionEnd]),
        ("servers-list", &[ActionId::ServerRemove]),
        ("servers-remove-confirm", &[ActionId::ServerRemove]),
    ];
    let mut failures = Vec::new();
    for &(name, expected_actions) in real_screen_expectations {
        let screen = fixture_screen(name);
        for form in Form::ALL {
            let drawn_inks = inks(&mut cx, Some(&screen), form);
            let drawn_actions = photon::theme::take_actions();
            for &expected in expected_actions {
                let matching: Vec<(&String, &(ActionId, String))> = drawn_actions
                    .iter()
                    .filter(|(_, (id, _))| *id == expected)
                    .collect();
                if matching.is_empty() {
                    failures.push(format!(
                        "{name} on {form:?}: expected action {expected} was not drawn through the kit"
                    ));
                    continue;
                }
                for (element_id, (_, label)) in matching {
                    match drawn_inks.get(element_id) {
                        Some(&ink) if ink == tokens::DANGER_TEXT => {}
                        Some(&ink) => failures.push(format!(
                            "{name} on {form:?}: {expected} ({element_id}, {label:?}) drawn in {ink:#010x}, not DANGER_TEXT"
                        )),
                        None => failures.push(format!(
                            "{name} on {form:?}: {expected} ({element_id}, {label:?}) recorded no ink"
                        )),
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "real screens drew destructive actions neutral or bypassed the kit:\n{}",
        failures.join("\n")
    );

    // Registry × form: each action's role, words and resolved style, as drawn.
    let mut failures = Vec::new();
    for form in Form::ALL {
        let inks = inks(&mut cx, None, form);
        let actions = photon::theme::take_actions();
        for &id in ActionId::ALL {
            let element = id.as_str();
            match (inks.get(element), actions.get(element)) {
                (Some(&ink), Some((drawn, label))) => {
                    let destructive = id.spec().role() == Role::Destructive;
                    if *drawn != id
                        || ink != kit::style(id).ink
                        || (ink == tokens::DANGER_TEXT) != destructive
                        || label.as_str() != id.spec().label()
                    {
                        failures.push(format!(
                            "{form:?} {id}: drawn as {drawn} {label:?} in {ink:#010x}"
                        ));
                    }
                }
                _ => failures.push(format!("{form:?} {id}: not drawn through the kit")),
            }
        }
    }
    assert!(
        failures.is_empty(),
        "registry actions drawn off their role:\n{}",
        failures.join("\n")
    );
}
