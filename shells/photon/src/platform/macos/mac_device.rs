//! What this Mac is, for the capability report (`photon::device::DeviceFacts`).

use crate::device::DeviceFacts;
use objc2::MainThreadMarker;
use objc2_app_kit::NSScreen;
use objc2_foundation::NSProcessInfo;
use quasar_client_core::capability::{DisplayInfo, OsInfo};

/// The implementation id this shell reports (`native-client.md`: best-effort).
const CLIENT_NAME: &str = "photon-gpui-macos";

/// Read the OS version and the main display. Main thread only (`NSScreen`).
pub fn read(mtm: MainThreadMarker) -> DeviceFacts {
    let version = NSProcessInfo::processInfo().operatingSystemVersion();
    DeviceFacts {
        client_name: CLIENT_NAME.to_owned(),
        os: OsInfo {
            name: "macOS".into(),
            version: format!(
                "{}.{}.{}",
                version.majorVersion, version.minorVersion, version.patchVersion
            ),
            // `uname -m` spelling, as the macOS shell reports it.
            arch: match std::env::consts::ARCH {
                "aarch64" => "arm64".into(),
                other => other.into(),
            },
        },
        display: main_display(mtm),
    }
}

/// The main display's pixel size, scale and maximum refresh rate.
fn main_display(mtm: MainThreadMarker) -> Option<DisplayInfo> {
    let screen = NSScreen::mainScreen(mtm)?;
    let scale = screen.backingScaleFactor();
    let frame = screen.frame();
    let refresh = screen.maximumFramesPerSecond();
    Some(DisplayInfo {
        width: (frame.size.width * scale).round().max(0.0) as u32,
        height: (frame.size.height * scale).round().max(0.0) as u32,
        device_pixel_ratio: scale,
        refresh_hz: (refresh > 0).then_some(refresh as f64),
        hdr: None,
        vrr: None,
    })
}

/// Increase Contrast and Reduce Transparency (System Settings > Accessibility > Display): the
/// beam drops its bloom and thickens, glass turns opaque, hairlines step up
/// (`theme::HighContrast`, `design::paint`).
pub fn high_contrast() -> crate::design::Contrast {
    let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
    crate::design::Contrast {
        increase: workspace.accessibilityDisplayShouldIncreaseContrast(),
        reduce_transparency: workspace.accessibilityDisplayShouldReduceTransparency(),
    }
}

/// Whether the person asked macOS to reduce motion (System Settings > Accessibility > Display).
/// gpui's animations follow `App::reduce_motion`, which nothing on this platform sets for it.
pub fn reduce_motion() -> bool {
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// The window's frame in points from the top-left of the display it is on (`x`, `y`, `width`,
/// `height`): what `model::window::SavedWindow` keeps. `None` while it is on no screen.
pub fn window_frame(view: &objc2_app_kit::NSView) -> Option<(f32, f32, f32, f32)> {
    let window = view.window()?;
    let screen = window.screen()?.frame();
    let frame = window.frame();
    let top = screen.origin.y + screen.size.height;
    Some((
        (frame.origin.x - screen.origin.x) as f32,
        (top - (frame.origin.y + frame.size.height)) as f32,
        frame.size.width as f32,
        frame.size.height as f32,
    ))
}

/// Put the window at `x`, `y` (points from the top-left of the display it is on), `width` by
/// `height`: the restored frame at launch (`model::window::restore`). The window opens on the
/// saved display (`WindowOptions::display_id`); this sets its exact frame there.
pub fn place_window(view: &objc2_app_kit::NSView, x: f32, y: f32, width: f32, height: f32) {
    let Some(window) = view.window() else {
        return;
    };
    let Some(screen) = window.screen() else {
        return;
    };
    let screen = screen.frame();
    let top = screen.origin.y + screen.size.height;
    let frame = objc2_foundation::NSRect::new(
        objc2_foundation::NSPoint::new(
            screen.origin.x + f64::from(x),
            top - f64::from(y) - f64::from(height),
        ),
        objc2_foundation::NSSize::new(f64::from(width), f64::from(height)),
    );
    window.setFrame_display(frame, true);
}

/// The refresh rate of the display the window is on (Hz), for the log and the driver.
pub fn window_refresh_hz(view: &objc2_app_kit::NSView) -> Option<isize> {
    view.window()?
        .screen()
        .map(|screen| screen.maximumFramesPerSecond())
        .filter(|fps| *fps > 0)
}

/// Post one `NSEventTypeSystemDefined` event (a mouse button's aux report: subtype 7, no buttons
/// changed) at the end of the app's queue, so it reaches `-[NSApplication sendEvent:]` as the
/// system's own do. The pilot's `system_event` (automation builds): a minimised window leaves the
/// app with no key window, and gpui's `sendEvent:` override once dereferenced that nil for
/// exactly this event type (OF2-M). Harmless otherwise: AppKit routes it and Photon reads none.
#[cfg(feature = "automation")]
pub fn post_system_defined_event() -> Result<(), String> {
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSPoint;
    const NS_EVENT_TYPE_SYSTEM_DEFINED: usize = 14;
    const NX_SUBTYPE_AUX_MOUSE_BUTTONS: i16 = 7;
    let event_class = AnyClass::get(c"NSEvent").ok_or("no NSEvent class")?;
    let app_class = AnyClass::get(c"NSApplication").ok_or("no NSApplication class")?;
    let context: Option<&AnyObject> = None;
    // SAFETY: main thread (the pilot's turn); `otherEventWithType:…` and `postEvent:atStart:`
    // take exactly these argument types (NSEventType and NSEventModifierFlags are NSUInteger;
    // the context may be nil).
    unsafe {
        let event: Option<Retained<AnyObject>> = msg_send![
            event_class,
            otherEventWithType: NS_EVENT_TYPE_SYSTEM_DEFINED,
            location: NSPoint::new(0.0, 0.0),
            modifierFlags: 0usize,
            timestamp: 0.0f64,
            windowNumber: 0isize,
            context: context,
            subtype: NX_SUBTYPE_AUX_MOUSE_BUTTONS,
            data1: 0isize,
            data2: -1isize
        ];
        let event = event.ok_or("NSEvent made no system-defined event")?;
        let app: Option<Retained<AnyObject>> = msg_send![app_class, sharedApplication];
        let app = app.ok_or("no NSApplication")?;
        let _: () = msg_send![&*app, postEvent: &*event, atStart: false];
    }
    Ok(())
}

/// The window's Dock tile clicked (the pilot's `deminiaturize`): the window back from the Dock.
#[cfg(feature = "automation")]
pub fn deminiaturize(view: &objc2_app_kit::NSView) -> Result<(), String> {
    let window = view.window().ok_or("the view has no window")?;
    // Nil sender: the Dock's own call has none to report.
    window.deminiaturize(None);
    Ok(())
}

/// macOS's text size, where it says one: the body text style's point size (`NSFont`'s
/// `preferredFontForTextStyle:`) against its 13 pt default (`theme::system_text_scale`).
pub fn system_text_scale() -> f32 {
    static SCALE: std::sync::OnceLock<f32> = std::sync::OnceLock::new();
    *SCALE.get_or_init(|| {
        use objc2_app_kit::{NSFont, NSFontTextStyleBody};
        let options = objc2_foundation::NSDictionary::new();
        // SAFETY: a class method taking a static text style and an empty options dictionary.
        let font =
            unsafe { NSFont::preferredFontForTextStyle_options(NSFontTextStyleBody, &options) };
        crate::design::system_text_scale(font.pointSize() as f32)
    })
}
