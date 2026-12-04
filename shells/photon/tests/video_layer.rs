//! The video view's per-player layer (`video_host.rs`), on plain `NSView`s (no window needed).
//!
//! A replaced player keeps running its teardown, and its engine holds the address of the layer it
//! was given, so the next player must be given a different layer: `replace_layer` swaps a fresh
//! one into the view and hands back the old one for the caller to keep alive.
//!
//! A plain `main` instead of libtest: AppKit views are main-thread only, and libtest runs tests
//! on other threads.

// A test harness: printing its report is the point.
#![allow(clippy::print_stdout, clippy::print_stderr)]

#[cfg(photon_macos)]
fn main() {
    use gpui::{point, px, size, Bounds};
    use objc2::rc::Retained;
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::NSView;
    use objc2_core_foundation::{CGPoint, CGRect, CGSize};
    use photon::platform::macos::video_host::VideoHost;

    let mtm = MainThreadMarker::new().expect("runs on the main thread");
    let frame = CGRect {
        origin: CGPoint { x: 0.0, y: 0.0 },
        size: CGSize {
            width: 800.0,
            height: 600.0,
        },
    };
    let container = NSView::initWithFrame(NSView::alloc(mtm), frame);
    let gpui_view = NSView::initWithFrame(NSView::alloc(mtm), frame);
    container.addSubview(&gpui_view);
    let mut host = VideoHost::in_container(&container, gpui_view, mtm);
    let region = Bounds {
        origin: point(px(10.0), px(20.0)),
        size: size(px(640.0), px(360.0)),
    };

    let first = host.layer_ptr();
    assert_eq!(host.hosted_layer_ptr(), Some(first));
    assert!(
        host.place(region, 2.0).is_some(),
        "the first layout reports a size"
    );
    assert!(
        host.place(region, 2.0).is_none(),
        "an unchanged layout does not"
    );

    // A new region (a resize, full screen): the view does not move at the layout, and no new size
    // is answered yet; the frame's present applies the view's frame with the stage's geometry, and
    // only the layout after it answers the new size (view, stage, then the drawable, in order).
    let wider = Bounds {
        origin: point(px(0.0), px(0.0)),
        size: size(px(800.0), px(450.0)),
    };
    let calls = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = std::rc::Rc::clone(&calls);
    photon::platform::macos::video_host::on_resized(Box::new(move || seen.set(seen.get() + 1)));
    assert!(
        host.place(wider, 2.0).is_none(),
        "the size waits for the present that moves the view"
    );
    assert!(
        host.fit_picture(wider, wider),
        "the frame's layout stages the picture"
    );
    let serial = photon::platform::macos::video_host::pending_serial().expect("a staged picture");
    photon::platform::macos::video_host::apply_staged_picture(serial);
    assert_eq!(calls.get(), 1, "the present asks for a layout");
    let resized = host
        .place(wider, 2.0)
        .expect("the layout after the present answers the new size");
    assert_eq!((resized.width, resized.height), (1600, 900));
    assert!(host.place(wider, 2.0).is_none(), "once");
    let applied = host.applied_box().expect("the stage's box");
    assert_eq!(
        (
            f32::from(applied.size.width),
            f32::from(applied.size.height)
        ),
        (800.0, 450.0),
        "the stage holds the whole new region"
    );

    // The player the first layer was given is replaced.
    let old = host.replace_layer();
    assert_eq!(
        Retained::as_ptr(&old) as usize as u64,
        first,
        "the old layer is handed back, alive, for the caller to keep until that player is gone"
    );
    let second = host.layer_ptr();
    assert_ne!(
        second, first,
        "the next player is never given the old player's layer"
    );
    assert_eq!(
        host.hosted_layer_ptr(),
        Some(second),
        "the view shows the new layer, so the old engine presents only off screen"
    );
    let size = host
        .place(wider, 2.0)
        .expect("the same region reports a size again, so the next player is attached");
    assert_eq!((size.width, size.height), (1600, 900));

    eprintln!("video_layer: ok");
}

#[cfg(not(photon_macos))]
fn main() {}
