//! A destructive action is never drawn neutral (issue #13, owner decisions 1 and 3): the HUD's
//! End session is drawn in the danger colour on every form, every dock, on the rest pill, the bar
//! and with a shelf open; the account menu's Sign out on every form. Every HUD fixture is drawn offscreen (the snapshot renderer's headless path) once per
//! form × dock × level, and the colour token the HUD recorded for `session.end` while drawing it
//! (`theme::record_ink`) must be `DANGER_TEXT`. A form that drew it in the neutral ink, or did not
//! draw it at all, fails.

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
    screen: Screen,
    ui: Ui,
    layout: photon::theme::Layout,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        photon::theme::sync_layout(self.layout, window, cx);
        screens::render(&self.screen, &self.ui, cx)
    }
}

/// The colour token each action control was drawn in for `screen` on `form`, by element id.
fn inks(cx: &mut HeadlessAppContext, screen: &Screen, form: Form) -> BTreeMap<String, u32> {
    let _ = photon::theme::take_inks();
    let screen = screen.clone();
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
    inks(cx, screen, form).get(elements::SESSION_END).copied()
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
    let menu = photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "frame-account-menu")
        .expect("the account menu fixture")
        .screen;
    let mut failures = Vec::new();
    for form in Form::ALL {
        match inks(&mut cx, &menu, form).get(elements::FRAME_SIGN_OUT) {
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
}
