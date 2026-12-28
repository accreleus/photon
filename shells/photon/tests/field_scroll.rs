//! A text longer than its field moves so that its caret shows (issue #429), in three of the
//! app's own fields, with the Mac's real text system and the app's font, at the person's text
//! sizes: the name in the "Rename device" dialog, the Search page's field, and the sign-in
//! form's e-mail address, where each letter in sight also takes its click (#326).
//!
//! The Search page also quotes a search that finds nothing: that sentence wraps inside the page's
//! margins (#453). The palette quotes it too, in the row that opens the Search page: there it is
//! cut, and the row's title is not (#530).
//!
//! What moves the line is the kit's (`third_party/gpui_ui_kit/src/input/scroll_tests.rs`); this
//! shows that the app's fields have it, with letters that are not all equally wide.
//!
//! Needs `--features snapshots` (gpui's `test-support`). A plain `main`, one process per case, as
//! `tests/caret_place.rs` does and for the same reasons.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]
#![cfg(all(photon_macos, feature = "snapshots"))]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    point, px, size, AnyWindowHandle, App, AppContext as _, Bounds, Context, HeadlessAppContext,
    IntoElement, Keystroke, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, Pixels,
    Platform as _, PlatformInput, Render, Window,
};
use photon::design::tokens;
use photon::device::Form;
use photon::elements::{LIBRARY_SEARCH, PALETTE_SEARCH, SIGN_IN_EMAIL};
use photon::model::account::{Btn, ButtonKind, Dialog, Field, RENAME_FIELD, RENAME_SAVE};
use photon::screens::{self, Actions, Chrome, Focus, Page, Ring, Screen, Ui};
use photon::theme::Layout;

/// A phone held upright.
const PHONE: (f32, f32) = (390.0, 844.0);
/// Sixty-four letters, wide and narrow ones, each the name of a key.
const NAME: &str = "ThequietharbourbeyondthenorthernlighthouseatlowtideWWWiiiWWWmmm0";
/// How wide the font draws ".com" at the usual text size, up to a pixel.
const COM: f32 = 30.0;
/// How long one case may take. Each runs for a few seconds.
const CASE_LIMIT: Duration = Duration::from_secs(40);

struct View {
    screen: Rc<RefCell<Screen>>,
    layout: Layout,
    ui: Ui,
}

impl Render for View {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        photon::theme::forget_placed();
        photon::theme::sync_layout(self.layout, window, cx);
        screens::render(&self.screen.borrow(), &self.ui, cx)
    }
}

struct Rig {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    screen: Rc<RefCell<Screen>>,
    /// The field's element id.
    field: &'static str,
}

fn fixture(name: &str) -> Screen {
    photon::fixtures::all()
        .into_iter()
        .find(|fixture| fixture.name == name)
        .unwrap_or_else(|| panic!("no fixture {name}"))
        .screen
}

/// The screen's field `field` holds `text`, or is asked what it holds.
fn field_text(screen: &mut Screen, field: &str, text: Option<&str>) -> String {
    let put = |held: &mut String| {
        if let Some(text) = text {
            text.clone_into(held);
        }
        held.clone()
    };
    match screen {
        Screen::SignIn(form) if field == SIGN_IN_EMAIL => put(&mut form.email),
        Screen::Frame(frame) => match &mut frame.page {
            Page::Search(library) if field == LIBRARY_SEARCH => {
                put(&mut Arc::make_mut(library).query)
            }
            Page::Account(account) if field == RENAME_FIELD => {
                let dialog = account.dialog.as_mut().expect("the dialog");
                put(&mut dialog.field.as_mut().expect("its field").text)
            }
            _ => panic!("no field {field} on this page"),
        },
        _ => panic!("no field {field} on this screen"),
    }
}

/// The "Rename device" dialog over the devices, its field empty.
fn rename() -> Screen {
    let mut screen = fixture("account-devices");
    let Screen::Frame(frame) = &mut screen else {
        panic!("not a page");
    };
    let Page::Account(account) = &mut frame.page else {
        panic!("not the account");
    };
    account.dialog = Some(Dialog {
        title: "Rename device".into(),
        body: Vec::new(),
        field: Some(Field {
            id: RENAME_FIELD.into(),
            label: "Device name".into(),
            placeholder: "Living room".into(),
            text: String::new(),
            secret: None,
            enabled: true,
            submit: None,
        }),
        list: Vec::new(),
        buttons: vec![Btn {
            id: RENAME_SAVE.into(),
            label: "Save".into(),
            kind: ButtonKind::Primary,
            enabled: true,
            action: None,
            words: quasar_client_core::ui::LabelContext::Default,
            row: None,
        }],
        focus: RENAME_FIELD.into(),
    });
    screen
}

/// `screen` in a window as large as `window` on `form`, text at `text` times its size, with the
/// caret in its field `field`. The screen keeps what is typed there, as the model does.
fn rig(
    screen: Screen,
    field: &'static str,
    form: Form,
    (width, height): (f32, f32),
    text: f32,
) -> Rig {
    gpui_ui_kit::input::clear_all_input_states();
    let text_system = gpui_macos::MacPlatform::new(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), || Ok(None));
    let layout = Layout {
        scale: photon::design::applied_layout_scale(form, width, height),
        ..Layout::DESKTOP
    }
    .with_text(text);
    cx.update(|app| {
        photon::theme::install(app);
        photon::theme::set_layout(layout);
        photon::theme::set_viewport(size(px(width), px(height)), app);
        screens::bind_keys(app);
    });
    let screen = Rc::new(RefCell::new(screen));
    let [shown, email, query, name] = [(); 4].map(|()| Rc::clone(&screen));
    let window = cx
        .open_window(size(px(width), px(height)), move |_, app: &mut App| {
            let mut actions = Actions::inert();
            actions.email_changed = Rc::new(move |text: &str, _: &mut Window, _: &mut App| {
                field_text(&mut email.borrow_mut(), SIGN_IN_EMAIL, Some(text));
            });
            actions.library_query = Rc::new(move |text: &str, _: &mut Window, _: &mut App| {
                field_text(&mut query.borrow_mut(), LIBRARY_SEARCH, Some(text));
            });
            actions.account_field =
                Rc::new(move |_: &str, text: &str, _: &mut Window, _: &mut App| {
                    field_text(&mut name.borrow_mut(), RENAME_FIELD, Some(text));
                });
            let ui = Ui {
                actions,
                focus: Focus::new(app),
                chrome: Chrome {
                    tap_blurs: form == Form::Phone,
                    ..Chrome::macos()
                },
                form,
                ring: Ring::none(),
                art: Default::default(),
                keyboard: None,
            };
            app.new(|_| View {
                screen: shown,
                layout,
                ui,
            })
        })
        .unwrap()
        .into();
    let mut rig = Rig {
        cx,
        window,
        screen,
        field,
    };
    rig.cx
        .update_window(rig.window, |_, window, _| window.activate_window())
        .unwrap();
    rig.draw();
    let field = rig.frame();
    rig.click(field.right() - px(6.0));
    rig
}

impl Rig {
    fn draw(&mut self) {
        for _ in 0..2 {
            self.cx
                .update_window(self.window, |_, window, app| {
                    window.refresh();
                    let _ = window.draw(app);
                })
                .unwrap();
            self.cx.run_until_parked();
        }
    }

    fn send(&mut self, event: PlatformInput) {
        self.cx
            .update_window(self.window, |_, window, app| {
                window.dispatch_event(event, app);
            })
            .unwrap();
        self.draw();
    }

    /// A click in the field, `x` points from the window's left side.
    fn click(&mut self, x: Pixels) {
        let position = point(x, self.frame().center().y);
        let (button, modifiers) = (MouseButton::Left, Modifiers::default());
        self.send(PlatformInput::MouseDown(MouseDownEvent {
            button,
            position,
            modifiers,
            click_count: 1,
            first_mouse: false,
        }));
        self.send(PlatformInput::MouseUp(MouseUpEvent {
            button,
            position,
            modifiers,
            click_count: 1,
        }));
    }

    fn key(&mut self, key: &str) {
        let keystroke = Keystroke::parse(key).unwrap();
        self.cx
            .update_window(self.window, |_, window, app| {
                window.dispatch_keystroke(keystroke, app);
            })
            .unwrap();
        self.draw();
    }

    fn bounds(&mut self, mark: &str) -> Bounds<Pixels> {
        self.cx
            .debug_bounds(self.window, mark)
            .unwrap()
            .unwrap_or_else(|| panic!("{mark} is not drawn"))
    }

    fn frame(&mut self) -> Bounds<Pixels> {
        self.bounds(self.field)
    }

    fn caret(&mut self) -> Bounds<Pixels> {
        self.bounds(&format!("{}-cursor", self.field))
    }

    fn holds(&self) -> String {
        field_text(&mut self.screen.borrow_mut(), self.field, None)
    }

    /// The caret is in the field, and the field in the window.
    fn sees_caret(&mut self, width: f32, when: &str) {
        let (frame, caret) = (self.frame(), self.caret());
        assert!(
            px(0.0) <= frame.left() && frame.right() <= px(width),
            "{when}: the field is at {frame:?}"
        );
        assert!(
            frame.left() + px(4.0) < caret.left() && caret.right() < frame.right() - px(4.0),
            "{when}: the caret is drawn at {caret:?}, the field at {frame:?}"
        );
    }
}

/// A long name typed letter by letter, then the caret walked back through it: it is in sight
/// all the way, and the field keeps its size.
fn a_long_name_stays_in_sight(screen: Screen, field: &'static str, text: f32) {
    let mut rig = rig(screen, field, Form::Phone, PHONE, text);
    let frame = rig.frame();
    for letter in NAME.chars() {
        let key = if letter.is_uppercase() {
            format!("shift-{}", letter.to_lowercase())
        } else {
            letter.to_string()
        };
        rig.key(&key);
        rig.sees_caret(PHONE.0, &format!("{field} at {text}, {letter:?} typed"));
    }
    assert_eq!(rig.holds().to_lowercase(), NAME.to_lowercase());
    assert_eq!(rig.frame().size, frame.size, "{field}: as large as before");
    for left in (0..NAME.len()).rev() {
        rig.key("left");
        rig.sees_caret(PHONE.0, &format!("{field} at {text}, back to {left}"));
    }
    let start = rig.caret().left();
    rig.key("end");
    rig.sees_caret(PHONE.0, &format!("{field} at {text}, End"));
    assert!(
        rig.caret().left() > start + px(100.0),
        "{field}: the text is longer than a word"
    );
}

/// An address longer than its field, the caret at its end. A click on the left part of a letter
/// in sight goes before it, one on its right part behind it.
fn the_letters_in_sight_take_their_clicks(text: f32) {
    let address = format!("{}@example.com", "william.miller.".repeat(8));
    let mut screen = fixture("sign-in-empty");
    field_text(&mut screen, SIGN_IN_EMAIL, Some(&address));
    let mut rig = rig(screen, SIGN_IN_EMAIL, Form::Mac, (1120.0, 700.0), text);
    rig.key("end");
    // The caret walked back from the end while the line stands still: where the last letters
    // are drawn.
    let last = 24;
    let mut drawn = vec![rig.caret().left()];
    for _ in 0..last {
        rig.key("left");
        drawn.push(rig.caret().left());
    }
    drawn.reverse();
    let first = address.len() - last;
    let frame = rig.frame();
    assert!(
        drawn.windows(2).all(|pair| pair[0] < pair[1]) && drawn[0] > frame.left() + px(12.0),
        "the last {last} letters are in sight: {drawn:?} in {frame:?}"
    );
    let end = drawn[last];
    assert!(
        frame.right() - end < px(24.0),
        "the text is longer than its field and ends at the field's edge: {end:?} in {frame:?}"
    );
    // At 135 % the letters did not grow before #391, and this case said nothing of it.
    let wide = drawn[last] - drawn[last - 4];
    assert!(
        (wide - px(COM * text)).abs() < px(3.0),
        "at {text}: \".com\" is {wide:?} wide, and {COM} at the usual size"
    );
    for letter in ['i', 'm', '@'] {
        let at = address.rfind(letter).unwrap();
        let (left, right) = (drawn[at - first], drawn[at + 1 - first]);
        for (part, wanted) in [(0.25, at), (0.75, at + 1)] {
            rig.key("end");
            assert!(
                (rig.caret().left() - end).abs() < px(1.0),
                "back at the end"
            );
            // Half a pixel left of the carets, which are rounded up (`tests/caret_place.rs`).
            let press = left + (right - left) * part - px(0.5);
            rig.click(press);
            rig.key("0");
            let mut typed = address.clone();
            typed.insert(wanted, '0');
            assert_eq!(
                rig.holds(),
                typed,
                "at {text}: a press at {press:?}, {part} of the way into the {letter:?} between \
                 {left:?} and {right:?}"
            );
            rig.key("backspace");
        }
    }
}

/// Where the Search page draws the sentence under "Nothing matches" for `search`, quoted in full, in
/// a window as large as `window` on a phone, with text at `text` times its size; and how wide the
/// page is between its margins. The sentence is inside them and in the middle.
fn the_sentence_for(search: &str, window: (f32, f32), text: f32) -> (Bounds<Pixels>, Pixels) {
    let mut screen = fixture("frame-search-long-phone-w390-h844");
    field_text(&mut screen, LIBRARY_SEARCH, Some(search));
    let Screen::Frame(frame) = &mut screen else {
        panic!("not a page");
    };
    let Page::Search(library) = &mut frame.page else {
        panic!("not the search");
    };
    let empty = Arc::make_mut(library).empty.as_mut();
    empty.expect("nothing matches").body = format!("No app matches “{search}” in this filter.");
    let mut rig = rig(screen, LIBRARY_SEARCH, Form::Phone, window, text);
    // The field begins at the left margin, and the right one is as wide.
    let (margin, sentence) = (rig.frame().left(), rig.bounds("library.empty.body"));
    assert!(margin > px(8.0), "the page has a margin: {margin:?}");
    let right = px(window.0) - margin;
    assert!(
        margin <= sentence.left() + px(0.5) && sentence.right() <= right + px(0.5),
        "{search:?} at {text}: the sentence is at {sentence:?}, the margins are {margin:?}"
    );
    assert!(
        (sentence.center().x - px(window.0 / 2.0)).abs() <= px(1.0),
        "{search:?} at {text}: the sentence is at {sentence:?}, not in the middle"
    );
    (sentence, right - margin)
}

/// How many lines the sentence for `search` takes on a phone held upright. They are enough for all
/// of it: how long it is on one line is seen in a very wide window.
fn lines_of(search: &str, text: f32) -> f32 {
    let (sentence, room) = the_sentence_for(search, PHONE, text);
    let (one_line, _) = the_sentence_for(search, (6000.0, PHONE.1), text);
    let lines = (sentence.size.height / one_line.size.height).round();
    // Less the spaces where a line ends, which nothing is drawn for.
    let needed = ((one_line.size.width - px(16.0)) / room).ceil();
    assert!(
        lines >= needed,
        "{search:?} at {text}: {lines} lines, and {needed} are needed: {sentence:?}, {one_line:?}"
    );
    lines
}

/// The sentence wraps for a search of several words and for one long word without spaces, and all of
/// it is there, at both text sizes. A short one stays on its line.
fn the_sentence_for_a_search_without_matches_wraps() {
    assert!((lines_of("zzyzx", 1.0) - 1.0).abs() < 0.1, "one line");
    for text in [1.0, 1.35] {
        let words = "the quiet harbour beyond the northern lighthouse at low tide";
        assert!(lines_of(words, text) >= 2.0, "at {text}");
        let (word, long) = (lines_of(NAME, text), lines_of(&NAME.repeat(3), text));
        assert!(word >= 2.0 && long > word, "at {text}: {word}, then {long}");
    }
}

/// How wide the app's font draws `text` on one line, `size` points large at the usual text size.
fn natural_width(rig: &mut Rig, text: &'static str, size: f32) -> Pixels {
    let run = gpui::TextRun {
        len: text.len(),
        font: gpui::Font::default(),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    rig.cx
        .update_window(rig.window, |_, window, _| {
            let size = photon::theme::text_len(size);
            let line = window
                .text_system()
                .shape_line(text.into(), size, &[run], None);
            line.width()
        })
        .unwrap()
}

/// The palette's row for a search that nothing matches says "Search page" in full, and then the
/// search as far as there is room, inside the panel: on every form, at both text sizes, for several
/// words and for one long word. A short search is there in full.
fn the_palette_row_for_a_search_without_matches_keeps_its_title() {
    const TITLE: &str = "Search page";
    let windows = [
        (Form::Mac, (1120.0, 760.0)),
        (Form::Desktop, (1120.0, 760.0)),
        (Form::Phone, PHONE),
        (Form::Phone, (PHONE.1, PHONE.0)),
        (Form::Pad, (820.0, 1180.0)),
        (Form::Pad, (1180.0, 820.0)),
        (Form::Tv, (1920.0, 1080.0)),
    ];
    let words = "the quiet harbour beyond the northern lighthouse at low tide";
    let long = NAME.repeat(3);
    for (form, window) in windows {
        for text in [1.0, 1.35] {
            let mut line = None;
            for search in ["zzyzx", words, &long] {
                let case = format!("{form:?} {window:?} at {text}, {search:?}");
                let mut groups = photon::model::library::palette(search, &[], None, &[], 0);
                let asked = groups.remove(0).items.remove(0);
                assert_eq!(asked.label, TITLE);
                let mut screen = fixture("library-palette-none-phone-w390-h844");
                let Screen::Frame(frame) = &mut screen else {
                    panic!("not a page");
                };
                let palette = frame.palette.as_mut().expect("the palette");
                search.clone_into(&mut palette.query);
                palette.groups[0].items[0].meta = asked.meta;

                let mut rig = rig(screen, PALETTE_SEARCH, form, window, text);
                let title = rig.bounds("palette.item.0.title");
                let quote = rig.bounds("palette.item.0.meta");
                let field = rig.frame();
                let needed = natural_width(&mut rig, TITLE, tokens::T_BASE);
                assert!(needed > px(40.0), "{case}: the title is {needed:?} wide");
                assert!(
                    title.size.width + px(0.5) >= needed,
                    "{case}: the title needs {needed:?} and has {title:?}"
                );
                assert!(
                    title.left() >= field.left()
                        && title.right() <= quote.left()
                        && quote.right() <= field.right(),
                    "{case}: {title:?}, then {quote:?}, under the field {field:?}"
                );
                let least = if search == "zzyzx" {
                    natural_width(&mut rig, "for “zzyzx”", tokens::T_SM)
                } else {
                    needed
                };
                assert!(
                    quote.size.width + px(0.5) >= least,
                    "{case}: the search has {quote:?}, less than {least:?}"
                );
                // One line, however long it is: the short search comes first.
                let line = *line.get_or_insert(quote.size.height);
                assert_eq!(quote.size.height, line, "{case}: not one line");
            }
        }
    }
}

fn a_long_device_name_keeps_its_caret_in_sight() {
    a_long_name_stays_in_sight(rename(), RENAME_FIELD, 1.0);
}

fn a_long_device_name_keeps_its_caret_in_sight_at_135_percent() {
    a_long_name_stays_in_sight(rename(), RENAME_FIELD, 1.35);
}

/// The Search page with nothing typed yet.
fn search() -> Screen {
    let mut screen = fixture("frame-search");
    field_text(&mut screen, LIBRARY_SEARCH, Some(""));
    screen
}

fn a_long_search_keeps_its_caret_in_sight() {
    a_long_name_stays_in_sight(search(), LIBRARY_SEARCH, 1.0);
}

fn a_long_search_keeps_its_caret_in_sight_at_135_percent() {
    a_long_name_stays_in_sight(search(), LIBRARY_SEARCH, 1.35);
}

fn a_click_in_a_moved_address_goes_to_its_letter() {
    the_letters_in_sight_take_their_clicks(1.0);
}

fn a_click_in_a_moved_address_goes_to_its_letter_at_135_percent() {
    the_letters_in_sight_take_their_clicks(1.35);
}

const CASES: &[(&str, fn())] = &[
    (
        "a_long_device_name_keeps_its_caret_in_sight",
        a_long_device_name_keeps_its_caret_in_sight,
    ),
    (
        "a_long_device_name_keeps_its_caret_in_sight_at_135_percent",
        a_long_device_name_keeps_its_caret_in_sight_at_135_percent,
    ),
    (
        "a_long_search_keeps_its_caret_in_sight",
        a_long_search_keeps_its_caret_in_sight,
    ),
    (
        "a_long_search_keeps_its_caret_in_sight_at_135_percent",
        a_long_search_keeps_its_caret_in_sight_at_135_percent,
    ),
    (
        "a_click_in_a_moved_address_goes_to_its_letter",
        a_click_in_a_moved_address_goes_to_its_letter,
    ),
    (
        "a_click_in_a_moved_address_goes_to_its_letter_at_135_percent",
        a_click_in_a_moved_address_goes_to_its_letter_at_135_percent,
    ),
    (
        "the_sentence_for_a_search_without_matches_wraps",
        the_sentence_for_a_search_without_matches_wraps,
    ),
    (
        "the_palette_row_for_a_search_without_matches_keeps_its_title",
        the_palette_row_for_a_search_without_matches_keeps_its_title,
    ),
];

/// Every case, three at once and each in a process of its own; or the one named, here.
fn main() {
    let mut args = std::env::args()
        .skip(1)
        .filter(|arg| !arg.starts_with("--"));
    if let Some(name) = args.next() {
        let case = CASES
            .iter()
            .find(|(n, _)| *n == name)
            .expect("unknown case");
        // A window that never settles is a failure, not a wait.
        std::thread::spawn(|| {
            std::thread::sleep(CASE_LIMIT);
            eprintln!("not done after {CASE_LIMIT:?}");
            std::process::exit(124);
        });
        (case.1)();
        return;
    }
    let exe = std::env::current_exe().unwrap();
    let mut failed = 0;
    for together in CASES.chunks(3) {
        let running: Vec<_> = together
            .iter()
            .map(|(name, _)| {
                let case = std::process::Command::new(&exe).arg(name).spawn().unwrap();
                (name, case)
            })
            .collect();
        for (name, mut case) in running {
            let passed = case.wait().unwrap().success();
            println!("test {name} ... {}", if passed { "ok" } else { "FAILED" });
            failed += u32::from(!passed);
        }
    }
    println!("\n{} passed; {failed} failed", CASES.len() as u32 - failed);
    std::process::exit(i32::from(failed > 0));
}
