//! The ids `photon::elements` lists are the ids drawn: every fixture screen is rendered offscreen
//! (the snapshot renderer's headless path) and the interactive nodes the toolkit registered in its
//! accessibility tree while drawing it (buttons, text fields, checkboxes, under their element
//! ids, with their disabled state) are compared with `elements(&screen)`.
//!
//! The session's picture (`session.video`) is a plain div with a click handler, not a toolkit
//! component, so it registers no toolkit node; it is left out of the comparison.
//!
//! The library's grid is windowed: it draws the tiles near the viewport, while `elements()` lists
//! every tile (an act reaches a tile through the model, drawn or not). So a tile's ids
//! (`library.app.<id>.open`, `.favourite`, `.launch`) must be listed when drawn, every tile drawn
//! must be whole (all of its ids), and the first tile must be drawn; every other id matches
//! exactly.
//!
//! Home's rails are windowed the same way across (`home.<rail>.<id>.open`): a rail tile drawn must
//! be listed, and each rail's first tile and the hero's Play must be drawn.
//!
//! The ⌘K palette is drawn over the frame, which stays drawn behind its scrim (occluded, and out
//! of reach of Tab, which the palette keeps): only the palette's own ids are compared then. The
//! launch options panel over a game page is modal the same way: only its `game.options.*` ids.

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui::{
    px, size, AnyWindowHandle, App, AppContext as _, Context, ElementId, HeadlessAppContext,
    IntoElement, Platform as _, PlatformHeadlessRenderer, Render, Window,
};
use gpui_macos::metal_renderer::MetalHeadlessRenderer;
use gpui_ui_kit::{AccessibilityTree, AriaRole, AriaState};
use photon::elements::{self, ElementKind};
use photon::screens::{self, Actions, Focus, Screen, Ui};

struct View {
    screen: Screen,
    ui: Ui,
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        screens::render(&self.screen, &self.ui, cx)
    }
}

/// The interactive nodes drawn for `screen`: id to enabled.
fn drawn(cx: &mut HeadlessAppContext, screen: &Screen) -> BTreeMap<String, bool> {
    gpui_ui_kit::input::clear_all_input_states();
    cx.update(|app| app.set_global(AccessibilityTree::new()));
    let screen = screen.clone();
    let handle = cx
        .open_window(size(px(1120.0), px(700.0)), move |_, app: &mut App| {
            let ui = Ui {
                actions: Actions::inert(),
                focus: Focus::new(app),
                chrome: screens::Chrome::macos(),
                form: photon::device::Form::Mac,
                ring: photon::screens::Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            app.new(|_| View { screen, ui })
        })
        .expect("open the window");
    let any: AnyWindowHandle = handle.into();
    cx.update_window(any, |_, window, app| {
        let _ = window.draw(app);
    })
    .expect("draw");
    let nodes = cx.update(|app| {
        app.global::<AccessibilityTree>()
            .nodes_in_order()
            .into_iter()
            .filter(|node| {
                matches!(
                    node.props.role,
                    AriaRole::Button | AriaRole::Textbox | AriaRole::Checkbox
                )
            })
            .filter_map(|node| match &node.element_id {
                ElementId::Name(name) => Some((
                    name.to_string(),
                    !node.props.states.contains(&AriaState::Disabled),
                )),
                _ => None,
            })
            .collect()
    });
    cx.update_window(any, |_, window, _| window.remove_window())
        .expect("close the window");
    nodes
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

    let mut fixtures = photon::fixtures::all();
    // A sign-in in flight: its button is drawn disabled, and listed so.
    let mut signing_in = None;
    for fixture in &fixtures {
        if let Screen::SignIn(sign_in) = &fixture.screen {
            let mut sign_in = sign_in.clone();
            sign_in.signing_in = true;
            signing_in = Some(Screen::SignIn(sign_in));
            break;
        }
    }
    let signing_in = signing_in.expect("a sign-in fixture");

    let mut checked = 0;
    let mut cases: Vec<(String, Screen)> = fixtures
        .drain(..)
        .map(|fixture| (fixture.name.to_owned(), fixture.screen))
        .collect();
    cases.push(("sign-in-signing-in".into(), signing_in));
    for (name, screen) in cases {
        let listed: BTreeMap<String, bool> = elements::elements(&screen)
            .into_iter()
            .filter(|element| element.kind != ElementKind::Surface)
            .map(|element| (element.id, element.enabled))
            .collect();
        let mut drawn = drawn(&mut cx, &screen);
        // The Library draws no heading (owner review 2026-11-26): its page is a region named
        // "Library" (`library.page`), for VoiceOver's landmarks.
        if matches!(&screen, Screen::Frame(frame) if matches!(frame.page, screens::Page::Library(_)))
        {
            let region = cx.update(|app| {
                app.global::<AccessibilityTree>()
                    .nodes_in_order()
                    .into_iter()
                    .find(|node| {
                        matches!(&node.element_id, ElementId::Name(id) if id.as_ref() == elements::LIBRARY_PAGE)
                    })
                    .map(|node| (node.props.role, node.label.to_string()))
            });
            assert_eq!(
                region,
                Some((AriaRole::Region, "Library".to_owned())),
                "{name}: the Library's region and its label"
            );
        }
        if matches!(&screen, Screen::Frame(frame) if frame.palette.is_some()) {
            drawn.retain(|id, _| id.starts_with("palette."));
        }
        // Couch mode's prompt over Home: only its own buttons (Home stays drawn behind it).
        if matches!(&screen, Screen::Frame(frame) if frame.couch_leave) {
            drawn.retain(|id, _| id.starts_with("couch."));
        }
        // So is the launch options panel over a game page.
        if matches!(
            &screen,
            Screen::Frame(screens::Frame { page: screens::Page::Game(game), .. })
                if game.options.is_some()
        ) {
            drawn.retain(|id, _| id.starts_with("game.options."));
        }
        // And a dialog over the Account page: only its own controls (the page stays drawn
        // behind its scrim, occluded).
        if let Screen::Frame(screens::Frame {
            page: screens::Page::Account(account),
            ..
        }) = &screen
        {
            if let Some(dialog) = &account.dialog {
                let own: Vec<String> = dialog.controls().into_iter().map(|c| c.id).collect();
                drawn.retain(|id, _| own.contains(id));
            }
        }
        let is_tile = |id: &String| {
            id.starts_with("library.app.")
                || id.starts_with("game.related.")
                || (id.starts_with("home.")
                    && id.ends_with(".open")
                    && id != elements::HOME_HERO_OPEN
                    && id != elements::HOME_OPEN_LIBRARY)
        };
        let (drawn_tiles, drawn): (BTreeMap<_, _>, BTreeMap<_, _>) =
            drawn.into_iter().partition(|(id, _)| is_tile(id));
        let (listed_tiles, listed): (BTreeMap<_, _>, BTreeMap<_, _>) =
            listed.into_iter().partition(|(id, _)| is_tile(id));
        assert_eq!(
            drawn, listed,
            "{name}: the ids drawn (left) are not the ids `elements()` lists (right)"
        );
        for (id, enabled) in &drawn_tiles {
            assert_eq!(
                listed_tiles.get(id),
                Some(enabled),
                "{name}: {id} is drawn but not listed as drawn"
            );
        }
        let palette_open = matches!(&screen, Screen::Frame(frame) if frame.palette.is_some());
        if let Some(library) = screen.library().filter(|_| !palette_open) {
            if let Some(first) = library.items.first() {
                let open = elements::app_open(first.id);
                assert!(
                    library.empty.is_some() || drawn_tiles.contains_key(&open),
                    "{name}: the first tile is not drawn"
                );
            }
            for item in &library.items {
                let ids = [
                    Some(elements::app_open(item.id)),
                    Some(elements::app_favourite(item.id)),
                    library.can_launch.then(|| elements::app_launch(item.id)),
                ];
                let shown = ids
                    .iter()
                    .flatten()
                    .filter(|id| drawn_tiles.contains_key(*id))
                    .count();
                let all = ids.iter().flatten().count();
                assert!(
                    shown == 0 || shown == all,
                    "{name}: {} is drawn in part ({shown} of {all} ids)",
                    item.name
                );
            }
        }
        if let Screen::Frame(photon::screens::Frame {
            page: photon::screens::Page::Home(home),
            palette: None,
            couch_leave: false,
            ..
        }) = &screen
        {
            for rail in &home.rails {
                if let Some(first) = rail.tiles.first() {
                    let open = elements::home_tile(rail.kind, first.app_id);
                    assert!(
                        drawn_tiles.contains_key(&open),
                        "{name}: {open}, a rail's first tile, is not drawn"
                    );
                }
            }
            if matches!(home.hero, photon::screens::HeroPanel::Featured(_)) && home.can_launch {
                assert_eq!(
                    drawn.get(elements::HOME_HERO_LAUNCH),
                    Some(&true),
                    "{name}: the hero's Play"
                );
            }
        }
        if name == "sign-in-signing-in" {
            assert_eq!(drawn.get(elements::SIGN_IN_SUBMIT), Some(&false), "{name}");
        }
        checked += 1;
    }
    #[allow(clippy::print_stdout)] // the harness-less test's summary line
    {
        println!("element ids: {checked} screens drawn, every id matches `elements()`");
    }
}
