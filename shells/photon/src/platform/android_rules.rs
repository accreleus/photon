//! The Android backend's own rules, with nothing of Android's in them: what a display is called
//! and laid out as, what the person's settings mean, how the system's bars look, and what the
//! build may say it decodes. Compiled for Android
//! (`platform::android` uses them) and for any target's tests, so they are tested on a Mac or on
//! Linux too.

use crate::design::{Appearance, Contrast};
use crate::device::{Decoders, Form};
use crate::screens::Screen;
use crate::theme::Layout;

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

/// How a frame of `form` is laid out in a window `width` by `height` points, as on iOS: a tablet at
/// the pad form's scale, a phone with every token at its own size.
pub fn layout_for(form: Form, width: f32, height: f32) -> Layout {
    if form == Form::Pad {
        Layout::of(form, width, height)
    } else {
        Layout::DESKTOP
    }
}

/// The person's settings the screens follow.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Accessibility {
    pub reduce_motion: bool,
    pub contrast: Contrast,
    /// The text size against the system's default.
    pub text_scale: f32,
}

impl Default for Accessibility {
    fn default() -> Self {
        Accessibility {
            reduce_motion: false,
            contrast: Contrast::default(),
            text_scale: 1.0,
        }
    }
}

impl Accessibility {
    /// From what Android says: `Configuration.fontScale`, the animators' duration scale (0 with
    /// "Remove animations" on; a slower or faster scale is not less motion) and "High contrast
    /// text". Android has no setting for less transparency. How far text grows is the screens' to
    /// limit (`design::TextSize::scale`).
    pub fn read(font_scale: f32, animator_scale: f32, high_contrast_text: bool) -> Self {
        Accessibility {
            reduce_motion: animator_scale == 0.0,
            contrast: Contrast {
                increase: high_contrast_text,
                reduce_transparency: false,
            },
            text_scale: if font_scale.is_finite() && font_scale > 0.0 {
                font_scale
            } else {
                1.0
            },
        }
    }
}

/// How the system's bars look over a frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemBars {
    /// Dark icons, which a light screen needs.
    pub dark_icons: bool,
    pub hidden: bool,
}

/// The bars over `screen`, drawn in `appearance` (`theme::sync`'s, so the person's own choice of
/// theme counts and not only the system's). A session has the whole display, from its loader to
/// its failure card, as on iOS (`photon_mobile_session_on_screen`).
pub fn system_bars(screen: &Screen, appearance: Appearance) -> SystemBars {
    SystemBars {
        dark_icons: appearance == Appearance::Light,
        hidden: screen.is_session(),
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

/// What a build may say it decodes without core's media engine, whose report is of what it proved:
/// nothing, except in a seeded run of a `fake_engine` build. There the report only reaches the canned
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

    /// Displays as Android reports them, in density-independent pixels: the form is the same both
    /// ways up, and so is the layout it is drawn in.
    #[test]
    fn a_display_has_one_form_and_one_layout_both_ways_up() {
        for (what, width, height, form) in [
            ("a phone", 411.0, 914.0, Form::Phone),
            ("a small phone", 320.0, 569.0, Form::Phone),
            ("a foldable, folded", 360.0, 841.0, Form::Phone),
            ("a foldable, open", 673.0, 841.0, Form::Pad),
            ("a small tablet", 600.0, 960.0, Form::Pad),
            ("a tablet", 800.0, 1280.0, Form::Pad),
        ] {
            assert_eq!(form_for(width, height), form, "{what}");
            assert_eq!(form_for(height, width), form, "{what}, on its side");
            let upright = layout_for(form, width, height);
            assert_eq!(upright, layout_for(form, height, width), "{what}");
            assert_eq!(upright.scale > 1.0, form == Form::Pad, "{what}");
            assert!(!upright.tv, "{what}");
        }
    }

    #[test]
    fn the_settings_mean_what_they_do_on_ios() {
        assert_eq!(
            Accessibility::read(1.0, 1.0, false),
            Accessibility::default()
        );
        let all = Accessibility::read(1.3, 0.0, true);
        assert!(all.reduce_motion && all.contrast.increase && !all.contrast.reduce_transparency);
        assert_eq!(all.text_scale, 1.3);
        for slower in [0.5, 10.0] {
            assert!(!Accessibility::read(1.0, slower, false).reduce_motion);
        }
    }

    /// A scale that is none leaves the text as it is; one below or above the screens' range is
    /// theirs to limit.
    #[test]
    fn the_font_scale_is_followed_within_the_screens_range() {
        let drawn = |font_scale: f32| {
            let system = Accessibility::read(font_scale, 1.0, false).text_scale;
            crate::design::TextSize::System.scale(system)
        };
        for none in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert_eq!(drawn(none), 1.0, "{none}");
        }
        assert_eq!(drawn(0.85), 1.0, "Android's smallest");
        assert_eq!(drawn(1.15), 1.15);
        assert_eq!(drawn(2.0), crate::design::tokens::TEXT_SCALE_LARGEST);
    }

    /// Over every screen the app draws: a session hides the bars, and nothing else does.
    #[test]
    fn the_bars_are_hidden_in_a_session_and_readable_elsewhere() {
        let mut sessions = 0;
        for fixture in crate::fixtures::all() {
            for appearance in [Appearance::Dark, Appearance::Light] {
                let bars = system_bars(&fixture.screen, appearance);
                let session = matches!(fixture.screen, Screen::Session(_));
                sessions += usize::from(session);
                assert_eq!(bars.hidden, session, "{}", fixture.name);
                assert_eq!(bars.dark_icons, appearance == Appearance::Light);
            }
        }
        assert!(sessions > 0);
    }

    /// The launch screen is the first frame's canvas in the theme Photon starts with, so that nothing
    /// flashes between them (`android/icon/generate.py` wrote the file from the design tokens).
    #[test]
    fn the_launch_screen_is_the_canvas_of_the_first_frame() {
        use crate::design::{tokens, ThemeChoice};
        for system in [Appearance::Light, Appearance::Dark] {
            assert_eq!(ThemeChoice::default().resolve(system), Appearance::Dark);
        }
        let file = include_str!("../../android/gradle/app/src/main/res/values/colors.xml");
        let canvas = tokens::SURF_CANVAS >> 8;
        let colour = format!("<color name=\"launch_background\">#{canvas:06X}</color>");
        assert!(file.contains(&colour), "{colour}: {file}");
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
