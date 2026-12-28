//! A list that outgrows its room scrolls, stays where it was left, and follows a key's or a
//! controller's move: the palette's results (#338) and Account's sections (#339). Through the real screens on gpui's headless
//! context, in windows too low for the list.
//!
//! Each frame is drawn from a copy of the [`Ui`], as the app draws it (`focus: self.focus.clone()`
//! in `app.rs`, `linux_app.rs` and the browser's `live.rs`): a value that a view keeps from frame
//! to frame has to be shared between the copies.
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, one process per case, as
//! `tests/touch.rs` does and for the same reasons.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext as _, Context, HeadlessAppContext,
    IntoElement, Modifiers, MouseMoveEvent, Platform as _, PlatformInput, Render, ScrollDelta,
    ScrollHandle, ScrollWheelEvent, TouchPhase, Window,
};
use photon::device::Form;
use photon::elements;
use photon::model::account::{account_layout, AccountLayout};
use photon::model::launch_options::OptionRow;
use photon::model::touch::Posture;
use photon::screens::{self, Actions, Chrome, Focus, Frame, Page, Palette, Ring, Screen, Ui};
use photon::theme::Layout;

struct View {
    screen: Rc<RefCell<Screen>>,
    ring: Rc<RefCell<Ring>>,
    ui: Ui,
}

impl Render for View {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        photon::theme::forget_placed();
        let mut ui = self.ui.clone();
        ui.ring = self.ring.borrow().clone();
        screens::render(&self.screen.borrow(), &ui, cx)
    }
}

struct Rig {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    screen: Rc<RefCell<Screen>>,
    ring: Rc<RefCell<Ring>>,
    focus: Focus,
}

fn rig(screen: Screen, form: Form, window: (f32, f32)) -> Rig {
    rig_with(screen, Ring::none(), form, window)
}

/// [`rig`] with the focus ring where `ring` says from the first frame on.
fn rig_with(screen: Screen, ring: Ring, form: Form, (width, height): (f32, f32)) -> Rig {
    gpui_ui_kit::input::clear_all_input_states();
    let platform = gpui_macos::MacPlatform::new(true);
    let text_system = platform.text_system();
    drop(platform);
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    cx.update(|app| {
        photon::theme::install(app);
        photon::theme::set_layout(if form == Form::Tv {
            Layout::of(form, width, height)
        } else {
            Layout::DESKTOP
        });
        photon::theme::set_viewport(size(px(width), px(height)), app);
        screens::bind_keys(app);
    });
    let screen = Rc::new(RefCell::new(screen));
    let ring = Rc::new(RefCell::new(ring));
    let slot: Rc<RefCell<Option<Focus>>> = Default::default();
    let (shown, ringed, kept) = (Rc::clone(&screen), Rc::clone(&ring), Rc::clone(&slot));
    let window = cx
        .open_window(size(px(width), px(height)), move |_, app: &mut App| {
            let ui = Ui {
                actions: Actions::inert(),
                focus: Focus::new(app),
                chrome: Chrome::macos(),
                form,
                ring: Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            *kept.borrow_mut() = Some(ui.focus.clone());
            app.new(|_| View {
                screen: shown,
                ring: ringed,
                ui,
            })
        })
        .unwrap()
        .into();
    let focus = slot.borrow().clone().unwrap();
    let mut rig = Rig {
        cx,
        window,
        screen,
        ring,
        focus,
    };
    rig.draw();
    rig
}

impl Rig {
    fn draw_once(&mut self) {
        self.cx
            .update_window(self.window, |_, window, app| {
                window.refresh();
                let _ = window.draw(app);
            })
            .unwrap();
        self.cx.run_until_parked();
    }

    /// Two frames: a scroll asked for while one is built may show in the next.
    fn draw(&mut self) {
        self.draw_once();
        self.draw_once();
    }

    fn send(&mut self, event: PlatformInput) {
        self.cx
            .update_window(self.window, |_, window, app| {
                window.dispatch_event(event, app);
            })
            .unwrap();
        self.cx.run_until_parked();
        self.draw();
    }

    /// A wheel, a trackpad or a finger moves the content of `list` up by `by` points: they all
    /// reach the views as this event.
    fn scroll(&mut self, list: &ScrollHandle, by: f32) {
        let position = list.bounds().center();
        let modifiers = Modifiers::default();
        self.send(PlatformInput::MouseMove(MouseMoveEvent {
            position,
            pressed_button: None,
            modifiers,
        }));
        self.send(PlatformInput::ScrollWheel(ScrollWheelEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.0), px(-by))),
            modifiers,
            touch_phase: TouchPhase::Moved,
        }));
    }

    /// The focus ring on the element `id`, or nowhere.
    fn ring_on(&mut self, id: Option<&str>) {
        *self.ring.borrow_mut() = id.map_or_else(Ring::none, |id| Ring::on(id.to_owned()));
        self.draw();
    }

    /// Change the open palette, as the model does, and draw.
    fn palette(&mut self, change: impl FnOnce(&mut Palette)) {
        match &mut *self.screen.borrow_mut() {
            Screen::Frame(frame) => change(frame.palette.as_mut().expect("the palette is open")),
            _ => panic!("not a frame"),
        }
        self.draw();
    }

    /// The palette opened or closed.
    fn set_palette(&mut self, palette: Option<Palette>) {
        match &mut *self.screen.borrow_mut() {
            Screen::Frame(frame) => frame.palette = palette,
            _ => panic!("not a frame"),
        }
        self.draw();
    }
}

fn offset(list: &ScrollHandle) -> f32 {
    f32::from(list.offset().y)
}

/// Whether the middle of the element `id` lies inside `list`'s view.
fn in_view(list: &ScrollHandle, id: &str) -> bool {
    let row = photon::theme::placed(id).unwrap_or_else(|| panic!("{id} was not drawn"));
    let (view, middle) = (list.bounds(), row.center().y);
    view.top() < middle && middle < view.bottom()
}

/// Whether the element `id` lies inside `list`'s view with its focus ring: the line and the
/// keyline outside it, on all four sides. (Its marked bounds end where the line begins.)
fn ring_in_view(list: &ScrollHandle, id: &str) -> bool {
    let row = photon::theme::placed(id).unwrap_or_else(|| panic!("{id} was not drawn"));
    let (view, ring) = (list.bounds(), row.dilate(px(3.0)));
    view.left() <= ring.left()
        && ring.right() <= view.right()
        && view.top() <= ring.top()
        && ring.bottom() <= view.bottom()
}

/// Whether all of the row `id` lies inside `list`'s view, or its top where the view is lower.
fn row_in_view(list: &ScrollHandle, id: &str) -> bool {
    let row = photon::theme::placed(id).unwrap_or_else(|| panic!("{id} was not drawn"));
    let view = list.bounds().dilate(px(1.0));
    let top = view.top() <= row.top() && row.top() < view.bottom();
    top && (row.bottom() <= view.bottom() || row.size.height > view.size.height)
}

/// The windows the palette is tried in: a phone held sideways, and a low window on a desktop.
const LOW: [(Form, (f32, f32)); 2] = [(Form::Phone, (900.0, 412.0)), (Form::Mac, (1120.0, 420.0))];

const RESULTS: usize = 12;

/// The library under an open palette with [`RESULTS`] rows, the first one selected.
fn long_palette() -> Screen {
    let mut screen = photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "library-palette")
        .expect("the palette's fixture")
        .screen;
    let Screen::Frame(frame) = &mut screen else {
        panic!("not a frame");
    };
    let palette = frame.palette.as_mut().expect("the palette is open");
    let row = palette.groups[0].items[0].clone();
    palette.groups.truncate(1);
    palette.groups[0].items = vec![row; RESULTS];
    select(palette, 0);
    screen
}

fn select(palette: &mut Palette, index: usize) {
    for (n, row) in palette.groups[0].items.iter_mut().enumerate() {
        row.selected = n == index;
    }
}

/// The rig on [`long_palette`], and its list, which outgrows its room.
fn palette_rig((form, window): (Form, (f32, f32))) -> (Rig, ScrollHandle) {
    let rig = rig(long_palette(), form, window);
    let list = rig.focus.palette_scroll.clone();
    let last = elements::palette_item(RESULTS - 1);
    assert!(
        f32::from(list.max_offset().y) > 100.0,
        "{form:?}: room to scroll"
    );
    assert!(
        in_view(&list, &elements::palette_item(0)),
        "{form:?}: at the top"
    );
    assert!(
        !in_view(&list, &last),
        "{form:?}: the last row is out of sight"
    );
    (rig, list)
}

fn the_palettes_results_scroll_and_stay_there() {
    for low in LOW {
        let (mut rig, list) = palette_rig(low);
        rig.scroll(&list, 60.0);
        assert_eq!(offset(&list), -60.0, "{low:?}: scrolled");
        rig.draw();
        assert_eq!(
            offset(&list),
            -60.0,
            "{low:?}: the next frames leave it there"
        );
        rig.scroll(&list, 10_000.0);
        let last = elements::palette_item(RESULTS - 1);
        assert!(
            in_view(&list, &last),
            "{low:?}: the last row can be reached"
        );
    }
}

fn the_palettes_list_follows_the_selection() {
    for low in LOW {
        let (mut rig, list) = palette_rig(low);
        for to in (1..RESULTS).chain((0..RESULTS - 1).rev()) {
            rig.palette(|palette| {
                select(palette, to);
                palette.moves += 1;
            });
            let row = elements::palette_item(to);
            assert!(
                in_view(&list, &row),
                "{low:?}: row {to} is selected and shown"
            );
        }
        // The first row brings its group's title back to the list's edge: all that is left above
        // it is the list's own padding (`s2`) and hairline.
        let left = -offset(&list);
        assert!((0.0..10.0).contains(&left), "{low:?}: {left} above");
    }
}

fn a_new_query_and_a_new_opening_start_at_the_top() {
    for low in LOW {
        let (mut rig, list) = palette_rig(low);
        rig.scroll(&list, 60.0);
        assert_eq!(offset(&list), -60.0, "{low:?}: scrolled");
        rig.palette(|palette| palette.query.push('x'));
        assert_eq!(offset(&list), 0.0, "{low:?}: a new query");

        rig.scroll(&list, 60.0);
        assert_eq!(offset(&list), -60.0, "{low:?}: scrolled again");
        let Screen::Frame(frame) = long_palette() else {
            panic!("not a frame");
        };
        // The query it had when it was closed: only the closing says that this is a new opening.
        let mut reopened = frame.palette.expect("the palette is open");
        reopened.query.push('x');
        rig.set_palette(None);
        rig.set_palette(Some(reopened));
        assert_eq!(offset(&list), 0.0, "{low:?}: a new opening");
    }
}

/// The Account page as `account_layout` lays it out in a window of this size, and the sections'
/// element ids in order.
fn account_screen((width, _): (f32, f32)) -> (Screen, Vec<String>) {
    let mut screen = photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "account-profile")
        .expect("Account's fixture")
        .screen;
    let Screen::Frame(frame) = &mut screen else {
        panic!("not a frame");
    };
    let Page::Account(account) = &mut frame.page else {
        panic!("not Account");
    };
    account.layout = account_layout(Some(f64::from(width)), Posture::Flat, false);
    let ids: Vec<String> = account.sections.iter().map(|row| row.id.clone()).collect();
    assert_eq!(ids.len(), 11, "every section");
    (screen, ids)
}

/// The rig on [`account_screen`], its section list and the sections' ids.
fn sections_rig((form, window): (Form, (f32, f32))) -> (Rig, ScrollHandle, Vec<String>) {
    let (screen, ids) = account_screen(window);
    let rig = rig(screen, form, window);
    let list = rig.focus.account_nav_scroll.clone();
    assert!(in_view(&list, &ids[0]), "{form:?} {window:?}: at the top");
    (rig, list, ids)
}

/// [`account_screen`] with the section `id` chosen, as a link from another page opens it.
fn choose(screen: &mut Screen, id: &str) {
    let Screen::Frame(frame) = screen else {
        panic!("not a frame");
    };
    let Page::Account(account) = &mut frame.page else {
        panic!("not Account");
    };
    for row in &mut account.sections {
        row.selected = row.id == id;
    }
}

/// Windows the section list outgrows: beside the card (a phone held sideways, a low window), and
/// alone in a narrow window (a desktop's, a phone's that shares its screen).
const LOW_FOR_SECTIONS: [(Form, (f32, f32)); 4] = [
    (Form::Phone, (900.0, 412.0)),
    (Form::Mac, (1120.0, 420.0)),
    (Form::Mac, (560.0, 420.0)),
    (Form::Phone, (402.0, 420.0)),
];

/// Windows it fits: a phone held upright, and a desktop's, wide and narrow.
const HIGH_FOR_SECTIONS: [(Form, (f32, f32)); 3] = [
    (Form::Phone, (402.0, 874.0)),
    (Form::Mac, (1120.0, 900.0)),
    (Form::Mac, (560.0, 900.0)),
];

fn every_account_section_can_be_reached() {
    for low in LOW_FOR_SECTIONS {
        let (mut rig, list, ids) = sections_rig(low);
        let last = ids.last().unwrap();
        assert!(
            !in_view(&list, last),
            "{low:?}: the last one is out of sight"
        );
        rig.scroll(&list, 60.0);
        assert_eq!(offset(&list), -60.0, "{low:?}: scrolled");
        rig.draw();
        assert_eq!(
            offset(&list),
            -60.0,
            "{low:?}: the next frames leave it there"
        );
        rig.scroll(&list, 10_000.0);
        assert!(in_view(&list, last), "{low:?}: the last one is reached");
    }
}

fn the_account_sections_follow_the_ring_and_not_against_the_wheel() {
    for low in LOW_FOR_SECTIONS {
        let (mut rig, list, ids) = sections_rig(low);
        for id in ids.iter().chain(ids.iter().rev()) {
            rig.ring_on(Some(id));
            assert!(
                ring_in_view(&list, id),
                "{low:?}: {id} is shown with its ring"
            );
        }
        rig.scroll(&list, 10_000.0);
        assert!(
            in_view(&list, ids.last().unwrap()),
            "{low:?}: the wheel moves the list off the row with the ring"
        );
    }
}

/// The ring is on the last section in the first frame drawn: the list has never been laid out, and
/// shows it all the same.
fn a_ring_there_from_the_first_frame_is_shown() {
    for low in LOW_FOR_SECTIONS {
        let (screen, ids) = account_screen(low.1);
        let last = ids.last().unwrap();
        let rig = rig_with(screen, Ring::on(last.clone()), low.0, low.1);
        let list = rig.focus.account_nav_scroll.clone();
        assert!(ring_in_view(&list, last), "{low:?}: {last} is shown");
    }
}

/// The windows where the list stands beside the card, so that the chosen section is marked in it: a
/// phone held sideways, a low window on a tablet and on a desktop.
const LOW_BESIDE_THE_CARD: [(Form, (f32, f32)); 3] = [
    (Form::Phone, (900.0, 412.0)),
    (Form::Pad, (1120.0, 500.0)),
    (Form::Mac, (1120.0, 420.0)),
];

/// Account opens on a section far down the list with the ring on none (a touch): its entry is in
/// view, whole. The list is then the finger's, until another section is chosen.
fn the_chosen_section_is_shown_and_the_finger_may_leave_it() {
    for low in LOW_BESIDE_THE_CARD {
        let (mut screen, ids) = account_screen(low.1);
        let (first, last) = (&ids[0], ids.last().unwrap());
        choose(&mut screen, last);
        let mut rig = rig(screen, low.0, low.1);
        let list = rig.focus.account_nav_scroll.clone();
        assert!(
            offset(&list) < 0.0 && ring_in_view(&list, last),
            "{low:?}: open on {last}"
        );

        rig.scroll(&list, -10_000.0);
        rig.draw();
        assert_eq!(offset(&list), 0.0, "{low:?}: scrolled away, and left there");

        let middle = &ids[ids.len() - 2];
        choose(&mut rig.screen.borrow_mut(), middle);
        rig.draw();
        assert!(ring_in_view(&list, middle), "{low:?}: another choice");
        choose(&mut rig.screen.borrow_mut(), first);
        rig.draw();
        assert!(ring_in_view(&list, first), "{low:?}: and back up");
    }
}

/// What the list was scrolled for does not outlive the list: after a session that was drawn in
/// between, and after the window was so narrow that the list stood alone, the chosen section is
/// shown again, wherever the list was left.
fn the_chosen_section_is_shown_again_after_the_list_was_gone() {
    let low = LOW_BESIDE_THE_CARD[0];
    let session = photon::fixtures::all()
        .into_iter()
        .map(|fixture| fixture.screen)
        .find(Screen::is_session)
        .expect("a session's fixture");
    let (mut account, ids) = account_screen(low.1);
    let last = ids.last().unwrap();
    choose(&mut account, last);
    let mut alone = account.clone();
    if let Screen::Frame(Frame {
        page: Page::Account(account),
        ..
    }) = &mut alone
    {
        account.layout = AccountLayout::List;
    }
    for (name, between) in [("a session", session), ("the list alone", alone)] {
        let mut rig = rig(account.clone(), low.0, low.1);
        let list = rig.focus.account_nav_scroll.clone();
        assert!(ring_in_view(&list, last), "{name}: open on {last}");
        rig.scroll(&list, -10_000.0);
        *rig.screen.borrow_mut() = between;
        rig.draw();
        list.set_offset(point(px(0.0), px(0.0)));
        *rig.screen.borrow_mut() = account.clone();
        rig.draw();
        assert!(ring_in_view(&list, last), "{name}: shown again");
    }
}

/// The ring is on a section that the wheel has moved out of view, and Return chooses it: a card with
/// nothing to focus leaves the ring there, and the list shows the row.
fn choosing_the_row_with_the_ring_shows_it() {
    for low in LOW_BESIDE_THE_CARD {
        let (mut rig, list, ids) = sections_rig(low);
        let last = ids.last().unwrap();
        rig.ring_on(Some(last));
        rig.scroll(&list, -10_000.0);
        assert_eq!(offset(&list), 0.0, "{low:?}: scrolled away");
        choose(&mut rig.screen.borrow_mut(), last);
        rig.draw();
        assert!(ring_in_view(&list, last), "{low:?}: chosen, and shown");
    }
}

/// The ring goes from a row far down the list, as when a mouse is taken after the keys: the list
/// stays where it is, whatever is chosen. A click that lands then is on the row it was aimed at.
fn the_list_stays_when_the_ring_goes() {
    for low in LOW_BESIDE_THE_CARD {
        let (mut rig, list, ids) = sections_rig(low);
        let last = ids.last().unwrap();
        rig.ring_on(Some(last));
        let there = offset(&list);
        assert!(
            there < 0.0 && ring_in_view(&list, last),
            "{low:?}: scrolled"
        );
        rig.ring_on(None);
        assert_eq!(offset(&list), there, "{low:?}: the ring is gone");
        // The ring goes before the choice, and a choice made meanwhile is no reason to move later.
        rig.ring_on(Some(last));
        choose(&mut rig.screen.borrow_mut(), &ids[1]);
        rig.draw();
        assert_eq!(offset(&list), there, "{low:?}: chosen under the ring");
        rig.ring_on(None);
        assert_eq!(offset(&list), there, "{low:?}: and the ring is gone");
    }
}

/// A window made lower (a phone turned) with the ring on the last section: the first frame at the
/// new size already finds where the list has to stand, whether or not anything draws another.
fn a_lower_window_keeps_the_ring_in_view() {
    for form in [Form::Phone, Form::Mac] {
        let (mut rig, list, ids) = sections_rig((form, (1000.0, 1000.0)));
        let last = ids.last().unwrap();
        rig.ring_on(Some(last));
        assert_eq!(offset(&list), 0.0, "{form:?}: all in view");
        rig.cx
            .simulate_window_resize(rig.window, size(px(1000.0), px(420.0)));
        // Read before anything here draws: the resize has drawn the window once, by itself.
        let found = offset(&list);
        assert!(found < 0.0, "{form:?}: scrolled in the first frame");
        rig.draw_once();
        assert_eq!(offset(&list), found, "{form:?}: at its place at once");
        assert!(ring_in_view(&list, last), "{form:?}: {last} is shown");
    }
}

/// The ring stays on a section while another page is shown, and the list was scrolled away from
/// it before: on the way back it is shown again.
fn account_opened_again_shows_the_ring() {
    let low = LOW_FOR_SECTIONS[0];
    let (mut rig, list, ids) = sections_rig(low);
    rig.ring_on(Some(&ids[0]));
    rig.scroll(&list, 10_000.0);
    assert!(!in_view(&list, &ids[0]), "scrolled away");
    let account = rig.screen.borrow().clone();
    let mut library = long_palette();
    if let Screen::Frame(frame) = &mut library {
        frame.palette = None;
    }
    *rig.screen.borrow_mut() = library;
    rig.draw();
    *rig.screen.borrow_mut() = account;
    rig.draw();
    assert!(ring_in_view(&list, &ids[0]), "shown again");
}

/// The TV layout, where the list scrolled before: a remote or a controller brings each row into
/// view, down and up again.
fn the_tv_layouts_sections_follow_the_ring() {
    let (mut rig, list, ids) = sections_rig((Form::Tv, (1280.0, 720.0)));
    let last = ids.last().unwrap();
    assert!(!in_view(&list, last), "the last one is out of sight");
    for id in ids.iter().chain(ids.iter().rev()) {
        rig.ring_on(Some(id));
        assert!(in_view(&list, id), "{id} has the ring and is shown");
    }
}

fn account_sections_that_fit_do_not_scroll() {
    for high in HIGH_FOR_SECTIONS {
        let (mut rig, list, ids) = sections_rig(high);
        assert!(in_view(&list, ids.last().unwrap()), "{high:?}: all in view");
        rig.scroll(&list, 60.0);
        assert_eq!(offset(&list), 0.0, "{high:?}: nothing to scroll");
        for id in &ids {
            rig.ring_on(Some(id));
            assert!(ring_in_view(&list, id), "{high:?}: {id}'s ring is whole");
        }
        assert_eq!(offset(&list), 0.0, "{high:?}: the ring moves nothing");
    }
}

/// The launch options open over a game's page, their list, and each column's title and rows.
fn launch_options(
    form: Form,
    window: (f32, f32),
) -> (Rig, ScrollHandle, [(&'static str, Vec<OptionRow>); 3]) {
    let screen = photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == "options-default")
        .expect("the launch options' fixture")
        .screen;
    let Screen::Frame(frame) = &screen else {
        panic!("not a frame");
    };
    let Page::Game(game) = &frame.page else {
        panic!("not a game page");
    };
    let columns = &game.options.as_ref().expect("the options are open").columns;
    let columns = [
        ("Codec", columns.codec.clone()),
        ("Frame rate", columns.fps.clone()),
        ("Resolution", columns.resolution.clone()),
    ];
    let rig = rig(screen, form, window);
    let list = rig.focus.options_scroll.clone();
    (rig, list, columns)
}

/// The columns beside each other, each with the line before it, end where the tallest one does, and not
/// above `at_least`.
fn lines_go_all_the_way_down(columns: &[(&'static str, Vec<OptionRow>); 3], at_least: f32) {
    let place = |id: String| photon::theme::placed(&id).unwrap_or_else(|| panic!("no {id}"));
    let held = columns
        .iter()
        .map(|(title, _)| f32::from(place(elements::options_end(title)).bottom()))
        .fold(at_least, f32::max);
    for (title, _) in columns {
        let line = f32::from(place(elements::options_column(title)).bottom());
        assert!(line >= held - 1.0, "{title} ends at {line}, not at {held}");
    }
}

/// The launch options beside each other in a window lower than they are, as on a large phone held
/// sideways: every choice can be reached with the finger, and the lines between the columns go all the
/// way down.
fn every_launch_option_can_be_reached() {
    for low in [
        (Form::Phone, (914.0, 411.0)),
        (Form::Phone, (956.0, 440.0)),
        (Form::Phone, (852.0, 393.0)),
        (Form::Phone, (411.0, 700.0)),
        (Form::Mac, (1120.0, 420.0)),
    ] {
        let (mut rig, list, columns) = launch_options(low.0, low.1);
        assert!(
            f32::from(list.max_offset().y) > 20.0,
            "{low:?}: room to scroll"
        );
        // The narrower ones stack the columns.
        if low.1 .0 > 900.0 {
            lines_go_all_the_way_down(&columns, 0.0);
        }
        for (_, rows) in &columns {
            let id = &rows.last().expect("a row").id;
            // As far down as it goes, or until the row shows (the figures may be under the rows).
            for _ in 0..200 {
                if in_view(&list, id) {
                    break;
                }
                rig.scroll(&list, 20.0);
            }
            assert!(in_view(&list, id), "{low:?}: {id} can be reached");
            rig.scroll(&list, -10_000.0);
            assert_eq!(offset(&list), 0.0, "{low:?}: and back");
        }
    }
    let (_, list, columns) = launch_options(Form::Mac, (1120.0, 900.0));
    lines_go_all_the_way_down(&columns, f32::from(list.bounds().bottom()));
    assert_eq!(
        f32::from(list.max_offset().y),
        0.0,
        "nothing to scroll where they fit"
    );
}

/// With a key or a controller, where focus is only ever on a choice (#402): the last row of a column
/// brings the hint under it into view, and the first one its title, beside each other or stacked, in
/// a low window, on a phone and on the TV.
fn the_options_titles_and_hints_come_with_the_ring() {
    for low in [
        (Form::Phone, (914.0, 411.0)),
        (Form::Phone, (411.0, 700.0)),
        (Form::Mac, (1120.0, 420.0)),
        (Form::Tv, (1280.0, 720.0)),
        (Form::Tv, (1280.0, 560.0)),
    ] {
        let (mut rig, list, columns) = launch_options(low.0, low.1);
        assert!(
            f32::from(list.max_offset().y) > 20.0,
            "{low:?}: room to scroll"
        );
        for (title, rows) in &columns {
            let on: Vec<&str> = rows
                .iter()
                .filter(|row| row.enabled)
                .map(|row| row.id.as_str())
                .collect();
            let (first, last) = (on[0], on[on.len() - 1]);
            for (id, end) in [(last, "hint"), (first, "title"), (last, "hint again")] {
                rig.ring_on(Some(id));
                let place = |id: String| photon::theme::placed(&id).unwrap();
                let row = place(id.to_owned());
                let view = list.bounds();
                assert!(row_in_view(&list, id), "{low:?}: {id} is shown");
                // All of it, or as much as there is room for with the row (a column may end with
                // choices this device cannot make).
                let (part, seen) = if end == "title" {
                    let title = place(elements::options_title(title));
                    let room = row.bottom() - title.top() > view.size.height - px(1.0);
                    let full = room && (row.bottom() - view.bottom()).abs() < px(24.0);
                    (title, view.top() <= title.top() || full)
                } else {
                    let end = place(elements::options_end(title));
                    let room = end.bottom() - row.top() > view.size.height - px(1.0);
                    let full = room && (row.top() - view.top()).abs() < px(24.0);
                    (end, end.bottom() <= view.bottom() || full)
                };
                assert!(
                    seen,
                    "{low:?}: {title}'s {end}: {part:?}, {row:?} in {view:?}"
                );
            }
        }
        // The figures and the verdict of a short panel are under the last of them.
        let end = f32::from(list.offset().y + list.max_offset().y);
        if low.0 == Form::Phone {
            assert!(end.abs() < 1.0, "{low:?}: {end} left under the last row");
        }
    }
}

/// Where there is no room for a title or a hint beside its row, the row is what shows.
fn a_very_low_list_shows_the_row() {
    let (mut rig, list, columns) = launch_options(Form::Phone, (914.0, 310.0));
    for (_, rows) in &columns {
        for row in rows
            .iter()
            .chain(rows.iter().rev())
            .filter(|row| row.enabled)
        {
            rig.ring_on(Some(&row.id));
            assert!(row_in_view(&list, &row.id), "{} is shown", row.id);
        }
    }
}

/// A mouse gives a row the focus as its button goes down, with no ring in sight: a row in full view
/// stays under the pointer, or the click would be lost.
fn a_press_on_an_option_in_view_moves_nothing() {
    for low in [
        (Form::Phone, (914.0, 411.0)),
        (Form::Phone, (411.0, 700.0)),
        (Form::Mac, (1120.0, 420.0)),
    ] {
        let (mut rig, list, columns) = launch_options(low.0, low.1);
        for (title, rows) in &columns {
            for row in [rows.first().unwrap(), rows.last().unwrap()] {
                let id = &row.id;
                // Just in view: what is above or under it is not.
                let first = id == &rows[0].id;
                rig.ring_on(None);
                rig.scroll(&list, if first { 10_000.0 } else { -10_000.0 });
                for _ in 0..400 {
                    if ring_in_view(&list, id) {
                        break;
                    }
                    rig.scroll(&list, if first { -2.0 } else { 2.0 });
                }
                assert!(ring_in_view(&list, id), "{low:?}: {title}: {id} is in view");
                let before = offset(&list);
                rig.ring.borrow_mut().focused = Some(id.clone().into());
                rig.draw();
                assert_eq!(offset(&list), before, "{low:?}: {title}: {id} has moved");
            }
        }
    }
}

const CASES: &[(&str, fn())] = &[
    (
        "a_very_low_list_shows_the_row",
        a_very_low_list_shows_the_row,
    ),
    (
        "a_press_on_an_option_in_view_moves_nothing",
        a_press_on_an_option_in_view_moves_nothing,
    ),
    (
        "the_options_titles_and_hints_come_with_the_ring",
        the_options_titles_and_hints_come_with_the_ring,
    ),
    (
        "every_launch_option_can_be_reached",
        every_launch_option_can_be_reached,
    ),
    (
        "every_account_section_can_be_reached",
        every_account_section_can_be_reached,
    ),
    (
        "the_account_sections_follow_the_ring_and_not_against_the_wheel",
        the_account_sections_follow_the_ring_and_not_against_the_wheel,
    ),
    (
        "a_ring_there_from_the_first_frame_is_shown",
        a_ring_there_from_the_first_frame_is_shown,
    ),
    (
        "the_chosen_section_is_shown_and_the_finger_may_leave_it",
        the_chosen_section_is_shown_and_the_finger_may_leave_it,
    ),
    (
        "the_chosen_section_is_shown_again_after_the_list_was_gone",
        the_chosen_section_is_shown_again_after_the_list_was_gone,
    ),
    (
        "choosing_the_row_with_the_ring_shows_it",
        choosing_the_row_with_the_ring_shows_it,
    ),
    (
        "the_list_stays_when_the_ring_goes",
        the_list_stays_when_the_ring_goes,
    ),
    (
        "a_lower_window_keeps_the_ring_in_view",
        a_lower_window_keeps_the_ring_in_view,
    ),
    (
        "account_opened_again_shows_the_ring",
        account_opened_again_shows_the_ring,
    ),
    (
        "the_tv_layouts_sections_follow_the_ring",
        the_tv_layouts_sections_follow_the_ring,
    ),
    (
        "account_sections_that_fit_do_not_scroll",
        account_sections_that_fit_do_not_scroll,
    ),
    (
        "the_palettes_results_scroll_and_stay_there",
        the_palettes_results_scroll_and_stay_there,
    ),
    (
        "the_palettes_list_follows_the_selection",
        the_palettes_list_follows_the_selection,
    ),
    (
        "a_new_query_and_a_new_opening_start_at_the_top",
        a_new_query_and_a_new_opening_start_at_the_top,
    ),
];

fn main() {
    let mut args = std::env::args()
        .skip(1)
        .filter(|arg| !arg.starts_with("--"));
    if let Some(name) = args.next() {
        let case = CASES
            .iter()
            .find(|(n, _)| *n == name)
            .expect("unknown case");
        (case.1)();
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let mut failed = 0;
    for (name, _) in CASES {
        let status = std::process::Command::new(&exe).arg(name).status().unwrap();
        println!(
            "test {name} ... {}",
            if status.success() { "ok" } else { "FAILED" }
        );
        failed += u32::from(!status.success());
    }
    println!("\n{} passed; {failed} failed", CASES.len() as u32 - failed);
    std::process::exit(i32::from(failed > 0));
}
