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
    AccessUnit::read(UnitCodec::H264, (width, 1080), &unit)
        .start
        .expect("a sync point")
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
    left: LeftBehind,
    now: Instant,
    facts: Facts,
    codec: Option<Script>,
    /// The next unit follows on a lost one.
    discont: bool,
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
            left: LeftBehind::default(),
            now: Instant::now(),
            facts: Facts {
                surface: Some(SURFACE),
                visible: true,
                recovering: false,
            },
            codec: None,
            discont: false,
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

    /// Seconds in which the codec thread steps and nothing else happens.
    fn seconds(&mut self, seconds: u64) -> Action {
        for _ in 1..seconds {
            self.after(1_000);
            let action = self.step();
            assert!(matches!(action, Action::Wait { .. }), "{action:?}");
        }
        self.after(1_000).step()
    }

    fn unit(&mut self, start: Option<StreamFormat>) -> Fed {
        let picture = match start {
            Some(_) => Picture::Key,
            None => Picture::Other,
        };
        self.offer(AccessUnit { picture, start })
    }

    /// A keyframe that leading pictures may follow.
    fn open_key(&mut self) -> Fed {
        self.offer(AccessUnit {
            picture: Picture::OpenKey,
            start: Some(format(self.width, 1)),
        })
    }

    /// A leading picture; if it is dropped, the next unit does not miss it.
    fn leading(&mut self) -> Fed {
        let fed = self.offer(AccessUnit {
            picture: Picture::Leading,
            start: None,
        });
        if matches!(fed, Fed::Dropped { .. }) {
            self.number -= 1;
        }
        fed
    }

    fn lost_then(&mut self) -> &mut Self {
        self.number += 1;
        self.discont = true;
        self
    }

    fn offer(&mut self, read: AccessUnit) -> Fed {
        self.number += 1;
        let data = [
            &self.number.to_le_bytes()[..],
            &self.width.to_le_bytes()[..],
        ]
        .concat();
        let unit = Unit {
            data: &data,
            pts_us: self.number as i64,
            read,
            discont: std::mem::take(&mut self.discont),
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
        self.video
            .pump(self.codec.as_mut().expect("a codec"), self.now)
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
        self.closing(why);
        self.closed();
    }

    fn closing(&mut self, why: Why) {
        assert_eq!(self.step(), Action::Close(why));
    }

    fn closed(&mut self) {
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

    /// The codec gives out the picture of unit `number`.
    fn frame_of(&mut self, number: u64) -> Show {
        let frame = Output::Frame {
            index: 3,
            pts_us: number as i64,
        };
        self.video.output(frame, self.now)
    }

    fn frame(&mut self) -> Show {
        self.frame_of(self.number)
    }

    fn overdue(&mut self) -> Option<Outcome> {
        self.video.overdue(&mut self.left, self.now)
    }

    fn abandon(&mut self) -> Option<Outcome> {
        self.video.abandon(&mut self.left)
    }

    fn let_go(&mut self) {
        self.codec = None;
        self.video.let_go(&mut self.left);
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
    assert_eq!(rig.video.phase(), Phase::Opening);
    rig.opening();
    assert_eq!(rig.video.phase(), Phase::Opening);
    assert_eq!(rig.delta(), Fed::Held);
    rig.opened();
    assert_eq!(rig.video.phase(), Phase::Decoding);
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
    rig.after(200);
    // The engine asks too, and one of the two is enough.
    rig.video.asked(rig.now);
    rig.video.asked(rig.now - ms(100));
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
    assert_eq!(rig.video.phase(), Phase::Opening);
    rig.open();
    assert_eq!(rig.step(), WAIT_ASK);
}

#[test]
fn a_codec_that_opens_slowly_costs_one_request_once_it_is_open() {
    let mut rig = Rig::new();
    rig.key();
    rig.opening();
    rig.after(499);
    assert_eq!(rig.delta(), Fed::Held);
    rig.after(1);
    assert_eq!(rig.delta(), DROP, "the answer would come too early");
    assert_eq!(rig.video.dropped().overflow, 3);
    assert_eq!(rig.after(600).delta(), DROP);
    rig.opened();
    assert_eq!(rig.pump(), 0);
    assert_eq!(rig.step(), WAIT_ASK);
}

#[test]
fn what_came_while_a_codec_opened_is_all_decoded() {
    let mut rig = Rig::new();
    rig.free = 4;
    rig.key();
    rig.opening();
    for _ in 0..20 {
        assert_eq!(rig.after(16).delta(), Fed::Held);
    }
    rig.opened();
    assert_eq!(rig.pump(), 4);
    // It takes a while to catch up, and has half a second for it.
    assert_eq!(rig.after(400).delta(), Fed::Held);
    assert_eq!(rig.video.dropped().overflow, 0);
    rig.codec.as_mut().unwrap().free = 18;
    assert_eq!(rig.pump(), 18);
    // From then on the hold is the running codec's.
    for _ in 0..3 {
        assert_eq!(rig.delta(), Fed::Held);
    }
    assert_eq!(rig.delta(), DROP_ASK);
}

#[test]
fn a_codec_that_does_not_catch_up_starts_again_at_a_keyframe() {
    let mut rig = Rig::new();
    rig.free = 1;
    rig.key();
    rig.opening();
    for _ in 0..5 {
        rig.after(80).delta();
    }
    rig.opened();
    rig.pump();
    assert_eq!(rig.after(499).delta(), Fed::Held);
    assert_eq!(rig.after(1).delta(), DROP_ASK);
}

#[test]
fn a_hold_for_an_opening_codec_is_bounded_in_bytes_but_for_a_keyframe() {
    let mut rig = Rig::new();
    let mut offer = |bytes: usize, start: Option<StreamFormat>| {
        let data = vec![0; bytes];
        let picture = Picture::Other;
        let unit = Unit {
            data: &data,
            pts_us: 1,
            read: AccessUnit { picture, start },
            discont: false,
        };
        rig.video.offer(None::<&mut Script>, unit, rig.now)
    };
    let half = HOLD_BYTES / 2;
    assert_eq!(offer(half, Some(format(1920, 1))), Fed::Held);
    assert_eq!(offer(half, None), Fed::Held);
    assert_eq!(offer(half, None), Fed::Held);
    assert!(matches!(offer(1, None), Fed::Dropped { .. }));
    // A keyframe of any size, and what follows it as if it were small.
    assert_eq!(offer(HOLD_BYTES + 1, Some(format(1920, 1))), Fed::Held);
    assert_eq!(offer(HOLD_BYTES, None), Fed::Held);
    assert!(matches!(offer(1, None), Fed::Dropped { .. }));
}

#[test]
fn a_hold_without_its_keyframe_is_weighed_whole() {
    let mut rig = Rig::new();
    rig.free = 1;
    rig.key();
    rig.opening();
    let offer = |rig: &mut Rig, bytes: usize| {
        let data = vec![0; bytes];
        let read = AccessUnit {
            picture: Picture::Other,
            start: None,
        };
        let unit = Unit {
            data: &data,
            pts_us: 2,
            read,
            discont: false,
        };
        rig.video.offer(rig.codec.as_mut(), unit, rig.now)
    };
    assert_eq!(offer(&mut rig, HOLD_BYTES), Fed::Held);
    rig.opened();
    assert_eq!(rig.pump(), 1, "the keyframe");
    assert!(matches!(offer(&mut rig, 1), Fed::Dropped { .. }));
}

#[test]
fn a_visible_window_without_a_surface_ends_the_session() {
    let mut rig = Rig::playing();
    rig.lose_surface();
    rig.close(Why::SurfaceGone);
    assert_eq!(rig.step(), WAIT);
    assert_eq!(rig.seconds(4), WAIT);
    rig.after(999);
    assert_eq!(rig.step(), WAIT);
    rig.after(1);
    assert_eq!(rig.step(), Action::End(Some(Outcome::NoSurface)));
    assert_eq!(rig.step(), Action::End(None));
    assert_eq!(rig.video.phase(), Phase::Ended);
}

/// Android takes the surface before the app hears that it is hidden, and gives the next one after it
/// hears that it is shown: twice a gap that is visible with no surface. However often the person
/// leaves and comes back, the gaps cost no session.
#[test]
fn the_gaps_around_a_hidden_app_cost_nothing() {
    let mut rig = Rig::playing();
    for generation in 2..50 {
        rig.lose_surface();
        rig.close(Why::SurfaceGone);
        assert_eq!(rig.seconds(2), WAIT, "not hidden yet");
        rig.facts.visible = false;
        assert_eq!(rig.seconds(600), WAIT, "hidden");
        rig.facts.visible = true;
        assert_eq!(rig.seconds(1), WAIT, "no surface yet");
        rig.new_surface(generation);
        rig.open();
        assert_eq!(rig.step(), WAIT_ASK, "the picture comes back by a keyframe");
        rig.after(100);
        assert_eq!(rig.key(), Fed::Queued);
        assert!(matches!(rig.frame(), Show::Frame { render: true, .. }));
    }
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
    assert_eq!(rig.seconds(4), WAIT);
    rig.facts.visible = false;
    assert_eq!(rig.seconds(100), WAIT, "hidden");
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
    assert_eq!(rig.seconds(3), WAIT);
    // The process was frozen for a minute: 4 s so far.
    rig.after(60_000);
    assert_eq!(rig.step(), WAIT);
    rig.after(1_000);
    assert_eq!(rig.step(), Action::End(Some(Outcome::NoSurface)));
}

#[test]
fn a_keyframe_that_comes_while_parked_tells_the_format() {
    let mut rig = Rig::new();
    rig.lose_surface();
    rig.step();
    assert_eq!(rig.key(), DROP);
    rig.new_surface(2);
    rig.open();
    assert_eq!(rig.step(), WAIT_ASK);
}

// --- the picture owed ----------------------------------------------------------------------------

const NO_KEYFRAME: Outcome = Outcome::NoPicture {
    keyframe_came: false,
};
const NO_FRAME: Outcome = Outcome::NoPicture {
    keyframe_came: true,
};

#[test]
fn a_decoder_that_keeps_its_only_frame_gets_another_unit() {
    let mut rig = Rig::playing();
    rig.lose_surface();
    rig.close(Why::SurfaceGone);
    rig.new_surface(2);
    rig.open();
    assert_eq!(rig.step(), WAIT_ASK);
    rig.after(50);
    assert_eq!(rig.key(), Fed::Queued);
    let kept = rig.number;
    rig.after(499);
    assert_eq!(rig.step(), WAIT, "it has had no time yet");
    rig.facts.visible = false;
    assert_eq!(rig.after(1).step(), WAIT, "nobody looks");
    rig.facts.visible = true;
    assert_eq!(rig.step(), WAIT_ASK);
    assert_eq!(rig.key(), Fed::Queued);
    rig.frame_of(kept);
    for _ in 0..100 {
        assert_eq!(rig.after(1_000).step(), WAIT, "the picture is there");
    }
}

#[test]
fn a_frame_from_before_the_keyframe_pays_nothing() {
    let mut rig = Rig::playing();
    rig.frame();
    assert_eq!(rig.seconds(30), WAIT, "nothing owed");
    let old = rig.number;
    assert_eq!(rig.lost_then().delta(), DROP_ASK);
    rig.frame_of(old);
    assert_eq!(rig.key(), Fed::Queued);
    rig.frame_of(old);
    assert_eq!(rig.after(500).step(), WAIT_ASK);
    // Frames keep coming, so this is no black window either.
    for _ in 0..60 {
        assert_eq!(rig.after(1_000).step(), WAIT_ASK);
        rig.frame_of(old);
    }
    rig.frame();
    assert_eq!(rig.after(1_000).step(), WAIT);
    // A keyframe right after a loss leaves one owed as well.
    assert_eq!(rig.lost_then().key(), Fed::Queued);
    assert_eq!(rig.after(500).step(), WAIT_ASK);
}

#[test]
fn a_new_codec_owes_a_picture_though_its_keyframe_was_held() {
    let mut rig = Rig::playing();
    rig.frame();
    rig.width = 1280;
    rig.key();
    rig.close(Why::NewFormat);
    rig.open();
    rig.pump();
    assert_eq!(rig.after(500).step(), WAIT_ASK);
}

#[test]
fn a_picture_that_never_comes_ends_the_session_and_says_why() {
    // One keyframe for the decoder, which keeps it, and no answer to any request after it.
    let mut rig = Rig::playing();
    rig.step();
    assert_eq!(rig.seconds(24), WAIT_ASK);
    rig.after(1_000);
    rig.closing(Why::Ending);
    assert_eq!(rig.video.phase(), Phase::Ended);
    assert_eq!(rig.key(), DROP);
    rig.closed();
    assert_eq!(rig.step(), Action::End(Some(NO_FRAME)));
    assert_eq!(rig.step(), Action::End(None));

    // A stop that comes before that last step does not hide it, nor does a teardown.
    let mut rig = Rig::playing();
    rig.step();
    rig.seconds(24);
    rig.after(1_000);
    rig.close(Why::Ending);
    rig.video.stop();
    assert_eq!(rig.abandon(), Some(NO_FRAME));

    // The host answers no request, with a codec open and before there is one.
    let mut rig = Rig::playing();
    rig.frame();
    // This one came before there was anything to ask for.
    rig.key();
    rig.lost_then().delta();
    rig.step();
    assert_eq!(rig.seconds(24), WAIT_ASK);
    rig.after(1_000);
    rig.close(Why::Ending);
    assert_eq!(rig.step(), Action::End(Some(NO_KEYFRAME)));
    let mut rig = Rig::new();
    assert_eq!(rig.seconds(100), WAIT, "not even connected");
    rig.delta();
    rig.step();
    assert_eq!(rig.seconds(25), Action::End(Some(NO_KEYFRAME)));
}

#[test]
fn the_clock_stands_still_while_the_connection_recovers() {
    let mut rig = Rig::playing();
    rig.frame();
    rig.lost_then().delta();
    rig.step();
    assert_eq!(rig.seconds(24), WAIT_ASK);
    rig.facts.recovering = true;
    assert_eq!(rig.seconds(100), WAIT_ASK);
    rig.facts.recovering = false;
    assert_eq!(rig.step(), WAIT, "asked just now");
    rig.facts.visible = false;
    assert_eq!(rig.seconds(100), WAIT_ASK, "hidden");
    rig.facts.visible = true;
    rig.step();
    rig.after(999);
    assert_eq!(rig.step(), WAIT_ASK);
    rig.after(1);
    rig.close(Why::Ending);
}

#[test]
fn recoveries_that_come_again_and_again_do_not_put_the_end_off() {
    let mut rig = Rig::playing();
    rig.frame();
    rig.lost_then().delta();
    rig.step();
    for second in 1..=300 {
        rig.after(1_000);
        rig.facts.recovering = second % 10 == 0;
        if rig.step() == Action::Close(Why::Ending) {
            // The second before each recovering step and the one after it do not count.
            assert_eq!(second, 29);
            return;
        }
    }
    panic!("black for ever");
}

#[test]
fn a_keyframe_the_decoder_did_not_take_is_not_the_hosts_fault() {
    let mut rig = Rig::playing();
    rig.frame();
    rig.codec.as_mut().unwrap().free = 0;
    assert_eq!(rig.lost_then().delta(), DROP_ASK);
    rig.step();
    assert_eq!(rig.key(), Fed::Held, "the host answers");
    // Too little for the decoder to be called mute; the hold overflows all the same.
    for _ in 0..12 {
        rig.after(1_000).step();
        rig.after(1_000).step();
        rig.delta();
    }
    assert_eq!(rig.video.phase(), Phase::AwaitingKey);
    rig.after(1_000);
    rig.close(Why::Ending);
    assert_eq!(rig.step(), Action::End(Some(NO_FRAME)));
}

#[test]
fn a_keyframe_for_another_codec_says_nothing_about_the_host() {
    // One that was fed to a codec whose surface went, and one held for a codec that opens.
    for (generation, outcome) in [(2, NO_KEYFRAME), (1, NO_FRAME)] {
        let mut rig = Rig::playing();
        if generation == 2 {
            rig.new_surface(generation);
            rig.close(Why::SurfaceGone);
        } else {
            rig.width = 1280;
            rig.key();
            rig.close(Why::NewFormat);
        }
        rig.open();
        rig.pump();
        rig.step();
        rig.seconds(24);
        rig.after(1_000);
        rig.close(Why::Ending);
        assert_eq!(rig.step(), Action::End(Some(outcome)));
    }
    // Nor does one from before the picture that was shown, or for a codec that failed.
    let mut rig = Rig::playing();
    rig.video.failed(&"dequeue");
    rig.close(Why::Failed);
    rig.step();
    rig.after(500).open();
    rig.step();
    rig.seconds(24);
    rig.after(1_000);
    rig.close(Why::Ending);
    assert_eq!(rig.step(), Action::End(Some(NO_KEYFRAME)));
}

#[test]
fn a_keyframe_whose_picture_came_or_that_was_given_up_leaves_the_rest_to_the_host() {
    let host = |mut rig: Rig| {
        rig.step();
        rig.seconds(24);
        rig.after(1_000);
        rig.close(Why::Ending);
        assert_eq!(rig.step(), Action::End(Some(NO_KEYFRAME)));
    };
    // Lost twice, with a keyframe between; its picture comes out after the second loss.
    let mut rig = Rig::playing();
    rig.frame();
    rig.lost_then().delta();
    assert_eq!(rig.key(), Fed::Queued);
    let between = rig.number;
    rig.lost_then().delta();
    rig.frame_of(between);
    host(rig);
    // It waited for room while an older picture came out, which paid all that was owed or came
    // when nothing was.
    for owed in [true, false] {
        let mut rig = Rig::playing();
        if !owed {
            rig.frame();
        }
        rig.codec.as_mut().unwrap().free = 0;
        assert_eq!(rig.key(), Fed::Held);
        rig.frame_of(1);
        rig.codec.as_mut().unwrap().free = 9;
        assert_eq!(rig.pump(), 1);
        rig.lost_then().delta();
        host(rig);
    }
    // Held for a codec that opens too slowly, or lost its successor meanwhile.
    for slow in [true, false] {
        let mut rig = Rig::new();
        rig.key();
        rig.opening();
        if slow {
            rig.after(500).delta();
        } else {
            rig.lost_then().delta();
        }
        rig.opened();
        assert_eq!(rig.pump(), 0);
        host(rig);
    }
}

#[test]
fn an_old_frame_does_not_clear_the_decoder_of_a_later_keyframe() {
    // One that it has, and one that waits for room in it.
    for free in [9, 0] {
        let mut rig = Rig::playing();
        rig.frame();
        let old = rig.number;
        rig.codec.as_mut().unwrap().free = free;
        rig.lost_then().delta();
        rig.key();
        rig.frame_of(old);
        rig.step();
        rig.seconds(24);
        rig.after(1_000);
        rig.close(Why::Ending);
        assert_eq!(rig.step(), Action::End(Some(NO_FRAME)));
    }
}

// --- a decoder that goes mute --------------------------------------------------------------------

fn mute() -> Action {
    let outcome = Outcome::CodecFailed("no picture comes out of it".to_owned());
    assert_eq!(
        outcome.to_string(),
        "the video decoder failed: no picture comes out of it"
    );
    Action::End(Some(outcome))
}

/// Units at `every` ms, with a step after each, until the loop closes the codec: when that is, in
/// ms. `answer`: what the decoder does with a unit.
fn fed_until_closed(rig: &mut Rig, every: u64, mut answer: impl FnMut(&mut Rig)) -> Option<u64> {
    for at in (every..=60_000).step_by(every as usize) {
        rig.after(every);
        assert_eq!(rig.delta(), Fed::Queued);
        answer(rig);
        if rig.step() == Action::Close(Why::Ending) {
            rig.closed();
            return Some(at);
        }
    }
    None
}

#[test]
fn a_decoder_that_stops_in_mid_stream_ends_the_session_in_ten_seconds() {
    let mut rig = Rig::playing();
    rig.codec.as_mut().unwrap().free = 10_000;
    assert_eq!(
        fed_until_closed(&mut rig, 20, |rig| {
            rig.frame();
        }),
        None,
        "a frame for each unit"
    );
    // The connection's recovery changes nothing: units arrive.
    rig.facts.recovering = true;
    assert_eq!(
        fed_until_closed(&mut rig, 20, |_| ()),
        Some(17 * 20 + 10_000)
    );
    assert_eq!(rig.step(), mute());
    assert_eq!(rig.step(), Action::End(None));
}

#[test]
fn a_decoder_that_never_starts_ends_the_session_on_the_keyframes_asked_for() {
    // A static screen: nothing arrives but the answers.
    let mut rig = Rig::playing();
    let mut asked = 0;
    for tick in 1..=600 {
        match rig.after(100).step() {
            WAIT => {}
            WAIT_ASK => {
                asked += 1;
                rig.key();
            }
            action => {
                assert_eq!(action, Action::Close(Why::Ending));
                // The 17th unit after 8 s, seen by the next step, and 10 s from there.
                assert_eq!((asked, tick), (36, 181));
                rig.closed();
                assert_eq!(rig.step(), mute());
                return;
            }
        }
    }
    panic!("black for ever");
}

#[test]
fn a_decoder_that_takes_nothing_while_units_come_is_mute_too() {
    let mut rig = Rig::playing();
    rig.frame();
    rig.codec.as_mut().unwrap().free = 0;
    for tick in 0..60 * 50 {
        rig.after(20);
        let fed = rig.delta();
        let step = rig.step();
        if fed == DROP_ASK || step == WAIT_ASK {
            rig.key();
        }
        if step == Action::Close(Why::Ending) {
            rig.closed();
            assert_eq!(rig.step(), mute());
            assert!(tick < 11 * 50, "{tick}");
            return;
        }
    }
    panic!("frozen for ever");
}

#[test]
fn time_between_two_refusals_does_not_count_while_hidden() {
    // Refused, given up, hidden with nothing left to offer, and refused again when seen: that is
    // twenty moments without room, not twenty minutes and not twenty seconds.
    let mut rig = Rig::playing();
    rig.frame();
    rig.codec.as_mut().unwrap().free = 0;
    for _ in 0..20 {
        assert_eq!(rig.key(), Fed::Held);
        rig.lost_then().delta();
        rig.facts.visible = false;
        rig.step();
        rig.after(60_000).step();
        rig.facts.visible = true;
        let step = rig.after(20).step();
        assert!(matches!(step, Action::Wait { .. }), "{step:?}");
    }
}

#[test]
fn a_static_screen_with_a_frame_kept_is_healthy() {
    // The most a decoder may keep, on a screen where nothing moves: the answers push it out.
    let mut rig = Rig::playing();
    rig.codec.as_mut().unwrap().free = 10_000;
    let first = rig.number;
    let mut ticks = 0;
    while rig.video.owed {
        ticks += 1;
        assert!(ticks < 100, "no picture in 10 s");
        if rig.after(100).step() == WAIT_ASK {
            rig.key();
        }
        if rig.fed().len() > 16 {
            rig.frame_of(first);
        }
    }
    // An hour in which nothing is fed, with those frames still inside.
    for _ in 0..3_600 {
        assert_eq!(rig.after(1_000).step(), WAIT);
    }
    // Now and then something moves, and each unit pushes a frame out.
    for _ in 0..100 {
        rig.after(60_000);
        assert_eq!(rig.delta(), Fed::Queued);
        rig.frame_of(rig.number - 1);
        assert_eq!(rig.step(), WAIT);
    }
    // It keeps the next sixteen, however long they take and however long nothing follows.
    rig.frame();
    for _ in 0..16 {
        rig.after(60_000).delta();
        assert_eq!(rig.step(), WAIT);
    }
    for _ in 0..3_600 {
        assert_eq!(rig.after(1_000).step(), WAIT);
    }
    // The seventeenth is one too many, whether another follows or not.
    rig.delta();
    rig.step();
    assert_eq!(rig.seconds(9), WAIT);
    rig.after(999);
    assert_eq!(rig.step(), WAIT);
    rig.after(1);
    rig.close(Why::Ending);
    assert_eq!(rig.step(), mute());
}

#[test]
fn units_the_decoder_never_had_do_not_count() {
    let mut rig = Rig::playing();
    rig.frame();
    // Sixteen in it, no room for three more, and those are given up at the next.
    rig.codec.as_mut().unwrap().free = 16;
    for _ in 0..19 {
        rig.after(16).delta();
    }
    assert_eq!(rig.after(16).delta(), DROP_ASK);
    rig.codec.as_mut().unwrap().free = 9;
    for _ in 0..24 {
        rig.after(1_000);
        assert!(matches!(rig.step(), Action::Wait { .. }));
        assert_eq!(rig.pump(), 0);
    }
}

#[test]
fn a_decoder_without_room_for_one_unit_is_mute_after_ten_seconds() {
    // Frames shown, so no picture is owed; then one unit on a static screen, and no room for it.
    let mut rig = Rig::playing();
    rig.frame();
    rig.codec.as_mut().unwrap().free = 0;
    assert_eq!(rig.delta(), Fed::Held);
    for _ in 0..99 {
        assert_eq!(rig.after(100).step(), WAIT);
        assert_eq!(rig.pump(), 0);
    }
    // Not seen, so not counted.
    rig.facts.visible = false;
    rig.step();
    for _ in 0..600 {
        assert_eq!(rig.after(100).step(), WAIT);
        assert_eq!(rig.pump(), 0);
    }
    rig.facts.visible = true;
    rig.after(100).step();
    rig.pump();
    assert_eq!(rig.after(100).step(), WAIT);
    rig.pump();
    rig.close(Why::Ending);
    assert_eq!(rig.step(), mute());

    // One it takes after 9 s is a new start.
    let mut rig = Rig::playing();
    rig.frame();
    rig.codec.as_mut().unwrap().free = 0;
    rig.delta();
    for _ in 0..4 {
        for _ in 0..90 {
            assert_eq!(rig.after(100).step(), WAIT);
            assert_eq!(rig.pump(), 0);
        }
        rig.codec.as_mut().unwrap().free = 1;
        assert_eq!(rig.pump(), 1);
        rig.delta();
    }
}

#[test]
fn a_burst_is_no_time_and_an_unseen_decoder_is_not_judged() {
    let mut rig = Rig::playing();
    rig.frame();
    rig.codec.as_mut().unwrap().free = 10_000;
    for _ in 0..200 {
        rig.after(1).delta();
        assert_eq!(rig.step(), WAIT, "a fifth of a second");
    }
    rig.frame();
    rig.facts.visible = false;
    rig.step();
    assert_eq!(fed_until_closed(&mut rig, 20, |_| ()), None);
    // Seen again it has the whole time, but not twice: it stands still, and goes on.
    rig.facts.visible = true;
    rig.step();
    assert_eq!(rig.seconds(6), WAIT);
    rig.facts.visible = false;
    assert_eq!(rig.seconds(60), WAIT);
    rig.facts.visible = true;
    rig.step();
    assert_eq!(rig.seconds(3), WAIT);
    rig.after(1_000);
    rig.close(Why::Ending);
}

#[test]
fn an_answer_to_an_open_nobody_asked_for_changes_nothing() {
    for result in [Ok(()), Err("busy".to_owned())] {
        let mut rig = Rig::playing();
        for _ in 0..16 {
            rig.delta();
        }
        rig.step();
        assert_eq!(rig.seconds(9), WAIT_ASK);
        rig.video.opened(result, rig.now);
        assert_eq!(rig.video.phase(), Phase::Decoding);
        rig.after(1_000);
        rig.close(Why::Ending);
        assert_eq!(rig.step(), mute());
    }
    // Nor does it clear the decoder of a keyframe it has.
    let mut rig = Rig::playing();
    rig.step();
    assert_eq!(rig.seconds(24), WAIT_ASK);
    rig.video.opened(Ok(()), rig.now);
    rig.after(1_000);
    rig.close(Why::Ending);
    assert_eq!(rig.step(), Action::End(Some(NO_FRAME)));
}

#[test]
fn a_new_codec_is_not_blamed_for_the_last_one() {
    let mut rig = Rig::playing();
    rig.frame();
    rig.free = 10_000;
    for _ in 0..90 {
        rig.after(100).delta();
        rig.step();
    }
    rig.new_surface(2);
    rig.close(Why::SurfaceGone);
    rig.open();
    rig.key();
    // Its keyframe and sixteen more, though the last one had ninety.
    assert_eq!(
        fed_until_closed(&mut rig, 100, |_| ()),
        Some(1_600 + 10_000)
    );
}

#[test]
fn surfaces_that_come_and_go_do_not_hide_that_no_picture_comes() {
    let mut rig = Rig::playing();
    for generation in 2..100 {
        rig.after(1_000);
        if rig.step() == Action::Close(Why::Ending) {
            return;
        }
        rig.after(1_000).lose_surface();
        rig.close(Why::SurfaceGone);
        rig.step();
        rig.new_surface(generation);
        rig.open();
        rig.step();
    }
    panic!("black for ever");
}

// --- the whole rule ------------------------------------------------------------------------------

/// What is wrong with a decoder, and from when on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fault {
    None,
    /// It takes units and gives nothing.
    Mute,
    /// It has no room for units either.
    Full,
}

/// When a host answers a request for a keyframe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answers {
    AtOnce,
    /// After this many ms.
    Late(u64),
    Never,
}

/// A host at `rate` units a second, a decoder that keeps `keeps` frames, and a codec thread that
/// steps every 20 ms. Each codec takes `open` ms to open. What else happens:
///
/// - `hides`: the window is hidden from 20 s to 50 s;
/// - `recovers`: the connection recovers for 5 s in every 10 s;
/// - `moves`: another surface at 12 s;
/// - `refuses`: from 5 s on the decoder has no room for 4 s in every 8 s;
/// - `fault`, from `from` ms on.
#[derive(Debug, Clone, Copy)]
struct Session {
    rate: f64,
    keeps: usize,
    open: u64,
    answers: Answers,
    hides: bool,
    recovers: bool,
    moves: bool,
    refuses: bool,
    fault: Fault,
    from: u64,
}

/// How a session's decoding ended.
#[derive(Debug)]
struct GivenUp {
    /// ms since the start.
    at: u64,
    outcome: Outcome,
    /// Visible ms since the codec took more than any may keep, or refused a unit: what may be held
    /// against it.
    against: u64,
    /// Visible ms outside a recovery since a frame came out.
    black: u64,
}

impl Session {
    /// `None`: it still ran after two minutes.
    fn run(self) -> Option<GivenUp> {
        let mut rig = Rig::new();
        let (mut sent, mut given, mut fed_at_frame) = (0_u64, 0, 0);
        let (mut against, mut black, mut refusing) = (0, 0, false);
        let mut answer_at = Some(0);
        let mut opens_at = None;
        for at in (0..120_000).step_by(20) {
            rig.after(20);
            let visible = !(self.hides && (20_000..50_000).contains(&at));
            let recovering = self.recovers && at % 10_000 >= 5_000;
            rig.facts.visible = visible;
            rig.facts.recovering = recovering;
            if self.moves && at == 12_000 {
                rig.new_surface(2);
            }
            black += if visible && !recovering { 20 } else { 0 };
            let mut asked = false;
            // A request is answered between two units too.
            let due = (at as f64 * self.rate / 1_000.0) as u64 >= sent;
            let key = answer_at.is_some_and(|answer| at >= answer);
            if due || key {
                sent += u64::from(due);
                answer_at = answer_at.filter(|_| !key);
                let fed = if key { rig.key() } else { rig.delta() };
                asked |= fed == DROP_ASK;
            }
            let mut ended = None;
            if opens_at.is_none_or(|opens| at >= opens) {
                if opens_at.take().is_some() {
                    rig.free = usize::MAX;
                    rig.opened();
                    (given, fed_at_frame, against, refusing) = (0, 0, 0, false);
                }
                // The step comes before the output is looked at.
                match rig.step() {
                    Action::Wait { ask_keyframe } => asked |= ask_keyframe,
                    Action::Open { .. } => opens_at = Some(at + self.open),
                    Action::Close(Why::SurfaceGone) => rig.closed(),
                    Action::Close(why) => {
                        assert_eq!(why, Why::Ending, "{self:?}");
                        rig.closed();
                        ended = Some(rig.step());
                    }
                    end @ Action::End(_) => ended = Some(end),
                }
            }
            if let Some(end) = ended {
                let Action::End(Some(outcome)) = end else {
                    panic!("{self:?}: {end:?}");
                };
                return Some(GivenUp {
                    at,
                    outcome,
                    against,
                    black,
                });
            }
            if asked && answer_at.is_none() {
                answer_at = match self.answers {
                    Answers::AtOnce => Some(at),
                    Answers::Late(late) => Some(at + late),
                    Answers::Never => None,
                };
            }
            if rig.codec.is_none() {
                continue;
            }
            let faulty = self.fault != Fault::None && at >= self.from;
            let busy = self.refuses && at >= 5_000 && at % 8_000 < 4_000;
            let full = busy || (faulty && self.fault == Fault::Full);
            rig.codec.as_mut().unwrap().free = if full { 0 } else { usize::MAX };
            if rig.pump() > 0 {
                (refusing, against) = (false, 0);
            }
            refusing |= full && !rig.video.held.is_empty();
            while !faulty && rig.fed().len() - given > self.keeps {
                let number = rig.fed()[given];
                rig.frame_of(number);
                given += 1;
                fed_at_frame = rig.fed().len();
                (black, against, refusing) = (0, 0, false);
            }
            let overfull = rig.fed().len() - fed_at_frame > 16;
            against += if visible && (overfull || refusing) {
                20
            } else {
                0
            };
        }
        None
    }
}

const RATES: [f64; 9] = [0.5, 1.0, 1.6, 1.7, 2.0, 5.0, 15.0, 30.0, 60.0];
const ANSWERS: [Answers; 3] = [Answers::AtOnce, Answers::Late(1_500), Answers::Never];

/// Everything that may happen to a healthy decoder.
fn circumstances(rate: f64, keeps: usize) -> Vec<Session> {
    let mut all = Vec::new();
    for answers in ANSWERS {
        for (open, hides) in [(20, false), (450, true), (2_900, true)] {
            for bits in 0..8 {
                all.push(Session {
                    rate,
                    keeps,
                    open,
                    answers,
                    hides,
                    recovers: bits & 1 != 0,
                    moves: bits & 2 != 0,
                    refuses: bits & 4 != 0,
                    fault: Fault::None,
                    from: 0,
                });
            }
        }
    }
    all
}

#[test]
fn a_healthy_decoder_is_never_given_up() {
    let mut turn = 0;
    for keeps in 0..=16 {
        for rate in RATES {
            // All of it at the corners, and a different part of it everywhere else.
            let corner = [0, 16].contains(&keeps) && [0.5, 1.6, 60.0].contains(&rate);
            turn += 1;
            let sessions = circumstances(rate, keeps).into_iter().enumerate();
            for (_, session) in sessions.filter(|(i, _)| corner || i % 24 == turn % 24) {
                let Some(end) = session.run() else {
                    continue;
                };
                // Only a host that leaves requests open can end it, by a window black for 25 s.
                assert_ne!(session.answers, Answers::AtOnce, "{session:?}: {end:?}");
                let no_picture = matches!(end.outcome, Outcome::NoPicture { .. });
                assert!(no_picture && end.black >= 24_900, "{session:?}: {end:?}");
            }
        }
    }
}

#[test]
fn a_dead_decoder_is_always_given_up_in_time() {
    for session in RATES.into_iter().flat_map(|rate| circumstances(rate, 1)) {
        if session.refuses {
            continue;
        }
        for (fault, from) in [
            (Fault::Mute, 0),
            (Fault::Mute, 15_000),
            (Fault::Full, 5_000),
            (Fault::Full, 30_000),
        ] {
            let session = Session {
                fault,
                from,
                ..session
            };
            let end = session.run().unwrap_or_else(|| panic!("{session:?}"));
            // From the fault, or from the codec that opened after it.
            let begins = if session.moves {
                from.max(12_000)
            } else {
                from
            };
            // The time for 17 units and for one more to find no room; 1 s for the rounds between.
            let units = (18_000.0 / session.rate) as u64;
            let hidden = if session.hides { 30_000 } else { 0 };
            // A new codec begins with a keyframe it has to ask for.
            let answer = match session.answers {
                Answers::Late(late) => late,
                Answers::AtOnce | Answers::Never => 0,
            };
            let bound = begins + session.open + answer + units + hidden + 1_000;
            if Action::End(Some(end.outcome.clone())) == mute() {
                // The last refusal is up to one request old, and of the time between two of them
                // no more than a second counts.
                let limit = match (fault, session.answers) {
                    (Fault::Full, Answers::AtOnce) => 10_700,
                    (Fault::Full, _) => 25_000,
                    _ => 10_100,
                };
                assert!(
                    (9_900..=limit).contains(&end.against),
                    "{session:?}: {end:?}"
                );
                assert!(end.at <= bound + limit, "{session:?}: {end:?}");
            } else {
                // The host was slow or silent, or the second codec had to begin again.
                let slow = session.answers != Answers::AtOnce || session.moves;
                assert!(slow, "{session:?}: {end:?}");
                let no_picture = matches!(end.outcome, Outcome::NoPicture { .. });
                assert!(no_picture && end.black >= 24_900, "{session:?}: {end:?}");
                let recoveries = if session.recovers { 30_000 } else { 0 };
                assert!(
                    end.at <= bound + 25_000 + recoveries,
                    "{session:?}: {end:?}"
                );
            }
        }
    }
}

// --- lost units ----------------------------------------------------------------------------------

#[test]
fn nothing_goes_in_after_a_lost_unit_until_a_keyframe() {
    let mut rig = Rig::playing();
    rig.codec.as_mut().unwrap().free = 0;
    rig.delta();
    assert_eq!(rig.lost_then().delta(), DROP_ASK);
    assert_eq!(rig.video.dropped().overflow, 1);
    assert_eq!(rig.video.phase(), Phase::AwaitingKey);
    rig.codec.as_mut().unwrap().free = 9;
    assert_eq!(rig.pump(), 0);
    assert_eq!(rig.delta(), DROP);
    assert_eq!(
        rig.lost_then().key(),
        Fed::Queued,
        "it needs nothing before it"
    );
    assert_eq!(rig.delta(), Fed::Queued);
}

#[test]
fn leading_pictures_are_dropped_where_decoding_started() {
    let mut rig = Rig::new();
    rig.open_key();
    assert_eq!(rig.leading(), DROP);
    rig.open();
    rig.pump();
    assert_eq!(rig.leading(), DROP);
    assert_eq!(rig.delta(), Fed::Queued);
    assert_eq!(rig.video.dropped().leading, 2);
    // The next one follows on: what its leading pictures need was decoded.
    assert_eq!(rig.open_key(), Fed::Queued);
    assert_eq!(rig.leading(), Fed::Queued);
    // Not when something is missing before it,
    assert_eq!(rig.lost_then().open_key(), Fed::Queued);
    assert_eq!(rig.leading(), DROP);
    // when it ends a wait,
    rig.lost_then().delta();
    assert_eq!(rig.open_key(), Fed::Queued);
    assert_eq!(rig.leading(), DROP);
    // when it overtook what was held,
    rig.open_key();
    rig.codec.as_mut().unwrap().free = 0;
    rig.delta();
    rig.open_key();
    assert_eq!(rig.leading(), DROP);
    // or when another codec gets it.
    rig.codec.as_mut().unwrap().free = 9;
    rig.pump();
    assert_eq!(rig.key(), Fed::Queued);
    assert_eq!(rig.leading(), Fed::Queued, "of a keyframe that has none");
    rig.width = 1280;
    rig.open_key();
    assert_eq!(rig.leading(), DROP);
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
    assert_eq!(rig.video.phase(), Phase::Opening, "another one");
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
    rig.after(500);
    assert_eq!(rig.delta(), DROP, "the answer would find the old codec");
    rig.close(Why::NewFormat);
    rig.open();
    assert_eq!(rig.step(), WAIT_ASK);
}

#[test]
fn a_codec_being_closed_takes_nothing_and_its_errors_do_not_matter() {
    let mut rig = Rig::playing();
    rig.width = 1280;
    rig.key();
    rig.closing(Why::NewFormat);
    rig.width = 1920;
    assert_eq!(rig.key(), Fed::Held);
    assert_eq!(rig.pump(), 0);
    assert_eq!(rig.fed(), [1]);
    rig.video.failed(&"stopped under a call");
    rig.closed();
    rig.open();
    assert_eq!(rig.pump(), 1);
    assert_eq!(rig.video.dropped().failed, 0);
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
        pts_us: 1,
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
    rig.open();
    assert_eq!(size(&mut rig, 1920, 1080), picture);
    rig.video.stop();
    assert_eq!(rig.frame(), shown(false));
    assert_eq!(size(&mut rig, 1280, 720), Show::Nothing);
}

#[test]
fn a_frame_that_comes_out_late_goes_back_unseen() {
    let hidden = Show::Frame {
        index: 3,
        pts_us: 1,
        render: false,
    };
    let mut rig = Rig::playing();
    rig.abandon();
    assert_eq!(rig.frame(), hidden, "given up on");
    let mut rig = Rig::playing();
    rig.lose_surface();
    rig.closing(Why::SurfaceGone);
    assert_eq!(rig.frame(), hidden, "being closed");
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
    rig.close(Why::Ending);
    assert_eq!(rig.key(), DROP);
    assert_eq!(rig.step(), Action::End(Some(Outcome::Stopped)));
    assert_eq!(rig.step(), Action::End(None));
    assert_eq!(rig.key(), DROP);
    assert_eq!(rig.video.dropped(), before, "not counted");
    assert_eq!(rig.abandon(), None);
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
    rig.close(Why::Ending);
    assert_eq!(rig.step(), Action::End(Some(Outcome::Stopped)));
}

#[test]
fn a_codec_that_does_not_stop_is_reported_once() {
    let mut rig = Rig::playing();
    rig.lose_surface();
    assert_eq!(rig.step(), Action::Close(Why::SurfaceGone));
    rig.after(1_000);
    assert_eq!(rig.overdue(), None);
    rig.after(999);
    assert_eq!(rig.overdue(), None);
    rig.after(1);
    assert_eq!(rig.overdue(), Some(STUCK_CLOSING));
    assert_eq!(rig.overdue(), None);
    assert_eq!(rig.key(), DROP);
    // It comes back after all, to a surface.
    rig.closed();
    rig.new_surface(2);
    assert_eq!(rig.step(), Action::End(None));
}

#[test]
fn a_codec_that_does_not_open_is_reported_once() {
    let mut rig = Rig::new();
    rig.key();
    rig.opening();
    for _ in 0..2 {
        rig.after(1_000);
        assert_eq!(rig.overdue(), None);
    }
    rig.after(999);
    assert_eq!(rig.overdue(), None);
    rig.after(1);
    assert_eq!(rig.overdue(), Some(STUCK_OPENING));
    rig.opened();
    assert_eq!(rig.step(), Action::End(None), "with a codec to let go of");
}

#[test]
fn a_codec_thread_that_hangs_while_decoding_is_reported() {
    let mut rig = Rig::playing();
    for _ in 0..100 {
        rig.after(1_000);
        assert_eq!(rig.overdue(), None);
        rig.frame();
        rig.step();
    }
    for _ in 0..2 {
        rig.after(1_000);
        assert_eq!(rig.overdue(), None);
    }
    rig.after(1_000);
    assert_eq!(rig.overdue(), Some(STUCK_CLOSING));
}

#[test]
fn a_frozen_process_is_not_a_codec_that_hangs() {
    let mut rig = Rig::playing();
    rig.lose_surface();
    rig.closing(Why::SurfaceGone);
    rig.after(3_600_000);
    assert_eq!(rig.overdue(), None);
    rig.after(900);
    assert_eq!(rig.overdue(), None);
    rig.after(100);
    assert_eq!(rig.overdue(), Some(STUCK_CLOSING));
}

#[test]
fn an_idle_or_working_loop_is_never_overdue() {
    let mut rig = Rig::new();
    rig.after(60_000);
    assert_eq!(rig.overdue(), None);
    let mut rig = Rig::playing();
    rig.frame();
    rig.after(60_000);
    assert_eq!(rig.overdue(), None);
    assert_eq!(rig.step(), WAIT);
}

#[test]
fn a_teardown_that_waits_no_longer_gets_the_outcome() {
    assert_eq!(Rig::new().abandon(), Some(Outcome::Stopped));
    let mut rig = Rig::new();
    rig.key();
    rig.opening();
    assert_eq!(rig.abandon(), Some(STUCK_OPENING));
    let mut rig = Rig::playing();
    rig.video.stop();
    assert_eq!(rig.abandon(), Some(STUCK_CLOSING));
    assert_eq!(rig.abandon(), None);
    assert_eq!(rig.step(), Action::End(None));
    let mut rig = Rig::playing();
    rig.video.stop();
    rig.step();
    assert_eq!(rig.abandon(), Some(STUCK_CLOSING));
}

#[test]
fn the_session_after_a_stuck_codec_gets_a_new_one_or_words() {
    /// A session whose codec hangs on `target`, in a process with these left behind.
    fn stuck(left: &mut LeftBehind, target: u64) -> DecodeLoop {
        let mut rig = Rig::playing();
        rig.video = left.start(target).expect("a new codec");
        rig.codec = None;
        rig.new_surface(1);
        rig.facts.surface = Some(SurfaceId {
            target,
            generation: 4,
        });
        rig.step();
        rig.key();
        rig.open();
        rig.video.stop();
        assert!(rig.video.abandon(left).is_some());
        rig.video
    }
    let mut left = LeftBehind::default();
    let mut seventh = stuck(&mut left, 7);
    assert_eq!(left.start(7).unwrap_err(), Refusal::SurfaceTaken);
    let mut eighth = stuck(&mut left, 8);
    stuck(&mut left, 9);
    assert_eq!(left.start(10).unwrap_err(), Refusal::TooMany);
    seventh.let_go(&mut left);
    assert!(left.start(7).is_ok());
    assert!(left.start(10).is_ok());
    assert_eq!(left.start(8).unwrap_err(), Refusal::SurfaceTaken);
    // Its second call does not free what a later session left there.
    let _again = stuck(&mut left, 7);
    seventh.let_go(&mut left);
    assert_eq!(left.start(7).unwrap_err(), Refusal::SurfaceTaken);
    eighth.let_go(&mut left);
    assert!(left.start(8).is_ok());
}

#[test]
fn a_thread_that_ends_in_time_leaves_nothing_behind() {
    let mut rig = Rig::playing();
    rig.video.stop();
    rig.close(Why::Ending);
    // Between its codec and its last step.
    assert_eq!(rig.abandon(), Some(Outcome::Stopped));
    assert_eq!(rig.step(), Action::End(None));
    rig.let_go();
    assert!(rig.left.start(SURFACE.target).is_ok());
}

#[test]
fn every_end_but_a_stop_has_words_of_its_own() {
    let words = [
        Outcome::Stopped.to_string(),
        Outcome::NoSurface.to_string(),
        NO_KEYFRAME.to_string(),
        NO_FRAME.to_string(),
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

/// Where the codec thread is, inside the codec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Call {
    Open {
        width: u32,
    },
    Close,
    /// A call into the running codec.
    Running,
}

/// How a codec gives out what it is fed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Habit {
    AtOnce,
    /// Keeps its newest frames, this many, until more units come.
    Keeps(usize),
    Nothing,
    /// At once, and nothing from then on.
    StopsAt(Instant),
    /// At once, and then fails.
    FailsAt(Instant),
}

/// A session under a random schedule, with an adapter that keeps the contract of the module docs.
/// What must hold whatever happens is asserted where it happens.
struct World {
    rig: Rig,
    rng: Rng,
    /// The codec thread is inside this call until then; `None`: for ever.
    call: Option<(Call, Option<Instant>)>,
    habit: Habit,
    /// Of the units fed to the codec open now, how many came out.
    given: usize,
    /// The sender was asked, and answers its next unit with a keyframe.
    asked: bool,
    asked_at: Option<Instant>,
    /// What the shell shows and the engine does, which the thread sees at its next step.
    facts: Facts,
    generation: u64,
    offered: u64,
    queued: u64,
    stopped: bool,
    outcome: Option<Outcome>,
    /// The outcome was a decoder gone mute.
    mute: bool,
    /// The first unit whose picture, or a later one's, has to be seen.
    needed: u64,
    shown: u64,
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
            habit: Habit::AtOnce,
            given: 0,
            asked: false,
            asked_at: None,
            facts: rig.facts,
            generation: 1,
            offered: 0,
            queued: 0,
            stopped: false,
            outcome: None,
            mute: false,
            needed: 1,
            shown: 0,
            dark_since: None,
            last_tick: rig.now,
            rig,
        }
    }

    fn over(&self) -> bool {
        self.rig.video.phase() == Phase::Ended
    }

    fn end(&mut self, outcome: Outcome) {
        assert_eq!(self.outcome, None, "then {outcome:?}");
        let stuck = matches!(outcome, Outcome::CodecStuck { .. });
        if Action::End(Some(outcome.clone())) == mute() {
            let mute = matches!(self.habit, Habit::Nothing | Habit::StopsAt(_));
            assert!(mute, "{:?} is healthy", self.habit);
            self.mute = true;
        }
        assert_eq!(self.rig.left.start(SURFACE.target).is_err(), stuck);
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

    fn fed(&self) -> usize {
        self.rig.codec.as_ref().map_or(0, |codec| codec.fed.len())
    }

    fn offer(&mut self, key: bool) {
        let fed_before = self.fed();
        let barred = self.over()
            || (self.rig.video.awaiting_key && !key)
            || self.call.is_some_and(|(call, _)| call != Call::Running);
        let counted = !self.over();
        let fed = if key {
            self.asked = false;
            self.rig.key()
        } else {
            self.rig.delta()
        };
        if counted {
            self.offered += 1;
        } else {
            assert_eq!(fed, DROP);
        }
        if barred {
            assert_eq!(fed_before, self.fed(), "fed while it must not be");
        }
        self.queued += (self.fed() - fed_before) as u64;
        if let Fed::Dropped { ask_keyframe } = fed {
            self.needed = self.rig.number + 1;
            self.note_ask(ask_keyframe);
        }
        self.check();
    }

    fn check(&self) {
        if self.over() {
            return;
        }
        let video = &self.rig.video;
        assert!(video.held.len() <= 3 || video.backlog || !video.feeds());
        let Dropped {
            parked,
            awaiting_key,
            overflow,
            leading,
            failed,
        } = video.dropped();
        let dropped = parked + awaiting_key + overflow + leading + failed;
        let accounted = self.queued + dropped + video.held.len() as u64;
        assert_eq!(self.offered, accounted, "a unit unaccounted for");
    }

    fn until(&mut self, calm: bool) -> Option<Instant> {
        let now = self.rig.now;
        match self.rng.below(60) {
            0 if !calm => None,
            1..=9 if !calm => Some(now + ms(self.rng.below(5_000) as u64)),
            _ => Some(now + ms(self.rng.below(60) as u64)),
        }
    }

    /// The call the thread was in is over.
    fn answer(&mut self, call: Call, calm: bool) {
        match call {
            Call::Running => {}
            Call::Close => self.rig.closed(),
            Call::Open { .. } if !calm && self.rng.chance(4) => {
                self.rig.video.opened(Err("busy".to_owned()), self.rig.now);
            }
            Call::Open { width } => {
                let now = std::mem::replace(&mut self.rig.width, width);
                self.rig.opened();
                self.rig.width = now;
                self.given = 0;
                let late = ms(self.rng.below(2_000) as u64);
                self.habit = match self.rng.below(10) {
                    0 => Habit::Nothing,
                    1 => Habit::FailsAt(self.rig.now + late),
                    2 => Habit::StopsAt(self.rig.now + late),
                    3 | 4 => Habit::Keeps(1),
                    5 | 6 => Habit::Keeps(1 + self.rng.below(16)),
                    _ => Habit::AtOnce,
                };
            }
        }
        self.check();
    }

    /// One round of the codec thread, unless it is inside the codec. `calm`: no call into the
    /// codec hangs or is refused any more; its habit stays.
    fn thread(&mut self, calm: bool) {
        if let Some((call, until)) = self.call {
            if until.is_none_or(|until| until > self.rig.now) {
                return;
            }
            self.call = None;
            self.answer(call, calm);
        }
        self.rig.facts = self.facts;
        let action = self.rig.step();
        self.check();
        match action {
            Action::Wait { ask_keyframe } => {
                self.note_ask(ask_keyframe);
                self.decode(calm);
            }
            Action::Open { on, format } => {
                assert!(!self.over());
                assert_eq!(Some(on), self.facts.surface);
                assert!(self.rig.codec.is_none());
                let call = Call::Open {
                    width: format.width,
                };
                self.call = Some((call, self.until(calm)));
            }
            Action::Close(_) => {
                assert!(self.rig.codec.is_some());
                // What it did not give out is lost, and so is what the surface showed.
                let held = self.rig.video.held.front();
                self.needed = held.map_or(self.rig.number + 1, |unit| unit.pts_us as u64);
                self.call = Some((Call::Close, self.until(calm)));
            }
            Action::End(outcome) => {
                match outcome {
                    Some(outcome) => self.end(outcome),
                    None => assert!(self.outcome.is_some()),
                }
                self.rig.let_go();
                assert!(self.rig.left.start(SURFACE.target).is_ok());
            }
        }
        let dark = self.facts.visible && self.facts.surface.is_none() && self.rig.video.heard;
        if !dark || self.over() || self.call.is_some() {
            self.dark_since = None;
        } else {
            let now = self.rig.now;
            let since = *self.dark_since.get_or_insert(now);
            assert!(now - since < ms(5_000), "parked for ever");
        }
    }

    /// Between two steps with a codec open: feed it, wait for its output, show it.
    fn decode(&mut self, calm: bool) {
        let Some(codec) = self.rig.codec.as_mut() else {
            return;
        };
        if calm {
            codec.broken = false;
            codec.free = 9;
        }
        let before = codec.fed.len();
        let taken = self.rig.video.pump(codec, self.rig.now);
        assert_eq!(codec.fed.len() - before, taken);
        self.queued += taken as u64;
        self.check();
        // What happens while it waits for the output comes before the output.
        if !calm {
            match self.rng.below(3_000) {
                0 => self.stop(),
                1..=3 => self.call = Some((Call::Running, self.until(false))),
                _ => {}
            }
        }
        let ready = match self.habit {
            Habit::AtOnce => self.fed(),
            Habit::Keeps(frames) => self.fed().saturating_sub(frames),
            Habit::StopsAt(at) if self.rig.now >= at => 0,
            Habit::StopsAt(_) => self.fed(),
            Habit::Nothing => 0,
            Habit::FailsAt(at) if self.rig.now >= at => {
                self.rig.video.failed(&"dequeue");
                0
            }
            Habit::FailsAt(_) => self.fed(),
        };
        if self.given < ready {
            let number = self.rig.fed()[self.given];
            let index = self.given;
            self.given += 1;
            let frame = Output::Frame {
                index,
                pts_us: number as i64,
            };
            let show = self.rig.video.output(frame, self.rig.now);
            let back = Show::Frame {
                index,
                pts_us: number as i64,
                render: !self.stopped,
            };
            assert_eq!(show, back);
            if !self.stopped {
                self.shown = number;
            }
        }
        self.check();
    }

    fn stop(&mut self) {
        self.rig.video.stop();
        self.stopped = true;
    }

    fn statistics(&mut self) {
        if self.rig.now - self.last_tick >= ms(1_000) {
            self.last_tick = self.rig.now;
            if let Some(outcome) = self.rig.overdue() {
                self.end(outcome);
            }
        }
    }

    fn anything(&mut self) {
        let gap = match self.rng.below(200) {
            0 => self.rng.below(1_000),
            _ => self.rng.below(17),
        };
        self.rig.after(gap as u64);
        match self.rng.below(200) {
            0..=59 => {
                if self.rng.chance(150) {
                    self.rig.width = [1280, 1920, 2560][self.rng.below(3)];
                }
                // A change of size comes with a keyframe; so does a request, mostly.
                let format = self.rig.video.format.as_ref();
                let new_size = format.is_some_and(|format| format.width != self.rig.width);
                let key = new_size || self.rng.chance(100) || (self.asked && self.rng.chance(3));
                if self.rng.chance(60) {
                    self.rig.lost_then();
                }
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
            121 => self.rig.video.failed(&"late"),
            122 => self.facts.surface = None,
            123..=125 => self.surface_comes(),
            126 => self.facts.visible = !self.facts.visible,
            127 if self.rng.chance(12) => self.stop(),
            128 => self.facts.recovering = !self.facts.recovering,
            129 => {
                self.rig.video.asked(self.rig.now);
                self.asked_at = Some(self.rig.now);
            }
            _ => self.thread(false),
        }
        self.statistics();
        self.check();
    }

    fn surface_comes(&mut self) {
        self.generation += 1;
        self.facts.surface = Some(SurfaceId {
            generation: self.generation,
            ..SURFACE
        });
    }

    /// The newest picture there can be is on the surface there is.
    fn seen(&self) -> bool {
        self.shown >= self.needed
            && self.call.is_none()
            && self.rig.codec.is_some()
            && self.rig.facts == self.facts
            && self.rig.video.held.is_empty()
    }

    /// Up to 40 s in which nothing new goes wrong, and a sender that sends only what it is asked
    /// for, if that. Until the picture is seen or the outcome is there.
    fn calm(&mut self, deaf: bool) {
        for _ in 0..2_000 {
            self.rig.after(20);
            self.thread(true);
            self.statistics();
            if self.asked && !deaf && !self.over() {
                self.offer(true);
            }
            if self.outcome.is_some() || self.seen() {
                return;
            }
        }
    }
}

#[test]
fn in_any_order_every_loss_ends_in_a_picture_or_an_outcome() {
    let mut seen = [0; 9];
    for seed in 1..=3_000 {
        let mut world = World::new(seed);
        for _ in 0..seed as usize % 1_500 {
            world.anything();
        }
        let deaf = world.rng.chance(5);
        match seed % 3 {
            // The surface stays: a picture again, though no unit comes unasked.
            0 => {
                if world.facts.surface.is_none() {
                    world.surface_comes();
                }
                world.facts.visible = true;
                world.facts.recovering = false;
                world.calm(deaf);
                let heard = world.rig.video.heard;
                let picture = world.seen();
                assert!(picture || world.outcome.is_some() || !heard, "seed {seed}");
                seen[0] += usize::from(picture);
                // A codec that keeps a frame, or a host that answers, is no reason to give up.
                match world.outcome {
                    Some(NO_KEYFRAME) => assert!(deaf, "seed {seed}"),
                    Some(NO_FRAME) => assert!(deaf, "seed {seed}"),
                    _ => {}
                }
            }
            // It never comes back, and the window is there.
            1 => {
                world.facts.surface = None;
                world.facts.visible = true;
                world.calm(deaf);
                let heard = world.rig.video.heard;
                assert!(world.outcome.is_some() || !heard, "seed {seed}");
            }
            _ => {
                world.stop();
                world.calm(deaf);
                assert!(world.outcome.is_some(), "seed {seed}");
            }
        }
        match world.outcome {
            Some(Outcome::Stopped) => seen[1] += 1,
            Some(Outcome::NoSurface) => seen[2] += 1,
            Some(Outcome::CodecFailed(_)) if world.mute => seen[8] += 1,
            Some(Outcome::CodecFailed(_)) => seen[3] += 1,
            Some(Outcome::CodecStuck { opening: true, .. }) => seen[4] += 1,
            Some(Outcome::CodecStuck { opening: false, .. }) => seen[5] += 1,
            Some(NO_KEYFRAME) => seen[6] += 1,
            Some(NO_FRAME) => seen[7] += 1,
            None => continue,
        }
        // Whatever the end was, nothing comes after it.
        assert_eq!(world.rig.key(), DROP);
        assert_eq!(world.rig.abandon(), None);
        assert_eq!(world.rig.step(), Action::End(None));
    }
    assert!(seen.iter().all(|times| *times >= 3), "{seen:?}");
}
