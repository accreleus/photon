//! The Android backend's own rules, with nothing of Android's in them: what a display is called
//! and what the build may say it decodes. Compiled for Android
//! (`platform::android` uses them) and for any target's tests, so they are tested on a Mac or on
//! Linux too.

use crate::device::{Decoders, Form};
use crate::screens::Screen;

/// The smallest width, in density-independent pixels, Android itself calls a tablet (the `sw600dp`
/// resource qualifier).
const TABLET_SMALLEST_WIDTH_DP: f32 = 600.0;

/// What the screens call a device whose display is `width` by `height` density-independent pixels,
/// whichever way it is held: a tablet from `sw600dp` up, else a phone. An unknown size (zero) is a
/// phone.
pub fn form_for(width: f32, height: f32) -> Form {
    if width.min(height) >= TABLET_SMALLEST_WIDTH_DP {
        Form::Pad
    } else {
        Form::Phone
    }
}

/// Whether GPUI's window lets what is behind it show: only while a screen has a video region, which
/// it leaves unpainted (`screens::session`; a failed session is a card over the whole screen).
/// Everywhere else the window is opaque, so a frame with nothing in it is skipped rather than
/// flashed, and text may be antialiased by subpixels.
pub fn shows_video(screen: &Screen) -> bool {
    matches!(screen, Screen::Session(session) if session.failure.is_none())
}

/// The activity's launch intent, as far as [`reads_test_hooks`] looks at it.
#[derive(Debug, Clone, Default)]
pub struct LaunchIntent {
    pub action: Option<String>,
    /// It has `CATEGORY_BROWSABLE`.
    pub browsable: bool,
    /// It has a data URI.
    pub data: bool,
    pub flags: i32,
}

/// `Intent.ACTION_MAIN`.
const ACTION_MAIN: &str = "android.intent.action.MAIN";
/// `Intent.FLAG_ACTIVITY_LAUNCHED_FROM_HISTORY`: Android started a finished task again from the recent
/// apps, with the intent it was first started with.
const LAUNCHED_FROM_HISTORY: i32 = 0x0010_0000;

/// Whether the extras of `intent` are read as debug test hooks (`photon.seed` and the like): those of
/// a start like the launcher's or the build script's (`am start`), not of a link, nor of a finished
/// task that Android starts again from the recent apps. (One whose process alone went is made again
/// with its first intent, unmarked, and is read as that one was.) It is no protection: any app on the
/// device can start a debug build with them, and debug builds are not for distribution.
pub fn reads_test_hooks(intent: &LaunchIntent) -> bool {
    intent.action.as_deref() == Some(ACTION_MAIN)
        && !intent.browsable
        && !intent.data
        && intent.flags & LAUNCHED_FROM_HISTORY == 0
}

/// What this build may say it decodes: nothing, since no media engine is linked on Android yet,
/// except in a seeded run of a `fake_engine` build. There the report only reaches the canned
/// control plane, and the claim (VideoToolbox's, as on iOS) is what makes core offer a Launch for
/// the fake engine to play. A fake-engine build without a seed may be signed in to a real server,
/// which must not plan a stream from it.
pub fn decoders(fake_engine: bool, seeded: bool) -> Decoders {
    if fake_engine && seeded {
        Decoders::VideoToolbox
    } else {
        Decoders::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tablet_starts_at_600_dp_whichever_way_it_is_held() {
        assert_eq!(form_for(411.0, 914.0), Form::Phone);
        assert_eq!(form_for(914.0, 411.0), Form::Phone, "a phone on its side");
        assert_eq!(form_for(599.0, 960.0), Form::Phone);
        assert_eq!(form_for(600.0, 960.0), Form::Pad);
        assert_eq!(form_for(1280.0, 800.0), Form::Pad, "a tablet on its side");
        assert_eq!(form_for(0.0, 0.0), Form::Phone, "nothing known yet");
    }

    #[test]
    fn test_hooks_are_not_read_from_a_link_or_the_recent_apps() {
        // What `am start -a android.intent.action.MAIN` sends, with FLAG_ACTIVITY_NEW_TASK. Without
        // `-a` there is no action, and the hooks are not read.
        let script = LaunchIntent {
            action: Some(ACTION_MAIN.to_owned()),
            flags: 0x1000_0000,
            ..LaunchIntent::default()
        };
        assert!(reads_test_hooks(&script));
        for (what, intent) in [
            ("no action", LaunchIntent::default()),
            (
                "a link",
                LaunchIntent {
                    action: Some("android.intent.action.VIEW".to_owned()),
                    ..script.clone()
                },
            ),
            (
                "a page's",
                LaunchIntent {
                    browsable: true,
                    ..script.clone()
                },
            ),
            (
                "with data",
                LaunchIntent {
                    data: true,
                    ..script.clone()
                },
            ),
            (
                "from the recent apps",
                LaunchIntent {
                    flags: script.flags | LAUNCHED_FROM_HISTORY,
                    ..script.clone()
                },
            ),
        ] {
            assert!(!reads_test_hooks(&intent), "{what}");
        }
    }

    /// Only a seeded fake-engine run claims decoders: without a seed the report may reach a real
    /// server.
    #[test]
    fn decoders_are_claimed_only_by_a_seeded_fake_engine() {
        assert_eq!(decoders(true, true), Decoders::VideoToolbox);
        assert_eq!(decoders(true, false), Decoders::Nothing);
        assert_eq!(decoders(false, true), Decoders::Nothing);
        assert_eq!(decoders(false, false), Decoders::Nothing);
    }

    /// Over every screen the app draws: see-through while there is a video region, and only then.
    #[test]
    fn the_window_is_see_through_only_over_a_video_region() {
        let (mut video, mut card, mut browse) = (0, 0, 0);
        for fixture in crate::fixtures::all() {
            let (counted, expected) = match &fixture.screen {
                Screen::Session(session) if session.failure.is_some() => (&mut card, false),
                Screen::Session(_) => (&mut video, true),
                _ => (&mut browse, false),
            };
            *counted += 1;
            assert_eq!(shows_video(&fixture.screen), expected, "{}", fixture.name);
        }
        assert!(
            video > 0 && card > 0 && browse > 0,
            "{video} {card} {browse}"
        );
    }
}
