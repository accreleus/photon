use std::collections::VecDeque;

use super::*;

const HERE: SoundPlace = SoundPlace::Here;
const AWAY: SoundPlace = SoundPlace::Away;
const TAKEN: SoundPlace = SoundPlace::Taken;

fn stream(session: u128, playing: bool) -> Option<StreamSound> {
    Some(StreamSound {
        session: Some(Uuid::from_u128(session)),
        launch: 1,
        playing,
    })
}

/// A system that answers as told, else grants, and notes what it was asked.
#[derive(Default)]
struct System {
    answers: Mutex<VecDeque<Answer>>,
    calls: Mutex<Vec<Call>>,
}

impl FocusApi for System {
    fn ask(&self, request: i32) -> Answer {
        self.calls.lock().unwrap().push(Call::Ask(request));
        let next = self.answers.lock().unwrap().pop_front();
        next.unwrap_or(Answer::Granted)
    }
    fn give_back(&self) {
        self.calls.lock().unwrap().push(Call::GiveBack);
    }
}

fn focus(answers: &[Answer]) -> (Arc<System>, FocusAudio) {
    let system = Arc::new(System {
        answers: Mutex::new(answers.iter().copied().collect()),
        calls: Mutex::default(),
    });
    let audio = FocusAudio::new(Arc::clone(&system) as Arc<dyn FocusApi>);
    (system, audio)
}

/// The calls since the last look.
fn calls(system: &System) -> Vec<Call> {
    std::mem::take(&mut *system.calls.lock().unwrap())
}

const GAIN: i32 = 1;
const LOSS: i32 = -1;
const LOSS_TRANSIENT: i32 = -2;
const CAN_DUCK: i32 = -3;

#[test]
fn the_focus_is_asked_for_when_a_stream_plays_and_given_back_when_it_ends() {
    let (system, audio) = focus(&[]);
    assert_eq!(audio.follow_stream(None, true, 0), HERE);
    assert_eq!(audio.follow_stream(stream(1, false), true, 0), HERE);
    assert!(calls(&system).is_empty(), "nothing plays yet");
    assert_eq!(audio.follow_stream(stream(1, true), true, 0), HERE);
    assert_eq!(calls(&system), [Call::Ask(1)]);
    // A quick switch, or a drop that core recovers from: the same stream.
    for playing in [true, false, true] {
        audio.follow_stream(stream(1, playing), true, 60_000);
    }
    assert!(calls(&system).is_empty());
    audio.follow_stream(None, true, 60_000);
    assert_eq!(calls(&system), [Call::GiveBack]);
    audio.follow_stream(None, true, 60_000);
    assert!(calls(&system).is_empty(), "given back once");
}

#[test]
fn a_loss_for_a_while_ends_by_itself() {
    let (system, audio) = focus(&[]);
    audio.follow_stream(stream(1, true), true, 0);
    calls(&system);
    audio.changed(1, LOSS_TRANSIENT);
    for (now, in_front) in [(0, true), (60_000, false), (120_000, true)] {
        assert_eq!(audio.follow_stream(stream(1, true), in_front, now), AWAY);
    }
    audio.changed(1, GAIN);
    assert_eq!(audio.follow_stream(stream(1, true), false, 130_000), HERE);
    assert!(calls(&system).is_empty(), "nothing was asked for meanwhile");
}

#[test]
fn after_a_loss_for_good_only_a_press_asks_again() {
    let (system, audio) = focus(&[]);
    audio.follow_stream(stream(1, true), true, 0);
    calls(&system);
    audio.changed(1, LOSS);
    // Nor a drop that core recovers from, nor the app's return to the front.
    for (now, playing, in_front) in [
        (0, true, true),
        (60_000, false, false),
        (90_000, true, true),
    ] {
        assert_eq!(
            audio.follow_stream(stream(1, playing), in_front, now),
            TAKEN
        );
    }
    assert!(calls(&system).is_empty());
    audio.take_sound_back(90_000);
    assert_eq!(calls(&system), [Call::Ask(2)]);
    assert_eq!(audio.follow_stream(stream(1, true), true, 90_000), HERE);
}

#[test]
fn a_press_that_fails_after_a_loss_for_good_can_be_made_again() {
    let (system, audio) = focus(&[Answer::Granted, Answer::Failed, Answer::Granted]);
    audio.follow_stream(stream(1, true), true, 0);
    audio.changed(1, LOSS);
    assert_eq!(audio.take_sound_back(0), TAKEN);
    calls(&system);
    assert_eq!(audio.follow_stream(stream(1, true), true, 60_000), TAKEN);
    assert!(calls(&system).is_empty(), "no retry by itself");
    assert_eq!(audio.take_sound_back(60_000), HERE);
    assert_eq!(calls(&system), [Call::Ask(3)]);
    assert_eq!(audio.follow_stream(stream(1, true), true, 60_000), HERE);
}

/// During a call or a voice chat. The request that was lost for a while stays in force when the new one
/// fails, so the sound still comes by itself.
#[test]
fn a_press_during_a_loss_for_a_while_loses_nothing() {
    for (answer, place, in_force, over) in [
        (Answer::Failed, AWAY, 1, 2),
        (Answer::Delayed, AWAY, 2, 1),
        (Answer::Granted, HERE, 2, 1),
    ] {
        let (system, audio) = focus(&[Answer::Granted, answer]);
        audio.follow_stream(stream(1, true), true, 0);
        audio.changed(1, LOSS_TRANSIENT);
        assert_eq!(audio.take_sound_back(0), place, "{answer:?}");
        assert_eq!(calls(&system), [Call::Ask(1), Call::Ask(2)]);
        audio.changed(over, if place == HERE { LOSS } else { GAIN });
        assert_eq!(audio.follow_stream(stream(1, true), true, 60_000), place);
        audio.changed(in_force, GAIN);
        assert_eq!(audio.follow_stream(stream(1, true), true, 60_000), HERE);
        assert!(calls(&system).is_empty(), "nothing by itself: {answer:?}");
    }
}

/// A stream that lost the sound for a while, and a press that has no answer yet.
fn pressed() -> AudioFocus {
    let mut rules = AudioFocus::default();
    rules.follow(stream(1, true), true, 0);
    rules.answered(1, Answer::Granted, 0);
    rules.changed(1, Change::LostForAWhile);
    assert_eq!(rules.take_back(), Some(Call::Ask(2)));
    rules
}

#[test]
fn a_press_asks_nothing_while_the_one_before_has_no_answer() {
    let mut rules = pressed();
    assert_eq!(rules.take_back(), None);
    rules.answered(2, Answer::Failed, 0);
    assert_eq!(rules.take_back(), Some(Call::Ask(3)));
}

#[test]
fn two_presses_that_fail_still_leave_the_first_request_in_force() {
    let mut rules = pressed();
    rules.answered(2, Answer::Failed, 0);
    assert_eq!(rules.take_back(), Some(Call::Ask(3)));
    rules.answered(3, Answer::Failed, 0);
    assert_eq!(rules.place(), AWAY);
    rules.changed(2, Change::Gained);
    assert_eq!(rules.place(), AWAY, "request 2 failed");
    rules.changed(1, Change::Gained);
    assert_eq!(rules.place(), HERE);
}

/// The request before is lost for good while the press is being answered, to the new one or to another
/// app: the answer says which.
#[test]
fn a_loss_that_comes_while_a_press_is_answered_leaves_the_word_to_the_answer() {
    for (answer, place) in [
        (Answer::Granted, HERE),
        (Answer::Delayed, TAKEN),
        (Answer::Failed, TAKEN),
    ] {
        let mut rules = pressed();
        rules.changed(1, Change::Lost);
        rules.answered(2, answer, 0);
        assert_eq!(rules.place(), place, "{answer:?}");
        if answer == Answer::Delayed {
            rules.changed(2, Change::Gained);
            assert_eq!(rules.place(), HERE);
        }
    }
}

/// The call ends while the press is being answered.
#[test]
fn a_gain_that_comes_while_a_press_is_answered_is_not_lost() {
    for (answer, place) in [
        (Answer::Failed, HERE),
        (Answer::Granted, HERE),
        (Answer::Delayed, AWAY),
    ] {
        let mut rules = pressed();
        rules.changed(1, Change::Gained);
        rules.answered(2, answer, 0);
        assert_eq!(rules.place(), place, "{answer:?}");
    }
}

#[test]
fn a_press_makes_a_new_request_while_one_is_delayed_and_the_old_ones_words_are_nobodys() {
    let (system, audio) = focus(&[Answer::Granted, Answer::Delayed, Answer::Delayed]);
    audio.follow_stream(stream(1, true), true, 0);
    audio.changed(1, LOSS);
    audio.take_sound_back(0);
    assert_eq!(audio.follow_stream(stream(1, true), true, 0), TAKEN);
    audio.take_sound_back(0);
    assert_eq!(calls(&system), [Call::Ask(1), Call::Ask(2), Call::Ask(3)]);
    audio.changed(2, GAIN);
    assert_eq!(
        audio.follow_stream(stream(1, true), true, 0),
        TAKEN,
        "request 2 was replaced"
    );
    audio.changed(3, GAIN);
    assert_eq!(audio.follow_stream(stream(1, true), true, 0), HERE);
    audio.changed(2, LOSS);
    assert_eq!(audio.follow_stream(stream(1, true), true, 0), HERE);
}

#[test]
fn a_press_makes_a_new_request_while_a_retry_waits_and_none_with_the_focus() {
    let (system, audio) = focus(&[Answer::Failed]);
    audio.take_sound_back(0);
    assert!(calls(&system).is_empty(), "no stream");
    audio.follow_stream(stream(1, true), true, 0);
    audio.take_sound_back(0);
    assert_eq!(calls(&system), [Call::Ask(1), Call::Ask(2)]);
    audio.take_sound_back(0);
    assert!(calls(&system).is_empty(), "it is here");
}

#[test]
fn a_locked_focus_is_silent_until_it_comes() {
    let (system, audio) = focus(&[Answer::Delayed]);
    assert_eq!(audio.follow_stream(stream(1, true), true, 0), AWAY);
    assert_eq!(audio.follow_stream(stream(1, true), true, 60_000), AWAY);
    assert_eq!(calls(&system), [Call::Ask(1)], "asked once");
    audio.changed(1, GAIN);
    assert_eq!(audio.follow_stream(stream(1, true), true, 60_000), HERE);
}

/// The seconds at which a stream that starts at 0 asks, looked at ten times a second.
fn asked_at(system: &System, audio: &FocusAudio, from_ms: u64, to_ms: u64) -> Vec<u64> {
    let mut at = Vec::new();
    for now in (from_ms..to_ms).step_by(100) {
        assert_eq!(audio.follow_stream(stream(1, true), true, now), HERE);
        for call in calls(system) {
            assert!(matches!(call, Call::Ask(_)));
            at.push(now);
        }
    }
    at
}

#[test]
fn a_refused_stream_is_heard_and_asks_five_times_more() {
    let (system, audio) = focus(&[Answer::Failed; 20]);
    assert_eq!(
        asked_at(&system, &audio, 0, 120_000),
        [0, 1_000, 3_000, 6_000, 10_000, 15_000]
    );
    // In front again: from the beginning.
    assert_eq!(audio.follow_stream(stream(1, true), false, 120_000), HERE);
    assert!(calls(&system).is_empty());
    assert_eq!(
        asked_at(&system, &audio, 121_000, 240_000),
        [121_000, 122_000, 124_000, 127_000, 131_000, 136_000]
    );
}

#[test]
fn the_retries_end_with_a_grant_a_loss_and_the_stream() {
    let failed = Answer::Failed;
    let (system, audio) = focus(&[failed, Answer::Granted]);
    assert_eq!(asked_at(&system, &audio, 0, 60_000), [0, 1_000]);
    // Granted late, though the answer was no; and lost.
    for (word, place) in [(GAIN, HERE), (LOSS, TAKEN), (LOSS_TRANSIENT, AWAY)] {
        let (system, audio) = focus(&[failed; 9]);
        audio.follow_stream(stream(1, true), true, 0);
        audio.changed(1, word);
        calls(&system);
        for now in [1_000, 60_000] {
            assert_eq!(audio.follow_stream(stream(1, true), true, now), place);
        }
        assert!(calls(&system).is_empty(), "after {word}");
    }
    // The end of the stream, which the app's stop is too: the model follows none off screen.
    let (system, audio) = focus(&[failed; 9]);
    audio.follow_stream(stream(1, true), true, 0);
    calls(&system);
    for now in [1_000, 60_000] {
        audio.follow_stream(None, false, now);
    }
    assert_eq!(calls(&system), [Call::GiveBack]);
}

/// A refusal is heard, a delay is not: a stream that was refused goes silent when a later request is
/// put off, until it is granted.
#[test]
fn a_retry_that_is_delayed_silences_the_stream_until_the_grant() {
    let (_, audio) = focus(&[Answer::Failed, Answer::Delayed]);
    assert_eq!(audio.follow_stream(stream(1, true), true, 0), HERE);
    assert_eq!(audio.follow_stream(stream(1, true), true, 1_000), AWAY);
    assert_eq!(audio.follow_stream(stream(1, true), true, 60_000), AWAY);
    audio.changed(2, GAIN);
    assert_eq!(audio.follow_stream(stream(1, true), true, 60_000), HERE);
}

#[test]
fn ducking_is_the_systems() {
    let (_, audio) = focus(&[]);
    audio.follow_stream(stream(1, true), true, 0);
    audio.changed(1, CAN_DUCK);
    assert_eq!(audio.follow_stream(stream(1, true), true, 0), HERE);
    audio.changed(1, LOSS_TRANSIENT);
    audio.changed(1, CAN_DUCK);
    assert_eq!(audio.follow_stream(stream(1, true), true, 0), AWAY);
}

#[test]
fn a_stream_that_ends_silent_leaves_nothing_to_the_next() {
    for lost in [LOSS, LOSS_TRANSIENT] {
        let (system, audio) = focus(&[]);
        audio.follow_stream(stream(1, true), true, 0);
        audio.changed(1, lost);
        assert_eq!(audio.follow_stream(None, true, 0), HERE);
        assert_eq!(calls(&system), [Call::Ask(1), Call::GiveBack]);
        audio.changed(1, lost);
        assert_eq!(audio.follow_stream(stream(2, false), true, 0), HERE);
        assert_eq!(audio.follow_stream(stream(2, true), true, 0), HERE);
        audio.changed(1, lost);
        assert_eq!(audio.follow_stream(stream(2, true), true, 0), HERE);
        assert_eq!(calls(&system), [Call::Ask(2)]);
        // Replaced with nothing in between: given back, then asked for anew.
        for _ in 0..2 {
            assert_eq!(audio.follow_stream(stream(3, true), true, 0), HERE);
        }
        assert_eq!(calls(&system), [Call::GiveBack, Call::Ask(3)]);
    }
}

/// The system may say more of a request before its answer is taken in: that is the newer word.
#[test]
fn a_word_that_overtakes_the_answer_stands() {
    for (word, answer, place) in [
        (Change::Gained, Answer::Delayed, HERE),
        (Change::Lost, Answer::Granted, TAKEN),
        (Change::LostForAWhile, Answer::Granted, AWAY),
    ] {
        let mut rules = AudioFocus::default();
        assert_eq!(rules.follow(stream(1, true), true, 0), Some(Call::Ask(1)));
        rules.changed(1, word);
        rules.answered(1, answer, 0);
        assert_eq!(rules.place(), place, "{word:?}, then {answer:?}");
    }
}

#[test]
fn androids_numbers() {
    use Answer::*;
    for (number, answer) in [(0, Failed), (1, Granted), (2, Delayed), (-1, Failed)] {
        assert_eq!(Answer::from_android(number), answer);
    }
    for (number, change) in [
        (GAIN, Some(Change::Gained)),
        (LOSS, Some(Change::Lost)),
        (LOSS_TRANSIENT, Some(Change::LostForAWhile)),
        (CAN_DUCK, None),
        (0, None),
    ] {
        assert_eq!(Change::from_android(number), change);
    }
}
