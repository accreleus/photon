//! The Android backend's own rules, with nothing of Android's in them: what a display is called
//! and what the build may say it decodes. Compiled for Android
//! (`platform::android` uses them) and for any target's tests, so they are tested on a Mac or on
//! Linux too.

use crate::device::{Decoders, Form};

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

    /// Only a seeded fake-engine run claims decoders: without a seed the report may reach a real
    /// server.
    #[test]
    fn decoders_are_claimed_only_by_a_seeded_fake_engine() {
        assert_eq!(decoders(true, true), Decoders::VideoToolbox);
        assert_eq!(decoders(true, false), Decoders::Nothing);
        assert_eq!(decoders(false, true), Decoders::Nothing);
        assert_eq!(decoders(false, false), Decoders::Nothing);
    }
}
