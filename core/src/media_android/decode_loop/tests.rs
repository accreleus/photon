use super::super::access_unit::UnitCodec;
use super::*;
use crate::test_rng::Rng;

fn ms(ms: u64) -> Duration {
    Duration::from_millis(ms)
}

/// A format of its own for each `width`; `pps` changes nothing a codec is configured for.
fn format(width: u32, pps: u8) -> StreamFormat {
    let unit = [
        &[0, 0, 1, 0x67, 0x64, 0, 0x28][..],
        &[0, 0, 1, 0x68, pps],
        &[0, 0, 1, 0x65, 0x88],
    ]
    .concat();
    StreamFormat::at_sync_point(UnitCodec::H264, (width, 1080), &unit).expect("a sync point")
}

const SURFACE: SurfaceId = SurfaceId {
    target: 7,
    generation: 1,
};

/// A decoder that checks what no decoder survives: each unit follows on from the one before it, or
/// is a sync point of the format it was configured for.
#[derive(Debug)]
struct Script {
    width: u32,
    free: usize,
    broken: bool,
    /// Buffers that come free right after the next refusal.
    late: usize,
    fed: Vec<u64>,
}

impl CodecInput for Script {
    type Error = &'static str;

    fn queue(&mut self, unit: &[u8], pts_us: i64, key: bool) -> Result<bool, Self::Error> {
        if self.broken {
            return Err("error -10000");
        }
        if self.free == 0 {
            self.free = std::mem::take(&mut self.late);
            return Ok(false);
        }
        let number = u64::from_le_bytes(unit[..8].try_into().unwrap());
        let width = u32::from_le_bytes(unit[8..12].try_into().unwrap());
        assert_eq!(pts_us, number as i64);
        assert_eq!(width, self.width, "a unit of another format");
        if !key {
            assert_eq!(self.fed.last().map(|last| last + 1), Some(number));
        }
        self.free -= 1;
        self.fed.push(number);
        Ok(true)
    }
}

/// The adapter, in short: a loop, the time, what the thread sees, and the codec.
struct Rig {
    video: DecodeLoop,
    now: Instant,
    facts: Facts,
    codec: Option<Script>,
    /// Free input buffers of the next codec opened.
    free: usize,
    number: u64,
    width: u32,
}

impl Rig {
    /// On a surface, nothing arrived yet.
    fn new() -> Self {
        let mut rig = Rig {
            video: LeftBehind::default().start(SURFACE.target).unwrap(),
            now: Instant::now(),
            facts: Facts {
                surface: Some(SURFACE),
                visible: true,
            },
            codec: None,
            free: 100,
            number: 0,
            width: 1920,
        };
        assert_eq!(rig.step(), WAIT);
        rig
    }

    /// Decoding, one key unit fed.
    fn playing() -> Self {
        let mut rig = Rig::new();
        assert_eq!(rig.key(), Fed::Held);
        rig.open();
        assert_eq!(rig.pump(), 1);
        rig
    }

    fn after(&mut self, millis: u64) -> &mut Self {
        self.now += ms(millis);
        self
    }

    fn unit(&mut self, start: Option<StreamFormat>) -> Fed {
        self.number += 1;
        let data = [
            &self.number.to_le_bytes()[..],
            &self.width.to_le_bytes()[..],
        ]
        .concat();
        let unit = Unit {
            data: &data,
            pts_us: self.number as i64,
            start,
        };
        self.video.offer(self.codec.as_mut(), unit, self.now)
    }

    fn delta(&mut self) -> Fed {
        self.unit(None)
    }

    fn key(&mut self) -> Fed {
        self.unit(Some(format(self.width, 1)))
    }

    fn step(&mut self) -> Action {
        self.video.step(self.facts, self.now)
    }

    fn pump(&mut self) -> usize {
        self.video.pump(self.codec.as_mut().expect("a codec"))
    }

    fn opening(&mut self) {
        let action = self.step();
        let Action::Open { on, format } = action else {
            panic!("{action:?}");
        };
        assert_eq!(Some(on), self.facts.surface);
        assert_eq!(format.width, self.width);
    }

    fn opened(&mut self) {
        self.codec = Some(Script {
            width: self.width,
            free: self.free,
            broken: false,
            late: 0,
            fed: Vec::new(),
        });
        self.video.opened(Ok(()), self.now);
    }

    fn open(&mut self) {
        self.opening();
        self.opened();
    }

    fn close(&mut self, why: Why) {
        assert_eq!(self.step(), Action::Close(why));
        self.codec = None;
        self.video.closed();
    }

    fn lose_surface(&mut self) {
        self.facts.surface = None;
    }

    /// The target's next surface.
    fn new_surface(&mut self, generation: u64) {
        self.facts.surface = Some(SurfaceId {
            generation,
            ..SURFACE
        });
    }

    fn frame(&mut self) -> Show {
        let frame = Output::Frame {
            index: 3,
            pts_us: 9,
        };
        self.video.output(frame, self.now)
    }

    fn fed(&self) -> &[u64] {
        &self.codec.as_ref().expect("a codec").fed
    }
}

const WAIT: Action = Action::Wait {
    ask_keyframe: false,
};
const WAIT_ASK: Action = Action::Wait { ask_keyframe: true };
const DROP: Fed = Fed::Dropped {
    ask_keyframe: false,
};
const DROP_ASK: Fed = Fed::Dropped { ask_keyframe: true };
const STUCK_CLOSING: Outcome = Outcome::CodecStuck {
    on: SURFACE,
    opening: false,
};
const STUCK_OPENING: Outcome = Outcome::CodecStuck {
    on: SURFACE,
    opening: true,
};

// --- units ---------------------------------------------------------------------------------------

#[test]
fn a_session_starts_with_its_first_keyframe_and_asks_for_none() {
    let mut rig = Rig::new();
    assert_eq!(rig.video.phase(), Phase::AwaitingKey);
    assert_eq!(rig.step(), WAIT, "nothing to open a codec for");
    assert_eq!(rig.key(), Fed::Held);
    assert_eq!(rig.video.phase(), Phase::Decoding);
    rig.opening();
    assert_eq!(rig.delta(), Fed::Held);
    rig.opened();
    assert_eq!(rig.step(), WAIT);
    assert_eq!(rig.pump(), 2);
    assert_eq!(rig.delta(), Fed::Queued);
    assert_eq!(rig.fed(), [1, 2, 3]);
}

#[test]
fn a_stream_joined_between_keyframes_asks_for_one() {
    let mut rig = Rig::new();
    assert_eq!(rig.delta(), DROP_ASK);
    assert_eq!(rig.step(), WAIT, "no format to open a codec with");
    rig.after(499);
    assert_eq!(rig.delta(), DROP);
    rig.after(1);
    assert_eq!(rig.delta(), DROP_ASK);
    assert_eq!(rig.key(), Fed::Held);
    rig.open();
    assert_eq!(rig.pump(), 1);
    assert_eq!(rig.video.dropped().awaiting_key, 3);
}

#[test]
fn units_without_a_surface_are_dropped_and_counted_and_nobody_is_asked() {
    let mut rig = Rig::new();
    rig.lose_surface();
    assert_eq!(rig.step(), WAIT);
    assert_eq!(rig.video.phase(), Phase::Parked);
    assert_eq!(rig.delta(), DROP);
    assert_eq!(rig.key(), DROP);
    assert_eq!(rig.after(1_000).delta(), DROP);
    assert_eq!(rig.step(), WAIT);
    let parked = Dropped {
        parked: 3,
        ..Dropped::default()
    };
    assert_eq!(rig.video.dropped(), parked);
}

#[test]
fn units_wait_in_order_for_a_free_input_buffer() {
    let mut rig = Rig::playing();
    rig.codec.as_mut().unwrap().free = 0;
    assert_eq!(rig.delta(), Fed::Held);
    assert_eq!(rig.delta(), Fed::Held);
    assert_eq!(rig.pump(), 0);
    rig.codec.as_mut().unwrap().free = 1;
    assert_eq!(rig.pump(), 1);
    assert_eq!(rig.fed(), [1, 2]);
    rig.codec.as_mut().unwrap().free = 1;
    assert_eq!(rig.delta(), Fed::Held, "behind the one held before it");
    assert_eq!(rig.fed(), [1, 2, 3]);
    // A buffer that comes free between two calls is for the oldest too.
    rig.codec.as_mut().unwrap().late = 1;
    assert_eq!(rig.delta(), Fed::Held);
    assert_eq!(rig.fed(), [1, 2, 3]);
    rig.codec.as_mut().unwrap().free = 9;
    assert_eq!(rig.delta(), Fed::Queued);
    assert_eq!(rig.fed(), [1, 2, 3, 4, 5, 6]);
}

#[test]
fn a_hold_that_overflows_is_given_up_for_a_keyframe() {
    let mut rig = Rig::playing();
    rig.codec.as_mut().unwrap().free = 0;
    for _ in 0..3 {
        assert_eq!(rig.delta(), Fed::Held);
    }
    assert_eq!(rig.delta(), DROP_ASK);
    assert_eq!(rig.video.phase(), Phase::AwaitingKey);
    assert_eq!(rig.video.dropped().overflow, 4);
    rig.codec.as_mut().unwrap().free = 9;
    assert_eq!(rig.pump(), 0);
    assert_eq!(rig.delta(), DROP);
    assert_eq!(rig.key(), Fed::Queued);
    assert_eq!(rig.fed(), [1, 7]);
}

#[test]
fn a_keyframe_replaces_a_full_hold() {
    let mut rig = Rig::playing();
    rig.codec.as_mut().unwrap().free = 0;
    for _ in 0..3 {
        rig.delta();
    }
    assert_eq!(rig.key(), Fed::Held);
    assert_eq!(rig.video.dropped().overflow, 3);
    assert_eq!(rig.step(), WAIT, "nothing to ask for");
    rig.codec.as_mut().unwrap().free = 9;
    rig.pump();
    assert_eq!(rig.fed(), [1, 5]);
}

#[test]
fn a_keyframe_is_asked_for_again_every_half_second_with_no_unit_arriving() {
    let mut rig = Rig::playing();
    rig.codec.as_mut().unwrap().free = 0;
    for _ in 0..4 {
        rig.delta();
    }
    assert_eq!(rig.step(), WAIT, "asked just now");
    rig.after(499);
    assert_eq!(rig.step(), WAIT);
    rig.after(1);
    assert_eq!(rig.step(), WAIT_ASK);
    assert_eq!(rig.step(), WAIT);
    assert_eq!(rig.after(100).delta(), DROP, "one limit for both threads");
}

// --- the surface ---------------------------------------------------------------------------------

#[test]
fn a_lost_surface_closes_the_codec_and_a_new_one_starts_with_a_keyframe() {
    let mut rig = Rig::playing();
    rig.codec.as_mut().unwrap().free = 0;
    rig.delta();
    rig.lose_surface();
    rig.close(Why::SurfaceGone);
    assert_eq!(rig.video.phase(), Phase::Parked);
    assert_eq!(rig.video.dropped().parked, 1);
    assert_eq!(rig.step(), WAIT);
    rig.new_surface(2);
    rig.opening();
    assert_eq!(rig.delta(), DROP, "the answer would come too early");
    rig.after(80).opened();
    assert_eq!(rig.step(), WAIT_ASK, "a static screen sends no unit");
    assert_eq!(rig.video.phase(), Phase::AwaitingKey);
    assert_eq!(rig.key(), Fed::Queued);
}

#[test]
fn a_surface_that_comes_after_the_first_units_asks_without_another() {
    let mut rig = Rig::new();
    rig.lose_surface();
    rig.step();
    rig.delta();
    rig.new_surface(2);
    assert_eq!(rig.step(), WAIT_ASK);
    assert_eq!(rig.step(), WAIT);
    assert_eq!(rig.key(), Fed::Held);
    rig.open();
}

#[test]
fn a_surface_replaced_between_two_steps_is_a_lost_one() {
    let mut rig = Rig::playing();
    rig.new_surface(2);
    rig.close(Why::SurfaceGone);
    assert_eq!(rig.video.phase(), Phase::AwaitingKey);
    rig.open();
    assert_eq!(rig.step(), WAIT_ASK);
}

#[test]
fn a_codec_that_opens_slowly_costs_one_request_once_it_is_open() {
    let mut rig = Rig::new();
    rig.key();
    rig.opening();
    rig.delta();
    rig.delta();
    assert_eq!(rig.delta(), DROP, "overflow");
    assert_eq!(rig.after(600).delta(), DROP);
    rig.opened();
    assert_eq!(rig.pump(), 0);
    assert_eq!(rig.step(), WAIT_ASK);
}

#[test]
fn a_visible_window_without_a_surface_ends_the_session() {
    let mut rig = Rig::playing();
    rig.lose_surface();
    rig.close(Why::SurfaceGone);
    assert_eq!(rig.step(), WAIT);
    for _ in 0..4 {
        rig.after(1_000);
        assert_eq!(rig.step(), WAIT);
    }
    rig.after(999);
    assert_eq!(rig.step(), WAIT);
    rig.after(1);
    assert_eq!(rig.step(), Action::End(Some(Outcome::NoSurface)));
    assert_eq!(rig.step(), Action::End(None));
    assert_eq!(rig.video.phase(), Phase::Ended);
}

#[test]
fn only_visible_time_with_video_and_no_surface_counts() {
    let mut rig = Rig::new();
    rig.lose_surface();
    for _ in 0..100 {
        rig.after(1_000);
        assert_eq!(rig.step(), WAIT, "nothing to show yet");
    }
    rig.delta();
    rig.step();
    rig.after(2_000);
    assert_eq!(rig.step(), WAIT);
    rig.after(2_000);
    assert_eq!(rig.step(), WAIT);
    rig.facts.visible = false;
    for _ in 0..100 {
        rig.after(1_000);
        assert_eq!(rig.step(), WAIT, "hidden");
    }
    rig.facts.visible = true;
    rig.after(1_000);
    assert_eq!(rig.step(), WAIT, "hidden until now");
    rig.after(900);
    assert_eq!(rig.step(), WAIT, "4.9 s");
    // A surface, even for a moment, is a fresh start.
    rig.new_surface(2);
    rig.step();
    rig.lose_surface();
    rig.step();
    rig.after(2_000);
    assert_eq!(rig.step(), WAIT);
    // The process was frozen for a minute: 4 s so far.
    rig.after(60_000);
    assert_eq!(rig.step(), WAIT);
    rig.after(1_000);
    assert_eq!(rig.step(), Action::End(Some(Outcome::NoSurface)));
}

// --- another format ------------------------------------------------------------------------------

#[test]
fn another_size_gets_another_codec_and_keeps_its_keyframe() {
    let mut rig = Rig::playing();
    rig.codec.as_mut().unwrap().free = 0;
    rig.delta();
    rig.codec.as_mut().unwrap().free = 9;
    rig.width = 1280;
    assert_eq!(rig.key(), Fed::Held);
    assert_eq!(rig.video.dropped().overflow, 1, "the old size's");
    assert_eq!(rig.delta(), Fed::Held);
    assert_eq!(rig.pump(), 0, "not into the old codec");
    rig.close(Why::NewFormat);
    rig.open();
    assert_eq!(rig.step(), WAIT);
    assert_eq!(rig.pump(), 2);
    assert_eq!(rig.fed(), [3, 4]);
}

#[test]
fn parameter_sets_that_change_nothing_else_go_in_band() {
    let mut rig = Rig::playing();
    assert_eq!(rig.unit(Some(format(1920, 2))), Fed::Queued);
    assert_eq!(rig.step(), WAIT);
    // The next codec is configured with the newest.
    rig.lose_surface();
    rig.close(Why::SurfaceGone);
    rig.new_surface(2);
    let action = rig.step();
    assert!(matches!(action, Action::Open { format: got, .. } if got == format(1920, 2)));
}

#[test]
fn a_size_that_changes_back_in_time_keeps_its_codec() {
    let mut rig = Rig::playing();
    rig.width = 1280;
    assert_eq!(rig.key(), Fed::Held);
    rig.width = 1920;
    assert_eq!(rig.key(), Fed::Queued);
    assert_eq!(rig.step(), WAIT);
    assert_eq!(rig.fed(), [1, 3]);
}

#[test]
fn a_size_that_changes_while_a_codec_opens_replaces_it() {
    let mut rig = Rig::new();
    rig.key();
    rig.opening();
    rig.width = 1280;
    rig.key();
    rig.width = 1920;
    rig.opened();
    rig.width = 1280;
    assert_eq!(rig.pump(), 0);
    rig.close(Why::NewFormat);
    rig.open();
    assert_eq!(rig.pump(), 1);
}

#[test]
fn a_new_format_whose_keyframe_was_lost_is_asked_for_by_its_own_codec() {
    let mut rig = Rig::playing();
    rig.width = 1280;
    rig.key();
    rig.delta();
    rig.delta();
    assert_eq!(rig.delta(), DROP, "the answer would find the old codec");
    rig.close(Why::NewFormat);
    rig.open();
    assert_eq!(rig.step(), WAIT_ASK);
}

// --- errors --------------------------------------------------------------------------------------

#[test]
fn an_error_replaces_the_codec_after_a_pause() {
    let mut rig = Rig::playing();
    rig.codec.as_mut().unwrap().free = 0;
    rig.delta();
    rig.codec.as_mut().unwrap().broken = true;
    assert_eq!(rig.delta(), DROP);
    assert_eq!(rig.video.dropped().failed, 2);
    assert_eq!(rig.delta(), DROP);
    rig.close(Why::Failed);
    assert_eq!(rig.step(), WAIT);
    rig.after(499);
    assert_eq!(rig.step(), WAIT);
    assert_eq!(rig.delta(), DROP);
    rig.after(1).open();
    assert_eq!(rig.step(), WAIT_ASK);
    assert_eq!(rig.key(), Fed::Queued);
}

#[test]
fn an_error_while_pumping_or_queueing_a_held_unit_is_one_error() {
    let mut rig = Rig::playing();
    rig.codec.as_mut().unwrap().free = 0;
    rig.delta();
    rig.delta();
    rig.codec.as_mut().unwrap().broken = true;
    assert_eq!(rig.pump(), 0);
    assert_eq!(rig.video.dropped().failed, 2);
    rig.video.failed(&"another");
    rig.close(Why::Failed);
    assert_eq!(rig.step(), WAIT);
    assert_eq!(rig.video.failures, 1);
}

#[test]
fn a_keyframe_outlives_a_codec_that_does_not_open() {
    let mut rig = Rig::new();
    rig.key();
    rig.opening();
    rig.video.opened(Err("busy".to_owned()), rig.now);
    assert_eq!(rig.step(), WAIT);
    rig.after(500).open();
    assert_eq!(rig.step(), WAIT);
    assert_eq!(rig.pump(), 1);
}

#[test]
fn three_errors_in_a_row_end_the_session_with_the_last_ones_words() {
    let mut rig = Rig::playing();
    rig.video.failed(&"first");
    rig.close(Why::Failed);
    rig.step();
    rig.after(500).opening();
    rig.video.opened(Err("second".to_owned()), rig.now);
    rig.step();
    rig.after(500).open();
    // Frames, but not for long enough.
    rig.after(4_999).frame();
    rig.video.failed(&"third");
    rig.video.failed(&"what follows from it");
    rig.close(Why::Failed);
    let outcome = Outcome::CodecFailed("third".to_owned());
    assert!(outcome.to_string().ends_with("third"));
    assert_eq!(rig.step(), Action::End(Some(outcome)));
    assert_eq!(rig.step(), Action::End(None));
}

#[test]
fn a_codec_that_works_for_five_seconds_is_forgiven() {
    let mut rig = Rig::playing();
    for round in 0..10 {
        rig.after(5_000);
        rig.frame();
        rig.video.failed(&round);
        rig.close(Why::Failed);
        assert_eq!(rig.step(), WAIT);
        rig.after(500).open();
    }
}

#[test]
fn an_error_on_a_surface_that_went_is_no_error() {
    let mut rig = Rig::playing();
    for generation in 2..9 {
        rig.video.failed(&"dead object");
        rig.lose_surface();
        rig.close(Why::SurfaceGone);
        assert_eq!(rig.step(), WAIT);
        rig.new_surface(generation);
        rig.open();
    }
}

// --- output --------------------------------------------------------------------------------------

#[test]
fn frames_are_shown_at_once_and_sizes_told_once() {
    let mut rig = Rig::playing();
    let shown = |render| Show::Frame {
        index: 3,
        pts_us: 9,
        render,
    };
    assert_eq!(rig.frame(), shown(true));
    let size =
        |rig: &mut Rig, width, height| rig.video.output(Output::Format { width, height }, rig.now);
    let picture = Show::Picture {
        width: 1920,
        height: 1080,
    };
    assert_eq!(rig.video.output(Output::None, rig.now), Show::Nothing);
    assert_eq!(size(&mut rig, 0, 1080), Show::Nothing);
    assert_eq!(size(&mut rig, 1920, 0), Show::Nothing);
    assert_eq!(size(&mut rig, 1920, 1080), picture);
    assert_eq!(size(&mut rig, 1920, 1080), Show::Nothing);
    // Another surface may be another target, which was never told.
    rig.new_surface(2);
    rig.close(Why::SurfaceGone);
    assert_eq!(rig.frame(), Show::Nothing, "no codec to give it back to");
    rig.open();
    assert_eq!(size(&mut rig, 1920, 1080), picture);
    rig.video.stop();
    assert_eq!(rig.frame(), shown(false));
    assert_eq!(size(&mut rig, 1280, 720), Show::Nothing);
}

// --- the end -------------------------------------------------------------------------------------

#[test]
fn a_stop_closes_the_codec_then_ends_and_nothing_follows() {
    let mut rig = Rig::playing();
    rig.codec.as_mut().unwrap().free = 0;
    rig.delta();
    rig.codec.as_mut().unwrap().free = 9;
    rig.video.stop();
    let before = rig.video.dropped();
    assert_eq!(rig.video.phase(), Phase::Ended);
    assert_eq!(rig.pump(), 0);
    assert_eq!(rig.key(), DROP);
    assert_eq!(rig.delta(), DROP);
    assert_eq!(rig.fed(), [1]);
    // Also when the surface went, or the codec failed, at the same moment.
    rig.lose_surface();
    rig.video.failed(&"late");
    rig.close(Why::Stopped);
    assert_eq!(rig.key(), DROP);
    assert_eq!(rig.step(), Action::End(Some(Outcome::Stopped)));
    assert_eq!(rig.step(), Action::End(None));
    assert_eq!(rig.key(), DROP);
    assert_eq!(rig.video.dropped(), before, "not counted");
    assert_eq!(rig.video.abandon(), None);
}

#[test]
fn a_stop_before_or_while_a_codec_opens_opens_none_after() {
    let mut rig = Rig::new();
    rig.key();
    rig.video.stop();
    assert_eq!(rig.step(), Action::End(Some(Outcome::Stopped)));

    let mut rig = Rig::new();
    rig.key();
    rig.opening();
    rig.video.stop();
    rig.opened();
    rig.close(Why::Stopped);
    assert_eq!(rig.step(), Action::End(Some(Outcome::Stopped)));
}

#[test]
fn a_codec_that_does_not_stop_is_reported_once() {
    let mut rig = Rig::playing();
    rig.lose_surface();
    assert_eq!(rig.step(), Action::Close(Why::SurfaceGone));
    rig.after(1_000);
    assert_eq!(rig.video.overdue(rig.now), None);
    rig.after(999);
    assert_eq!(rig.video.overdue(rig.now), None);
    rig.after(1);
    assert_eq!(rig.video.overdue(rig.now), Some(STUCK_CLOSING));
    assert_eq!(rig.video.overdue(rig.now), None);
    assert_eq!(rig.key(), DROP);
    // It comes back after all, to a surface.
    rig.video.closed();
    rig.new_surface(2);
    assert_eq!(rig.step(), Action::End(None));
}

#[test]
fn a_codec_that_does_not_open_is_reported_once() {
    let mut rig = Rig::new();
    rig.key();
    rig.opening();
    for _ in 0..4 {
        rig.after(1_000);
        assert_eq!(rig.video.overdue(rig.now), None);
    }
    rig.after(999);
    assert_eq!(rig.video.overdue(rig.now), None);
    rig.after(1);
    assert_eq!(rig.video.overdue(rig.now), Some(STUCK_OPENING));
    rig.opened();
    assert_eq!(rig.step(), Action::End(None), "with a codec to let go of");
}

#[test]
fn an_idle_or_working_loop_is_never_overdue() {
    let mut rig = Rig::new();
    rig.after(60_000);
    assert_eq!(rig.video.overdue(rig.now), None);
    let mut rig = Rig::playing();
    rig.after(60_000);
    assert_eq!(rig.video.overdue(rig.now), None);
    assert_eq!(rig.step(), WAIT);
}

#[test]
fn a_teardown_that_waits_no_longer_gets_the_outcome() {
    assert_eq!(Rig::new().video.abandon(), Some(Outcome::Stopped));
    let mut rig = Rig::new();
    rig.key();
    rig.opening();
    assert_eq!(rig.video.abandon(), Some(STUCK_OPENING));
    let mut rig = Rig::playing();
    rig.video.stop();
    assert_eq!(rig.video.abandon(), Some(STUCK_CLOSING));
    assert_eq!(rig.video.abandon(), None);
    assert_eq!(rig.step(), Action::End(None));
    let mut rig = Rig::playing();
    rig.video.stop();
    rig.step();
    assert_eq!(rig.video.abandon(), Some(STUCK_CLOSING));
}

#[test]
fn the_session_after_a_stuck_codec_gets_a_new_one_or_words() {
    let on = |target| SurfaceId {
        target,
        generation: 4,
    };
    let mut left = LeftBehind::default();
    left.add(on(7));
    left.add(on(7));
    assert_eq!(left.start(7).unwrap_err(), Refusal::SurfaceTaken);
    let mut next = left.start(8).expect("another surface, another codec");
    assert_eq!(next.phase(), Phase::Parked);
    let facts = Facts {
        surface: Some(on(8)),
        visible: true,
    };
    assert_eq!(next.step(facts, Instant::now()), WAIT);
    left.add(on(8));
    assert!(left.start(9).is_ok());
    left.add(on(9));
    assert_eq!(left.start(10).unwrap_err(), Refusal::TooMany);
    left.came_back(on(7));
    assert!(left.start(7).is_ok());
    assert!(left.start(10).is_ok());
}

#[test]
fn every_end_but_a_stop_has_words_of_its_own() {
    let words = [
        Outcome::Stopped.to_string(),
        Outcome::NoSurface.to_string(),
        Outcome::CodecFailed("e".to_owned()).to_string(),
        STUCK_CLOSING.to_string(),
        STUCK_OPENING.to_string(),
        Refusal::SurfaceTaken.to_string(),
        Refusal::TooMany.to_string(),
    ];
    let distinct: std::collections::BTreeSet<_> = words.iter().collect();
    assert_eq!(distinct.len(), words.len());
}

#[test]
fn a_clock_is_not_set_back_by_a_thread_that_waited_for_the_lock() {
    let now = Instant::now();
    let mut clock = Clock::started(now);
    assert_eq!(clock.look(now + ms(100), true), ms(100));
    assert_eq!(clock.look(now + ms(40), true), ms(100));
    assert_eq!(clock.look(now + ms(120), true), ms(120));
}

// --- any order -----------------------------------------------------------------------------------

/// How a simulated call into the codec goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Call {
    Open { width: u32 },
    Close,
}

/// A session under a random schedule, with an adapter that keeps the contract of the module docs.
/// What must hold whatever happens is asserted where it happens.
struct World {
    rig: Rig,
    rng: Rng,
    /// The codec thread is inside this call until then; `None`: for ever.
    call: Option<(Call, Option<Instant>)>,
    /// The sender was asked, and answers its next unit with a keyframe.
    asked: bool,
    asked_at: Option<Instant>,
    /// What the shell shows, which the thread sees at its next step.
    surface: Option<SurfaceId>,
    visible: bool,
    generation: u64,
    offered: u64,
    queued: u64,
    stopped: bool,
    outcome: Option<Outcome>,
    /// Since when the thread has seen a visible window, video and no surface.
    dark_since: Option<Instant>,
    last_tick: Instant,
}

impl World {
    fn new(seed: u64) -> Self {
        let rig = Rig::new();
        World {
            rng: Rng::new(seed),
            call: None,
            asked: false,
            asked_at: None,
            surface: Some(SURFACE),
            visible: true,
            generation: 1,
            offered: 0,
            queued: 0,
            stopped: false,
            outcome: None,
            dark_since: None,
            last_tick: rig.now,
            rig,
        }
    }

    fn over(&self) -> bool {
        self.stopped || self.outcome.is_some()
    }

    fn end(&mut self, outcome: Outcome) {
        assert_eq!(self.outcome, None, "then {outcome:?}");
        self.outcome = Some(outcome);
    }

    fn note_ask(&mut self, ask: bool) {
        if !ask {
            return;
        }
        assert!(!self.over(), "asked after the end");
        assert!(self.rig.facts.surface.is_some(), "asked while parked");
        let now = self.rig.now;
        assert!(self.asked_at.is_none_or(|at| now - at >= ms(500)));
        self.asked_at = Some(now);
        self.asked = true;
    }

    fn offer(&mut self, key: bool) {
        let fed_before = self.rig.codec.as_ref().map_or(0, |codec| codec.fed.len());
        let awaiting = self.rig.video.awaiting_key;
        let fed = if key {
            self.asked = false;
            self.rig.key()
        } else {
            self.rig.delta()
        };
        let fed_after = self.rig.codec.as_ref().map_or(0, |codec| codec.fed.len());
        if self.over() {
            assert_eq!(fed, DROP);
        } else {
            self.offered += 1;
        }
        if self.over() || (awaiting && !key) {
            assert_eq!(fed_before, fed_after, "fed while it must not be");
        }
        self.queued += (fed_after - fed_before) as u64;
        if let Fed::Dropped { ask_keyframe } = fed {
            self.note_ask(ask_keyframe);
        }
        self.check();
    }

    fn check(&self) {
        let video = &self.rig.video;
        assert!(video.held.len() <= 3);
        if video.phase() != Phase::Ended {
            let Dropped {
                parked,
                awaiting_key,
                overflow,
                failed,
            } = video.dropped();
            let accounted = parked + awaiting_key + overflow + failed + video.held.len() as u64;
            assert_eq!(
                self.offered,
                self.queued + accounted,
                "a unit unaccounted for"
            );
        }
    }

    /// One round of the codec thread, unless it is inside the codec. `calm`: the codec is quick
    /// and well.
    fn thread(&mut self, calm: bool) {
        if let Some((call, until)) = self.call {
            if until.is_none_or(|until| until > self.rig.now) {
                return;
            }
            self.call = None;
            match call {
                Call::Close => self.rig.video.closed(),
                Call::Open { width } => {
                    if !calm && self.rng.chance(4) {
                        self.rig.video.opened(Err("busy".to_owned()), self.rig.now);
                    } else {
                        let now = std::mem::replace(&mut self.rig.width, width);
                        self.rig.opened();
                        self.rig.width = now;
                    }
                }
            }
            self.check();
        }
        self.rig.facts = Facts {
            surface: self.surface,
            visible: self.visible,
        };
        let action = self.rig.step();
        self.check();
        let now = self.rig.now;
        let until = match self.rng.below(60) {
            0 if !calm => None,
            1..=9 if !calm => Some(now + ms(self.rng.below(3_000) as u64)),
            _ => Some(now + ms(self.rng.below(60) as u64)),
        };
        match action {
            Action::Wait { ask_keyframe } => {
                self.note_ask(ask_keyframe);
                self.output(calm);
            }
            Action::Open { on, format } => {
                assert!(!self.over());
                assert_eq!(Some(on), self.surface);
                assert!(self.rig.codec.is_none());
                self.call = Some((
                    Call::Open {
                        width: format.width,
                    },
                    until,
                ));
            }
            Action::Close(_) => {
                assert!(self.rig.codec.take().is_some());
                self.call = Some((Call::Close, until));
            }
            Action::End(outcome) => {
                self.rig.codec = None;
                match outcome {
                    Some(outcome) => self.end(outcome),
                    None => assert!(self.outcome.is_some()),
                }
            }
        }
        let dark = self.visible && self.surface.is_none() && self.rig.video.heard;
        if !dark || self.over() || self.call.is_some() {
            self.dark_since = None;
        } else {
            let since = *self.dark_since.get_or_insert(now);
            assert!(now - since < ms(5_000), "parked for ever");
        }
    }

    fn output(&mut self, calm: bool) {
        let Some(codec) = self.rig.codec.as_mut() else {
            return;
        };
        if calm {
            codec.broken = false;
            codec.free = 9;
        }
        let before = codec.fed.len();
        let taken = self.rig.video.pump(codec);
        assert_eq!(codec.fed.len() - before, taken);
        assert!(taken == 0 || !self.over());
        self.queued += taken as u64;
        let show = self.rig.frame();
        assert!(matches!(show, Show::Frame { render, .. } if render != self.stopped));
        self.check();
    }

    fn statistics(&mut self) {
        if self.rig.now - self.last_tick >= ms(1_000) {
            self.last_tick = self.rig.now;
            if let Some(outcome) = self.rig.video.overdue(self.rig.now) {
                self.end(outcome);
            }
        }
    }

    fn anything(&mut self) {
        let gap = match self.rng.below(200) {
            0 => self.rng.below(2_000),
            _ => self.rng.below(17),
        };
        self.rig.after(gap as u64);
        match self.rng.below(200) {
            0..=59 => {
                if self.rng.chance(150) {
                    self.rig.width = [1280, 1920, 2560][self.rng.below(3)];
                    self.asked = true;
                }
                // A change of size comes with a keyframe; so does a request, mostly.
                let new_size = self
                    .rig
                    .video
                    .format
                    .as_ref()
                    .is_some_and(|format| format.width != self.rig.width);
                let key = new_size || self.rng.chance(100) || (self.asked && self.rng.chance(3));
                self.offer(key);
            }
            60..=119 => {
                let free = self.rng.below(3);
                if let Some(codec) = self.rig.codec.as_mut() {
                    codec.free = (codec.free + free).min(6);
                }
            }
            120 => {
                if let Some(codec) = self.rig.codec.as_mut() {
                    codec.broken = true;
                }
            }
            121 => {
                if self.rig.codec.is_some() {
                    self.rig.video.failed(&"dequeue");
                }
            }
            122 => self.surface = None,
            123..=125 => self.surface_comes(),
            126 => self.visible = !self.visible,
            127 if self.rng.chance(12) => {
                self.rig.video.stop();
                self.stopped = true;
            }
            _ => self.thread(false),
        }
        self.statistics();
        self.check();
    }

    fn surface_comes(&mut self) {
        self.generation += 1;
        self.surface = Some(SurfaceId {
            generation: self.generation,
            ..SURFACE
        });
    }

    /// `millis` in which nothing goes wrong any more, and a sender that sends only what it is
    /// asked for.
    fn calm(&mut self, millis: u64) {
        for _ in 0..millis / 10 {
            self.rig.after(10);
            self.thread(true);
            self.statistics();
            if self.asked && !self.over() {
                self.offer(true);
            }
        }
    }
}

#[test]
fn in_any_order_every_loss_ends_in_a_picture_or_an_outcome() {
    let mut seen = [0; 6];
    for seed in 1..=3_000 {
        let mut world = World::new(seed);
        for _ in 0..seed as usize % 1_500 {
            world.anything();
        }
        match seed % 3 {
            // The surface stays: a picture again, though no unit comes unasked.
            0 => {
                if world.surface.is_none() {
                    world.surface_comes();
                }
                world.calm(8_000);
                let video = &world.rig.video;
                if !world.over() && video.heard {
                    assert_eq!(video.phase(), Phase::Decoding, "seed {seed}");
                    assert!(video.held.is_empty(), "seed {seed}");
                    seen[0] += 1;
                }
            }
            // It never comes back, and the window is there.
            1 => {
                world.surface = None;
                world.visible = true;
                world.calm(15_000);
                let heard = world.rig.video.heard;
                assert!(world.outcome.is_some() || !heard, "seed {seed}");
            }
            _ => {
                world.rig.video.stop();
                world.stopped = true;
                world.calm(8_000);
                assert!(world.outcome.is_some(), "seed {seed}");
            }
        }
        match world.outcome {
            Some(Outcome::Stopped) => seen[1] += 1,
            Some(Outcome::NoSurface) => seen[2] += 1,
            Some(Outcome::CodecFailed(_)) => seen[3] += 1,
            Some(Outcome::CodecStuck { opening: true, .. }) => seen[4] += 1,
            Some(Outcome::CodecStuck { opening: false, .. }) => seen[5] += 1,
            None => {}
        }
        // Whatever the end was, nothing comes after it.
        if world.outcome.is_some() {
            assert_eq!(world.rig.key(), DROP);
            assert_eq!(world.rig.video.abandon(), None);
            assert!(matches!(world.rig.step(), Action::End(None)));
        }
    }
    assert!(seen.iter().all(|times| *times > 20), "{seen:?}");
}
