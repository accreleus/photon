//! What a process knows of the device's decoders, and how it comes to know it. A session cannot start
//! before one is chosen, so the asking has an end; and an end that came too early must not be taken
//! for a device that decodes nothing.
//!
//! [`AndroidDecoders`] is kept for the life of the process. An occasion (the capability report, a new
//! session) takes the [`AndroidQuestion`] that is open, if there is one, asks it with no lock held,
//! and hands the [`AndroidChoice`] back.
//!
//! - **[`CHOICE_LIMIT`] for the whole question**, both codecs and the list included. H.264, which the
//!   protocol cannot do without, is asked first.
//! - **Each codec by itself keeps the decoder it had** until another one gives a picture.
//! - **"Failed" is not "open".** A codec that ran out of time, or whose decoder was cut short, is asked
//!   again at the next occasion. So is one whose candidates all said no while it has no decoder, which
//!   may have been the moment (another app that held the hardware): H.264 until there is one, H.265
//!   [`MISSING_AFTER`] times, for many devices have none and each time costs a session's start.
//! - **A decoder that hangs** keeps a thread, and perhaps the hardware. The process does not open it
//!   that way again. The other way, with the `low-latency` key or without it, comes after all others:
//!   it may be the only decoder there is. After [`MAX_HUNG`] hangs no decoder is asked any more, and
//!   each codec stays with what it has. A list that cannot be read in time counts as one.
//! - **Between two sessions** the open question is asked now and then without an occasion
//!   ([`AndroidDecoders::ask_again`]), for the server knows only what the last report said.
//! - **H.264 is reported while it may still be found** ([`AndroidDecode::h264_floor`]). The server
//!   offers nothing to a device without it, and the session's own start, which asks once more, would
//!   never come. If that finds none, the session ends with its own words ([`AndroidDecoders::cannot`]).
//!   The report says that there is none once the device lists none that could do, or two decoders hang,
//!   or the candidates still say no at the last of those looks. If that one is cut short, or there are no
//!   such looks because a decoder hangs, [`MISSING_AFTER`] occasions without a decoder are the end. Every
//!   start of a session begins the pause before the next look again, so whoever presses Play more often
//!   than that keeps the floor.
//! - **A mark** ([`AndroidDecoders::mark`]) puts a way of opening a decoder last: it was proved, and
//!   then failed in a session. It lasts until the process ends. It never takes a decoder away: with no
//!   better one it is asked, and claimed, again.

use super::{
    AndroidAttempt, AndroidCodecClaim, AndroidDecode, AndroidDecoderInfo, AndroidProof,
    AndroidProofResult, AndroidWay, Codec, MAX_PROOFS,
};
use crate::timing::{Duration, Instant};

/// How long choosing the decoders may take in all. Within what signaling gives a session to begin.
pub const CHOICE_LIMIT: Duration = Duration::from_secs(10);

/// How long one decoder has to open and to decode a fixture.
pub const PROOF_LIMIT: Duration = Duration::from_secs(5);

/// A decoder that had this long and gave no answer hangs. One that had less was cut short.
const HANGS_AFTER: Duration = Duration::from_secs(3);

/// Hangs before a process asks no more.
pub const MAX_HUNG: usize = 2;

/// Stands for the device's list among what hangs. No decoder has this name.
const THE_LIST: &str = "the list of decoders";

/// H.265 is missing once its candidates have said no this many times while there was one for H.264. And
/// H.264 once it was not found this many times after the last look without an occasion.
const MISSING_AFTER: u32 = 3;

/// How long a question has been open before it is asked without an occasion, the first time in a
/// process, the second and the last.
const AGAIN_AFTER: [Duration; 3] = [
    Duration::from_secs(30),
    Duration::from_secs(120),
    Duration::from_secs(600),
];

/// What asking for one codec's decoder came to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Answer {
    Proved(AndroidCodecClaim),
    /// Every candidate was asked and none gave a picture, or there is none that may be asked.
    Failed,
    /// Not all were asked, or one was cut short.
    #[default]
    Open,
}

/// What is to be asked now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidQuestion {
    h264: bool,
    hevc: bool,
    marked: Vec<AndroidWay>,
    hung: Vec<AndroidWay>,
    marks: u64,
}

/// What came of it. A codec that was not asked for is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidChoice {
    h264: Answer,
    hevc: Answer,
    /// What hung now.
    hung: Vec<AndroidWay>,
    marks: u64,
    /// The best proof that a decoder for H.264 is listed for. `None`: the list was not read.
    h264_listed: Option<Option<AndroidProof>>,
}

/// Why a stream's codec cannot be decoded, for the person.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AndroidCannot {
    /// This build cannot, and will not at the next try either. To be read after the codec's name.
    Build(&'static str),
    /// It could, and no decoder of the device was proved. That may have been the moment, so it is worth
    /// another try.
    Device(&'static str),
}

impl AndroidQuestion {
    /// The list did not come, and was `waited` for: nothing is known, and all of it is asked again.
    pub fn unread(self, waited: Duration) -> AndroidChoice {
        let hangs = waited >= HANGS_AFTER;
        AndroidChoice {
            h264: Answer::Open,
            hevc: Answer::Open,
            hung: Vec::from_iter(hangs.then(|| (THE_LIST.to_string(), false))),
            marks: self.marks,
            h264_listed: None,
        }
    }

    /// Ask the decoders in `listed`, one after another: `prove` gets each attempt and how long it may
    /// take, and the first that gives a picture is chosen. `from`: when the choice began, before the
    /// list was read. The order is in the documentation of the module above; software decoders count
    /// only if `software_allowed`.
    pub fn ask(
        self,
        listed: &[AndroidDecoderInfo],
        software_allowed: bool,
        from: Instant,
        mut now: impl FnMut() -> Instant,
        mut prove: impl FnMut(AndroidAttempt<'_>, Duration) -> AndroidProofResult,
    ) -> AndroidChoice {
        let mut hung = self.hung.clone();
        let known_to_hang = hung.len();
        let candidates = |codec: Codec| {
            listed
                .iter()
                .filter(|decoder| decoder.hardware || software_allowed)
                .flat_map(move |decoder| {
                    let attempts = decoder.attempts(codec);
                    attempts.map(move |(place, attempt)| (place, attempt, decoder))
                })
        };
        let mut pick = |codec: Codec| {
            let mut asked = Vec::new();
            let mut answer = Answer::Failed;
            loop {
                // The first of the least, so the system's order where the place is the same. Looked for
                // again each time, for a hang changes the places.
                let next = candidates(codec)
                    .filter(|(_, attempt, _)| {
                        let limit = MAX_PROOFS - usize::from(attempt.low_latency);
                        let way = attempt.way();
                        !hung.contains(&way) && !asked.contains(&way) && asked.len() < limit
                    })
                    .min_by_key(|(place, attempt, _)| {
                        let hangs = hung.iter().any(|(name, _)| name == attempt.decoder);
                        (hangs, self.marked.contains(&attempt.way()), *place)
                    });
                let Some((_, attempt, decoder)) = next else {
                    return answer;
                };
                let left = CHOICE_LIMIT.saturating_sub(now().saturating_duration_since(from));
                if left.is_zero() || hung.len() >= MAX_HUNG {
                    return Answer::Open;
                }
                asked.push(attempt.way());
                let time = left.min(PROOF_LIMIT);
                match prove(attempt, time) {
                    AndroidProofResult::Picture => {
                        return Answer::Proved(decoder.claim(codec, attempt));
                    }
                    AndroidProofResult::NoAnswer if time >= HANGS_AFTER => {
                        hung.push(attempt.way());
                    }
                    AndroidProofResult::NoAnswer => answer = Answer::Open,
                    AndroidProofResult::NotConfigured
                    | AndroidProofResult::NotStarted
                    | AndroidProofResult::NoPicture => {}
                }
            }
        };
        let mut wanted = |wanted: bool, codec| {
            if wanted {
                pick(codec)
            } else {
                Answer::Open
            }
        };
        let h264 = wanted(self.h264, Codec::H264);
        let hevc = wanted(self.hevc, Codec::Hevc);
        let best = candidates(Codec::H264).min_by_key(|(place, ..)| *place);
        AndroidChoice {
            h264,
            hevc,
            hung: hung.split_off(known_to_hang),
            marks: self.marks,
            // No device has an empty list, so that one was not read either.
            h264_listed: (!listed.is_empty()).then(|| best.map(|(_, attempt, _)| attempt.proof)),
        }
    }
}

/// What the process knows. `Default`: nothing yet.
#[derive(Debug, Default)]
pub struct AndroidDecoders {
    kept: AndroidDecode,
    /// Each codec has its answer.
    h264_answered: bool,
    hevc_answered: bool,
    marked: Vec<AndroidWay>,
    marks: u64,
    hung: Vec<AndroidWay>,
    /// Of H.264 and H.265, those whose last question ended before every candidate had said no.
    cut_short: [bool; 2],
    /// [`AndroidChoice::h264_listed`], of the last list that was read.
    h264_listed: Option<Option<AndroidProof>>,
    /// How often H.265's candidates have all said no.
    hevc_failed: u32,
    /// How often H.264 was not found since there are no more looks without an occasion.
    h264_missed: u32,
    /// Of [`AGAIN_AFTER`], how many are used up.
    asked_again: usize,
    /// When [`AndroidDecoders::ask_again`] first saw the question open as it is now.
    open_since: Option<Instant>,
}

impl AndroidDecoders {
    /// The decoders to use, and to report.
    pub fn kept(&self) -> &AndroidDecode {
        &self.kept
    }

    /// What [`AndroidDecode::h264_floor`] is now.
    fn floor(&self) -> Option<AndroidProof> {
        let not_all_said_no = self.cut_short[0] || !self.hung.is_empty();
        let may_be_found = self.hung.len() < MAX_HUNG
            && (self.looks_left() || not_all_said_no && self.h264_missed < MISSING_AFTER);
        // Before a list was read, the least there is to claim.
        let listed = self.h264_listed.unwrap_or(Some(AndroidProof::H264At720));
        listed.filter(|_| self.kept.h264.is_none() && may_be_found)
    }

    /// Whether there will be a look without an occasion ([`AndroidDecoders::ask_again`]).
    fn looks_left(&self) -> bool {
        self.asked_again < AGAIN_AFTER.len() && self.hung.is_empty()
    }

    /// Why the stream's codec cannot be decoded, if it cannot. `hevc`: `None` for a codec that Android's
    /// engine does not decode at all. `parts`: this build has the pipeline's elements for the codec.
    pub fn cannot(&self, hevc: Option<bool>, parts: bool) -> Option<AndroidCannot> {
        let hevc = match hevc {
            None => return Some(AndroidCannot::Build("is not decoded on Android")),
            Some(_) if !parts => return Some(AndroidCannot::Build("has no parts in this build")),
            Some(hevc) => hevc,
        };
        let claim = if hevc {
            &self.kept.hevc
        } else {
            &self.kept.h264
        };
        claim
            .is_none()
            .then(|| AndroidCannot::Device(self.why_none(hevc)))
    }

    /// Why there is no decoder for a codec, for the person.
    fn why_none(&self, hevc: bool) -> &'static str {
        if self.hung.len() >= MAX_HUNG {
            "the video decoders of this device do not respond; restarting the app may help"
        } else if self.cut_short[usize::from(hevc)] {
            "the video decoders of this device did not answer in time; trying again may help"
        } else if !self.hung.is_empty() {
            "a video decoder of this device does not respond; restarting the app may help"
        } else {
            "no video decoder of this device decoded the test picture"
        }
    }

    /// What is to be asked at this occasion. `None`: everything has its answer, or nobody is asked any
    /// more.
    pub fn question(&self) -> Option<AndroidQuestion> {
        self.is_open().then(|| AndroidQuestion {
            h264: !self.h264_answered,
            hevc: !self.hevc_answered,
            marked: self.marked.clone(),
            hung: self.hung.clone(),
            marks: self.marks,
        })
    }

    fn is_open(&self) -> bool {
        !(self.h264_answered && self.hevc_answered) && self.hung.len() < MAX_HUNG
    }

    /// Whether it is time to ask the open question without an occasion. The worker looks every few
    /// seconds while there is no session. `true` uses up one of [`AGAIN_AFTER`]. Not while the app is off
    /// the screen, when another one may have the decoder: then at the first look after its return. Never
    /// once a decoder hangs: its thread is still in it, and what it holds may be what the others lack.
    pub fn ask_again(&mut self, now: Instant, on_screen: bool) -> bool {
        let Some(pause) = AGAIN_AFTER.get(self.asked_again) else {
            return false;
        };
        if !self.is_open() || !self.hung.is_empty() {
            return false;
        }
        let since = *self.open_since.get_or_insert(now);
        let due = on_screen && now.saturating_duration_since(since) >= *pause;
        self.asked_again += usize::from(due);
        due
    }

    /// `way` was proved, and then failed in a session: at the next occasion both codecs are asked for
    /// once more, with this way after all others.
    pub fn mark(&mut self, way: AndroidWay) {
        if !self.marked.contains(&way) {
            self.marked.push(way);
        }
        self.marks += 1;
        self.open_since = None;
        (self.h264_answered, self.hevc_answered) = (false, false);
    }

    /// The answer to a [`AndroidDecoders::question`].
    pub fn learn(&mut self, choice: AndroidChoice) {
        self.hung.extend(choice.hung);
        self.h264_listed = choice.h264_listed.or(self.h264_listed);
        // One that was not asked for has a decoder, or was missing for good, and nobody reads this.
        self.cut_short = [&choice.h264, &choice.hevc].map(|answer| *answer == Answer::Open);
        self.open_since = None;
        // A mark that came while the decoders were asked is not in this answer.
        let current = choice.marks == self.marks;
        let take = |answer: Answer, kept: &mut Option<AndroidCodecClaim>, answered: &mut bool| {
            *answered |= current && answer != Answer::Open;
            if let Answer::Proved(claim) = answer {
                *kept = Some(claim);
            }
        };
        let kept = &mut self.kept;
        let hevc_failed = choice.hevc == Answer::Failed;
        take(choice.h264, &mut kept.h264, &mut self.h264_answered);
        take(choice.hevc, &mut kept.hevc, &mut self.hevc_answered);
        // With no decoder, "failed" is an answer only for H.265, and only in the end.
        self.h264_answered &= self.kept.h264.is_some();
        self.hevc_failed += u32::from(hevc_failed && self.kept.h264.is_some());
        self.hevc_answered &= self.kept.hevc.is_some() || self.hevc_failed >= MISSING_AFTER;
        self.h264_missed += u32::from(self.kept.h264.is_none() && !self.looks_left());
        self.kept.h264_floor = self.floor();
    }
}

#[cfg(test)]
mod tests {
    use super::super::AndroidProofResult::{NoAnswer, NoPicture, Picture};
    use super::super::AndroidSizeSupport;
    use super::*;

    const AVC: &str = "video/avc";
    const HEVC: &str = "video/hevc";
    const NOTHING: [Option<(&str, bool)>; 2] = [None, None];

    fn decoder(name: &str, mime: &str) -> AndroidDecoderInfo {
        AndroidDecoderInfo {
            name: name.to_string(),
            canonical_name: None,
            mime: mime.to_string(),
            hardware: true,
            sizes: [AndroidSizeSupport {
                size: true,
                at_60: true,
            }; 2],
            low_latency: false,
            profiles: Vec::new(),
            ten_bit: false,
        }
    }

    /// Two decoders for each codec.
    fn two_each() -> Vec<AndroidDecoderInfo> {
        vec![
            decoder("avc.1", AVC),
            decoder("avc.2", AVC),
            decoder("hevc.1", HEVC),
            decoder("hevc.2", HEVC),
        ]
    }

    fn way(name: &str) -> AndroidWay {
        (name.to_string(), false)
    }

    /// A process with a clock of its own.
    struct Process {
        known: AndroidDecoders,
        now: Instant,
        /// Of the last occasion: who was asked, and with how many milliseconds.
        asked: Vec<(String, u64)>,
    }

    impl Process {
        fn new() -> Self {
            Process {
                known: AndroidDecoders::default(),
                now: Instant::now(),
                asked: Vec::new(),
            }
        }

        /// One occasion. `prove` says how a decoder answers and how many milliseconds that takes; one
        /// that does not answer takes all it has.
        fn ask(
            &mut self,
            listed: &[AndroidDecoderInfo],
            prove: impl Fn(&str) -> (AndroidProofResult, u64),
        ) {
            self.ask_after(0, listed, prove);
        }

        /// The same, with `list` milliseconds for reading the list.
        fn ask_after(
            &mut self,
            list: u64,
            listed: &[AndroidDecoderInfo],
            prove: impl Fn(&str) -> (AndroidProofResult, u64),
        ) {
            self.asked.clear();
            let Some(question) = self.known.question() else {
                return;
            };
            let from = self.now;
            let now = std::cell::Cell::new(from + Duration::from_millis(list));
            let asked = &mut self.asked;
            let choice = question.ask(
                listed,
                false,
                from,
                || now.get(),
                |attempt, time| {
                    asked.push((attempt.decoder.to_string(), time.as_millis() as u64));
                    let (result, took) = prove(attempt.decoder);
                    let took = Duration::from_millis(took);
                    let (result, took) = if result == NoAnswer || took > time {
                        (NoAnswer, time)
                    } else {
                        (result, took)
                    };
                    now.set(now.get() + took);
                    result
                },
            );
            assert!(now.get() - from <= CHOICE_LIMIT.max(Duration::from_millis(list)));
            self.now = now.get();
            self.known.learn(choice);
        }

        fn names(&self) -> Vec<&str> {
            self.asked.iter().map(|(name, _)| name.as_str()).collect()
        }

        /// The decoders kept, H.264's first.
        fn kept(&self) -> [Option<(&str, bool)>; 2] {
            let AndroidDecode { h264, hevc, .. } = self.known.kept();
            [h264, hevc].map(|claim| {
                claim
                    .as_ref()
                    .map(|claim| (claim.decoder.as_str(), claim.low_latency))
            })
        }
    }

    fn kept<'a>(h264: &'a str, hevc: &'a str) -> [Option<(&'a str, bool)>; 2] {
        [h264, hevc].map(|name| (!name.is_empty()).then_some((name, false)))
    }

    #[test]
    fn an_answered_question_is_not_asked_again() {
        let mut process = Process::new();
        process.ask(&two_each(), |_| (Picture, 200));
        assert_eq!(process.names(), ["avc.1", "hevc.1"], "H.264 first");
        assert_eq!(process.kept(), kept("avc.1", "hevc.1"));
        assert_eq!(process.known.question(), None);
    }

    /// Its decoders may have been in use, so it is asked for again; but not at the start of every
    /// session of a device that has none.
    #[test]
    fn h265_that_seems_to_be_missing_is_asked_for_three_times() {
        let only_h264 = |name: &str| {
            let result = if name.starts_with("avc") {
                Picture
            } else {
                NoPicture
            };
            (result, 200)
        };
        let mut process = Process::new();
        process.ask(&two_each(), only_h264);
        assert_eq!(process.kept(), kept("avc.1", ""));
        process.ask(&two_each(), only_h264);
        assert_eq!(
            process.names(),
            ["hevc.1", "hevc.2"],
            "H.264 has its answer"
        );
        process.ask(&two_each(), only_h264);
        assert_eq!(process.known.question(), None);
        // One that comes free in time is found.
        let mut process = Process::new();
        process.ask(&two_each(), only_h264);
        process.ask(&two_each(), only_h264);
        process.ask(&two_each(), |_| (Picture, 200));
        assert_eq!(process.kept(), kept("avc.1", "hevc.1"));
        assert_eq!(process.known.question(), None);
    }

    #[test]
    fn a_device_that_seems_to_have_no_decoder_is_asked_again() {
        let mut process = Process::new();
        for _ in 0..3 {
            process.ask(&two_each(), |_| (NoPicture, 200));
            assert_eq!(process.asked.len(), 4);
            assert_eq!(process.kept(), NOTHING);
        }
        process.ask(&two_each(), |_| (Picture, 200));
        assert_eq!(process.kept(), kept("avc.1", "hevc.1"));
    }

    // --- the time -------------------------------------------------------------------------------

    /// In the first choice of a process, with nothing known: the device is not one without decoders.
    #[test]
    fn time_that_runs_out_in_the_first_choice_leaves_it_open() {
        let mut process = Process::new();
        // The list itself took almost all of it.
        process.ask_after(9_000, &two_each(), |_| (Picture, 1_500));
        assert_eq!(process.asked, [("avc.1".to_string(), 1_000)]);
        assert_eq!(process.kept(), NOTHING);
        // Cut short, so nobody hangs, and all are asked at the next occasion.
        process.ask(&two_each(), |_| (Picture, 1_500));
        assert_eq!(process.names(), ["avc.1", "hevc.1"]);
        assert_eq!(process.kept(), kept("avc.1", "hevc.1"));
        // No proof starts once it is over.
        let mut process = Process::new();
        process.ask_after(10_000, &two_each(), |_| (Picture, 0));
        assert!(process.asked.is_empty());
        assert!(process.known.question().is_some());
    }

    /// In a later choice, with a decoder known: it stays, and the question stays open.
    #[test]
    fn time_that_runs_out_in_a_later_choice_keeps_what_there_was() {
        let mut process = Process::new();
        process.ask(&two_each(), |_| (Picture, 200));
        process.known.mark(way("avc.1"));
        process.ask_after(10_000, &two_each(), |_| (Picture, 200));
        assert!(process.asked.is_empty());
        assert_eq!(process.kept(), kept("avc.1", "hevc.1"));
        process.ask(&two_each(), |_| (Picture, 200));
        assert_eq!(process.kept(), kept("avc.2", "hevc.1"));
        assert_eq!(process.known.question(), None);
    }

    /// Between the two codecs: H.264 has its answer, and H.265 alone is asked for next time.
    #[test]
    fn time_that_runs_out_after_h264_leaves_h265_open() {
        let mut process = Process::new();
        process.ask_after(6_000, &two_each(), |name| {
            let result = if name == "avc.1" { NoPicture } else { Picture };
            (result, 2_000)
        });
        assert_eq!(process.names(), ["avc.1", "avc.2"]);
        assert_eq!(process.kept(), kept("avc.2", ""));
        process.ask(&two_each(), |_| (Picture, 200));
        assert_eq!(process.names(), ["hevc.1"]);
        assert_eq!(process.kept(), kept("avc.2", "hevc.1"));
        assert_eq!(process.known.question(), None);
    }

    #[test]
    fn a_proof_gets_no_more_than_its_limit_and_what_is_left() {
        let mut process = Process::new();
        process.ask_after(1_000, &two_each(), |_| (NoPicture, 3_000));
        let times: Vec<u64> = process.asked.iter().map(|(_, time)| *time).collect();
        assert_eq!(times, [5_000, 5_000, 3_000], "and none for the fourth");
    }

    // --- hangs ----------------------------------------------------------------------------------

    #[test]
    fn after_two_that_hang_nobody_is_asked_any_more() {
        let mut process = Process::new();
        process.ask(&two_each(), |name| match name {
            "avc.1" => (NoAnswer, 0),
            _ => (Picture, 200),
        });
        assert_eq!(process.names(), ["avc.1", "avc.2", "hevc.1"]);
        assert_eq!(process.kept(), kept("avc.2", "hevc.1"));
        // The second one, in another choice: counted for the process.
        process.known.mark(way("avc.2"));
        process.ask(&two_each(), |_| (NoAnswer, 0));
        assert_eq!(
            process.names(),
            ["avc.2"],
            "the first one is not asked again"
        );
        let why = process.known.why_none(false);
        assert!(why.contains("do not respond; restarting"), "{why}");
        assert_eq!(process.kept(), kept("avc.2", "hevc.1"));
        assert_eq!(process.known.question(), None);
        // A mark does not open it again, and takes nothing away.
        process.known.mark(way("hevc.1"));
        process.ask(&two_each(), |_| (Picture, 200));
        assert!(process.asked.is_empty());
        assert_eq!(process.kept(), kept("avc.2", "hevc.1"));
    }

    /// Two in the first choice take all of its time. Nothing is known then, and nobody is asked.
    #[test]
    fn a_choice_with_two_that_hang_still_ends_in_time() {
        let mut process = Process::new();
        process.ask(&two_each(), |_| (NoAnswer, 0));
        assert_eq!(process.names(), ["avc.1", "avc.2"]);
        assert_eq!((process.kept(), process.known.question()), (NOTHING, None));
    }

    /// Many phones have one hardware decoder, and it may hang with the `low-latency` key alone. Without
    /// the key it comes after all others, also after those that failed in a session.
    #[test]
    fn a_decoder_that_hangs_one_way_is_opened_the_other_way_last() {
        let mut listed = two_each();
        listed[0].low_latency = true;
        let alone = [listed[0].clone()];
        let key = std::cell::Cell::new(true);
        // It is asked with the key first.
        let hangs_with_the_key = |name: &str| match name {
            "avc.1" if key.replace(false) => (NoAnswer, 0),
            "avc.2" => (NoPicture, 200),
            _ => (Picture, 200),
        };
        let mut process = Process::new();
        process.ask(&alone, hangs_with_the_key);
        assert_eq!(process.names(), ["avc.1", "avc.1"]);
        assert_eq!(process.kept(), kept("avc.1", ""), "without the key");

        let mut process = Process::new();
        process.known.mark(way("avc.2"));
        key.set(true);
        process.ask(&listed, hangs_with_the_key);
        assert_eq!(process.names(), ["avc.1", "avc.2", "avc.1", "hevc.1"]);
        assert_eq!(process.kept(), kept("avc.1", "hevc.1"));
        // The way it hangs is not tried in a later choice either.
        process.known.mark(way("avc.1"));
        process.ask(&listed, |_| (NoPicture, 200));
        assert_eq!(process.names(), ["avc.2", "avc.1", "hevc.1", "hevc.2"]);

        // It hangs both ways: that is the second time, and the last.
        let mut process = Process::new();
        process.ask(&alone, |_| (NoAnswer, 0));
        assert_eq!(process.names(), ["avc.1", "avc.1"]);
        assert_eq!((process.kept(), process.known.question()), (NOTHING, None));
    }

    /// Too little time was left to tell a slow decoder from one that hangs, or that says no.
    #[test]
    fn a_decoder_that_was_cut_short_is_asked_again_and_does_not_count_as_hanging() {
        let listed = [decoder("avc.1", AVC), decoder("hevc.1", HEVC)];
        let mut process = Process::new();
        process.ask_after(8_000, &listed, |name| match name {
            "avc.1" => (Picture, 200),
            _ => (NoAnswer, 0),
        });
        for _ in 0..4 {
            assert_eq!(process.kept(), kept("avc.1", ""));
            process.ask_after(8_000, &listed, |_| (NoAnswer, 0));
            assert_eq!(process.asked, [("hevc.1".to_string(), 2_000)]);
        }
        process.ask(&listed, |_| (Picture, 200));
        assert_eq!(process.kept(), kept("avc.1", "hevc.1"));
        assert_eq!(process.known.question(), None);
    }

    // --- without an occasion --------------------------------------------------------------------

    /// The looks of `seconds`, two seconds apart, that say it is time to ask.
    fn looks(process: &mut Process, seconds: u64) -> Vec<u64> {
        let from = process.now;
        let looks = (0..=seconds).step_by(2);
        let due = looks.filter(|at| {
            process
                .known
                .ask_again(from + Duration::from_secs(*at), true)
        });
        let due = due.collect();
        process.now = from + Duration::from_secs(seconds);
        due
    }

    #[test]
    fn an_open_question_is_asked_again_three_times_with_growing_pauses() {
        let mut process = Process::new();
        for pause in [30, 120, 600] {
            process.ask(&two_each(), |_| (NoPicture, 200));
            assert_eq!(looks(&mut process, pause), [pause]);
        }
        process.ask(&two_each(), |_| (NoPicture, 200));
        assert!(looks(&mut process, 7_200).is_empty(), "no fourth time");
        // An occasion still asks.
        assert!(process.known.question().is_some());
    }

    #[test]
    fn a_settled_question_is_not_asked_again() {
        let mut process = Process::new();
        process.ask(&two_each(), |_| (Picture, 200));
        assert!(looks(&mut process, 3_600).is_empty());
        // The pause counts from the end of the session in which a decoder failed.
        process.known.mark(way("avc.1"));
        assert_eq!(looks(&mut process, 30), [30]);
    }

    /// An occasion in between starts the pause over: a session that has just asked is not followed by
    /// the same proofs at once.
    #[test]
    fn the_pause_counts_from_the_last_time_it_was_asked() {
        let mut process = Process::new();
        process.ask(&two_each(), |_| (NoPicture, 200));
        assert!(looks(&mut process, 28).is_empty());
        process.ask(&two_each(), |_| (NoPicture, 200));
        assert_eq!(looks(&mut process, 40), [30]);
    }

    /// A look with the app behind another one would use up a pause for an answer that means little.
    #[test]
    fn nobody_is_asked_again_while_the_app_is_off_the_screen() {
        let mut process = Process::new();
        process.ask(&two_each(), |_| (NoPicture, 200));
        let from = process.now;
        let mut at = |seconds, on_screen| {
            let now = from + Duration::from_secs(seconds);
            process.known.ask_again(now, on_screen)
        };
        assert!(!at(0, true));
        assert!(!at(30, false));
        assert!(!at(7_200, false));
        assert!(at(7_202, true), "at once after the return");
        assert_eq!(process.known.asked_again, 1);
    }

    #[test]
    fn nobody_is_asked_again_while_a_decoder_hangs() {
        let mut process = Process::new();
        process.ask(&two_each(), |name| match name {
            "avc.1" => (NoAnswer, 0),
            _ => (NoPicture, 200),
        });
        assert!(process.known.question().is_some());
        assert!(looks(&mut process, 3_600).is_empty());
    }

    // --- H.264 while there is none --------------------------------------------------------------

    fn floor(process: &Process) -> Option<AndroidProof> {
        process.known.kept().h264_floor
    }

    /// A slow start of the app, or another app that has the hardware: the host still offers a
    /// session, whose start asks again.
    #[test]
    fn h264_is_reported_while_it_may_still_be_found() {
        for (list, answer) in [(10_000, Picture), (0, NoPicture), (0, NoAnswer)] {
            let mut process = Process::new();
            process.ask_after(list, &two_each(), |name| match name {
                "avc.1" => (answer, 200),
                _ => (NoPicture, 200),
            });
            assert_eq!(process.kept(), NOTHING);
            assert_eq!(
                floor(&process),
                Some(AndroidProof::H264At1080),
                "{answer:?}"
            );
            process.ask(&two_each(), |name| match name {
                "avc.2" => (Picture, 200),
                _ => (NoPicture, 200),
            });
            assert_eq!(process.kept()[0], Some(("avc.2", false)));
            assert_eq!(floor(&process), None, "it has one");
        }
        // What the decoders are listed for, and the least before they are known.
        let mut small = two_each();
        for decoder in &mut small {
            decoder.sizes[0] = AndroidSizeSupport::default();
        }
        let mut process = Process::new();
        process.ask(&small, |_| (NoPicture, 200));
        assert_eq!(floor(&process), Some(AndroidProof::H264At720));
        let mut process = Process::new();
        process.ask(&[], |_| (NoPicture, 200));
        assert_eq!(floor(&process), Some(AndroidProof::H264At720), "no list");
    }

    #[test]
    fn a_device_without_h264_is_reported_as_one_in_the_end() {
        // It lists none that could do, so there is nobody to ask.
        let mut process = Process::new();
        process.ask(&[decoder("hevc.1", HEVC)], |_| (Picture, 200));
        assert_eq!(process.kept(), kept("", "hevc.1"));
        assert_eq!(floor(&process), None);
        // All of them say no, up to the last look between sessions. Those at sessions do not count.
        let mut process = Process::new();
        for pause in [30, 120, 600] {
            for _ in 0..5 {
                process.ask(&two_each(), |_| (NoPicture, 200));
                assert!(floor(&process).is_some(), "before {pause}");
            }
            looks(&mut process, pause);
        }
        // The last look, cut short: a session may still find it.
        process.ask_after(10_000, &two_each(), |_| (Picture, 200));
        assert!(floor(&process).is_some());
        process.ask(&two_each(), |_| (NoPicture, 200));
        assert_eq!(floor(&process), None);
        // Two hang.
        let mut process = Process::new();
        process.ask(&two_each(), |_| (NoAnswer, 0));
        assert_eq!(floor(&process), None);
        // One hangs, so there are no looks between sessions: the sign-in and two sessions.
        let mut process = Process::new();
        for left in [true, true, false] {
            process.ask(&two_each(), |name| match name {
                "avc.1" => (NoAnswer, 0),
                _ => (NoPicture, 200),
            });
            assert!(looks(&mut process, 3_600).is_empty());
            assert_eq!(floor(&process).is_some(), left);
        }
        let why = process.known.why_none(false);
        assert!(why.contains("does not respond; restarting"), "{why}");
        // Always cut short, the last look too: that one and two sessions.
        let mut process = Process::new();
        for pause in [30, 120, 600] {
            process.ask_after(10_000, &two_each(), |_| (Picture, 200));
            assert_eq!(looks(&mut process, pause), [pause]);
        }
        for left in [true, true, false] {
            process.ask_after(10_000, &two_each(), |_| (Picture, 200));
            assert_eq!(floor(&process).is_some(), left);
        }
        // Whoever asks and finds one still has it.
        process.ask(&two_each(), |_| (Picture, 200));
        assert_eq!(process.kept(), kept("avc.1", "hevc.1"));
    }

    /// What another try cannot change is told from what it may.
    #[test]
    fn only_a_missing_decoder_is_worth_another_try() {
        use AndroidCannot::{Build, Device};
        let mut process = Process::new();
        process.ask(&two_each(), |_| (NoPicture, 200));
        for proved in [false, true] {
            // AV1, and a build without the elements: whatever the decoders are.
            for parts in [false, true] {
                let av1 = process.known.cannot(None, parts);
                assert_eq!(av1, Some(Build("is not decoded on Android")));
            }
            for hevc in [false, true] {
                let without = process.known.cannot(Some(hevc), false);
                assert_eq!(without, Some(Build("has no parts in this build")));
                let why = Device(process.known.why_none(hevc));
                let with = process.known.cannot(Some(hevc), true);
                assert_eq!(with, (!proved).then_some(why), "hevc: {hevc}");
            }
            process.ask(&two_each(), |_| (Picture, 200));
        }
        // One codec's decoder is not the other's.
        let mut process = Process::new();
        process.ask(&two_each()[..2], |_| (Picture, 200));
        assert_eq!(process.known.cannot(Some(false), true), None);
        let why = Device("no video decoder of this device decoded the test picture");
        assert_eq!(process.known.cannot(Some(true), true), Some(why));
        // Nor its words: H.264 took all the time there was.
        let mut process = Process::new();
        process.ask_after(9_800, &two_each(), |_| (Picture, 200));
        assert_eq!(process.known.cannot(Some(false), true), None);
        let why = "the video decoders of this device did not answer in time; trying again may help";
        assert_eq!(process.known.cannot(Some(true), true), Some(Device(why)));
    }

    #[test]
    fn the_words_say_what_it_was() {
        let mut process = Process::new();
        process.ask_after(10_000, &two_each(), |_| (Picture, 200));
        for hevc in [false, true] {
            let why = process.known.why_none(hevc);
            assert!(why.contains("not answer in time"), "{why}");
        }
        process.ask(&two_each(), |_| (NoPicture, 200));
        for hevc in [false, true] {
            let why = process.known.why_none(hevc);
            assert!(why.contains("the test picture"), "{why}");
        }
        // H.265 has its answer, and is not asked for when H.264 is.
        let mut process = Process::new();
        for _ in 0..4 {
            process.ask(&two_each()[..2], |_| (Picture, 200));
        }
        let why = process.known.why_none(true);
        assert!(why.contains("the test picture"), "{why}");
    }

    /// The list is Java's, and may hang as a decoder does.
    #[test]
    fn a_list_that_does_not_come_leaves_everything_open_and_counts_as_a_hang() {
        let mut process = Process::new();
        let mut unread = |millis| {
            let question = process.known.question().unwrap();
            let choice = question.unread(Duration::from_millis(millis));
            process.known.learn(choice);
            (
                process.known.question().is_some(),
                floor(&process).is_some(),
            )
        };
        assert_eq!(unread(500), (true, true), "cut short");
        assert_eq!(unread(500), (true, true));
        assert_eq!(unread(5_000), (true, true));
        assert_eq!(unread(5_000), (false, false));
    }

    // --- marks ----------------------------------------------------------------------------------

    /// One hardware decoder, and it failed in a session: the next one still has video.
    #[test]
    fn the_only_decoder_is_asked_and_claimed_again_though_it_is_marked() {
        let only = [decoder("only", AVC)];
        let mut process = Process::new();
        process.ask(&only, |_| (Picture, 200));
        for _ in 0..3 {
            process.known.mark(way("only"));
            process.ask(&only, |_| (Picture, 200));
            assert_eq!(process.names(), ["only"]);
            assert_eq!(process.kept(), kept("only", ""));
        }
        // Even one that is not proved this time: it was, and there is no other.
        process.known.mark(way("only"));
        process.ask(&only, |_| (NoPicture, 200));
        assert_eq!(process.kept(), kept("only", ""));
    }

    #[test]
    fn a_marked_way_comes_after_all_others_and_the_other_codec_stays() {
        let mut process = Process::new();
        process.ask(&two_each(), |_| (Picture, 200));
        process.known.mark(way("avc.1"));
        process.ask(&two_each(), |_| (Picture, 200));
        assert_eq!(process.kept(), kept("avc.2", "hevc.1"));
        process.known.mark(way("avc.2"));
        process.ask(&two_each(), |_| (Picture, 200));
        assert_eq!(process.kept(), kept("avc.1", "hevc.1"), "both: as listed");
    }

    /// A session ends while the report is being made: the answer is of before the mark.
    #[test]
    fn a_mark_during_the_question_keeps_it_open() {
        let mut process = Process::new();
        let question = process.known.question().unwrap();
        process.known.mark(way("avc.1"));
        let now = process.now;
        let choice = question.ask(&two_each(), false, now, || now, |_, _| Picture);
        process.known.learn(choice);
        assert_eq!(process.kept(), kept("avc.1", "hevc.1"));
        process.ask(&two_each(), |_| (Picture, 200));
        assert_eq!(process.kept(), kept("avc.2", "hevc.1"));
        assert_eq!(process.known.question(), None);
    }
}
