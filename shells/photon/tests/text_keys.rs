//! A key that types goes to macOS first while a text field takes text, so the system's own text
//! input decides what it types: a letter that is held opens the accent menu instead of repeating
//! (`third_party/gpui_macos/PHOTON.md`, delta 8). It is typed in the field that has the focus
//! now, also when no frame was drawn since the focus moved: whoever types Tab and the next
//! letter at once. With no such field the app's handlers get it.
//!
//! A real window that is never shown, and the key events handed to its view as AppKit does it: no
//! key goes through the system, so nothing in front can take one. The accent menu itself needs a
//! window in front and is checked by hand. The keyboard's input source has to be a plain layout.
//!
//! A plain `main` instead of libtest: AppKit is main-thread only. It ends by itself after 20 s.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]

#[cfg(photon_macos)]
fn main() {
    macos::main();
}

#[cfg(not(photon_macos))]
fn main() {}

#[cfg(photon_macos)]
mod macos {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    use gpui::{
        div, px, size, App, AppContext as _, Application, Bounds, Context, FocusHandle,
        InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, Styled, Window,
        WindowBounds, WindowOptions,
    };
    use objc2::rc::Retained;
    use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSView};
    use objc2_foundation::{NSPoint, NSString};
    use photon::screens::kit;
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    /// What the app's own handlers saw, and what the field holds.
    #[derive(Default)]
    struct Seen {
        keys: Vec<String>,
        text: String,
        other: String,
    }

    struct Form {
        seen: Rc<RefCell<Seen>>,
        field: FocusHandle,
        other: FocusHandle,
        page: FocusHandle,
    }

    impl Render for Form {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let [keys, text, other] = [(); 3].map(|()| Rc::clone(&self.seen));
            let (value, other_value) = {
                let seen = self.seen.borrow();
                (seen.text.clone(), seen.other.clone())
            };
            let field = kit::field(
                "field",
                value,
                "",
                Rc::new(move |new, _, _| text.borrow_mut().text = new.to_owned()),
            )
            .focus_handle(self.field.clone());
            let other = kit::field(
                "other",
                other_value,
                "",
                Rc::new(move |new, _, _| other.borrow_mut().other = new.to_owned()),
            )
            .password(true)
            .focus_handle(self.other.clone());
            div()
                .size_full()
                .track_focus(&self.page)
                .capture_key_down(move |event: &KeyDownEvent, _, _| {
                    keys.borrow_mut().keys.push(event.keystroke.key.clone());
                })
                .child(field.build(cx))
                .child(other.build(cx))
        }
    }

    /// AppKit's view of `window`.
    fn view_of(window: &Window) -> Retained<NSView> {
        let handle = HasWindowHandle::window_handle(window).expect("a window handle");
        let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
            panic!("not an AppKit window");
        };
        // SAFETY: gpui's live view, on the main thread.
        unsafe { Retained::retain(appkit.ns_view.as_ptr().cast::<NSView>()) }.expect("a view")
    }

    /// A key press as AppKit gives it to the view that has the keys.
    fn press(view: &NSView, code: u16, types: &str, held: bool) {
        let types = NSString::from_str(types);
        let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            NSPoint::new(0.0, 0.0),
            NSEventModifierFlags::empty(),
            0.0,
            view.window().map_or(0, |window| window.windowNumber()),
            None,
            &types,
            &types,
            held,
            code,
        )
        .expect("a key event");
        view.keyDown(&event);
    }

    fn open(seen: &Rc<RefCell<Seen>>, cx: &mut App) -> gpui::WindowHandle<Form> {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: gpui::point(px(0.0), px(0.0)),
                size: size(px(400.0), px(200.0)),
            })),
            show: false,
            focus: false,
            ..Default::default()
        };
        let seen = Rc::clone(seen);
        cx.open_window(options, |window, cx| {
            let [field, other, page] = [(); 3].map(|()| cx.focus_handle());
            window.focus(&field, cx);
            cx.new(|_| Form {
                seen,
                field,
                other,
                page,
            })
        })
        .expect("a window")
    }

    /// Ends the test when `is` is not `want`.
    fn check<T: PartialEq + std::fmt::Debug>(is: T, want: T, what: &str) {
        if is != want {
            eprintln!("text_keys: {what}: {is:?}, not {want:?}");
            std::process::exit(1);
        }
    }

    pub fn main() {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(20));
            eprintln!("text_keys: not done after 20 s");
            std::process::exit(1);
        });
        // A panic inside AppKit's loop would be a crash, with macOS's notice on the screen.
        std::panic::set_hook(Box::new(|panic| {
            eprintln!("text_keys: {panic}");
            std::process::exit(1);
        }));
        gpui_macos::set_secure_text_input_source(gpui_ui_kit::secure_text_input);
        let platform = Rc::new(gpui_macos::MacPlatform::new(false));
        Application::with_platform(platform).run(|cx| {
            let seen = Rc::new(RefCell::new(Seen::default()));
            let window = open(&seen, cx);
            cx.spawn(async move |cx| {
                let draw = |cx: &mut gpui::AsyncApp| {
                    cx.update_window(window.into(), |_, window, cx| {
                        window.refresh();
                        window.draw(cx).clear(cx);
                        view_of(window)
                    })
                    .expect("the window")
                };
                // The view's key handler enters gpui itself, so no key is pressed in an update.
                let view = draw(cx);
                press(&view, 0, "a", false);
                press(&view, 11, "b", false);
                press(&view, 49, " ", false);
                let none = Vec::<String>::new();
                check(
                    seen.borrow().keys.clone(),
                    none,
                    "keys the app saw before macOS",
                );
                check(
                    seen.borrow().text.clone(),
                    "ab ".into(),
                    "text, each letter once",
                );

                window
                    .update(cx, |form, window, cx| {
                        let other = form.other.clone();
                        window.focus(&other, cx);
                    })
                    .expect("the window");
                // No frame between the two.
                press(&view, 8, "c", false);
                check(
                    seen.borrow().text.clone(),
                    "ab ".into(),
                    "text in the field that was left",
                );
                check(
                    seen.borrow().other.clone(),
                    "c".into(),
                    "text in the field with the focus",
                );
                *seen.borrow_mut() = Seen::default();

                window
                    .update(cx, |form, window, cx| {
                        let page = form.page.clone();
                        window.focus(&page, cx);
                    })
                    .expect("the window");
                press(&view, 0, "a", false);
                press(&view, 0, "a", true);
                let both = vec!["a".to_owned(), "a".to_owned()];
                check(
                    seen.borrow().keys.clone(),
                    both,
                    "keys the app got with no field",
                );
                check(
                    seen.borrow().text.clone(),
                    String::new(),
                    "text with no field",
                );
                println!("text_keys: 3 cases passed");
                std::process::exit(0);
            })
            .detach();
        });
    }
}
