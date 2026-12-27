//! Android's audio focus: which app's sound is the one to hear. The rules, with nothing of Android's
//! in them, so they are tested on any host; the calls themselves are the host's
//! (`android/src/sound.rs`, `SoundFocus.java`) behind [`FocusApi`].
//!
//! The focus is asked for when a stream first plays, kept while that stream is on screen (a drop that
//! core recovers from and a quick switch are the same stream) and given back when it ends or the app
//! leaves the screen. What each answer means for the stream's sound is in the table of
//! `android/README.md` ("Sound").
//!
//! Each request has a number, never used twice. A new one replaces the one before it, whose late
//! messages are then nobody's.

use std::sync::{Arc, MutexGuard, PoisonError};

use quasar_client_core::sync::Mutex;
use uuid::Uuid;

use crate::model::audio::{Audio, MicPermission, NoAudio, OutputDevice, SoundPlace, StreamSound};

/// How often a refused request is made again by itself, each time a second later than the time
/// before. iOS's `AudioSession` does the same.
const RETRIES: u32 = 5;
const RETRY_STEP_MS: u64 = 1_000;

/// What the system answers a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Granted,
    /// The focus is locked, by a call for example: it comes later, by itself.
    Delayed,
    Failed,
}

impl Answer {
    /// `AudioManager.AUDIOFOCUS_REQUEST_*`.
    pub fn from_android(answer: i32) -> Answer {
        match answer {
            1 => Answer::Granted,
            2 => Answer::Delayed,
            _ => Answer::Failed,
        }
    }
}

/// What the system says of a request later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Gained,
    /// Lost for a while: a call, an alarm.
    LostForAWhile,
    /// Lost for good: another app plays. Nothing comes back by itself.
    Lost,
}

impl Change {
    /// `AudioManager.AUDIOFOCUS_GAIN` and `AUDIOFOCUS_LOSS*`. `None` for what asks nothing of the app:
    /// `AUDIOFOCUS_LOSS_TRANSIENT_CAN_DUCK` (-3), since the system lowers the volume itself.
    pub fn from_android(change: i32) -> Option<Change> {
        match change {
            1 => Some(Change::Gained),
            -1 => Some(Change::Lost),
            -2 => Some(Change::LostForAWhile),
            _ => None,
        }
    }
}

/// What to do at the system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    /// Make this request in place of the one before, if there is one.
    Ask(i32),
    GiveBack,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Stand {
    /// No stream, or its first request has no answer yet.
    #[default]
    None,
    Held,
    /// The sound plays without it.
    Refused {
        /// Requests that failed since the retries began.
        failed: u32,
        again_ms: Option<u64>,
    },
    /// The system gives it later, by itself.
    Waiting {
        after_loss: bool,
    },
    /// Lost for good. Only a person's press asks again.
    Taken,
}

/// The rules.
#[derive(Debug, Default)]
pub struct AudioFocus {
    /// The stream the focus was asked for.
    stream: Option<(Option<Uuid>, u64)>,
    /// The number of the last request.
    request: i32,
    /// The last request has no answer yet, and nothing else was heard of it.
    asking: bool,
    stand: Stand,
    in_front: bool,
}

impl AudioFocus {
    pub fn place(&self) -> SoundPlace {
        match self.stand {
            Stand::None | Stand::Held | Stand::Refused { .. } => SoundPlace::Here,
            Stand::Waiting { after_loss: false } => SoundPlace::Away,
            Stand::Waiting { after_loss: true } | Stand::Taken => SoundPlace::Taken,
        }
    }

    /// The stream on screen now, on every refresh. `None` too while the app is off screen, so
    /// nothing is asked for there.
    pub fn follow(
        &mut self,
        stream: Option<StreamSound>,
        in_front: bool,
        now_ms: u64,
    ) -> Option<Call> {
        let came_to_front = in_front && !self.in_front;
        self.in_front = in_front;
        let same = stream.filter(|stream| self.stream == Some(stream.key()));
        if same.is_none() {
            let had_one = self.stream.take().is_some();
            self.stand = Stand::None;
            self.asking = false;
            return match stream.filter(|stream| stream.playing) {
                Some(stream) => {
                    self.stream = Some(stream.key());
                    Some(self.ask())
                }
                None => had_one.then_some(Call::GiveBack),
            };
        }
        let Stand::Refused { failed, again_ms } = &mut self.stand else {
            return None;
        };
        if came_to_front {
            *failed = 0;
        } else if again_ms.is_none_or(|due| now_ms < due) {
            return None;
        }
        Some(self.ask())
    }

    /// A person wants the sound here.
    pub fn take_back(&mut self) -> Option<Call> {
        let wanting = self.stream.is_some() && !matches!(self.stand, Stand::None | Stand::Held);
        wanting.then(|| self.ask())
    }

    fn ask(&mut self) -> Call {
        // Android's side takes an `int`; it never gets near the end.
        self.request = self.request.wrapping_add(1);
        self.asking = true;
        Call::Ask(self.request)
    }

    pub fn answered(&mut self, request: i32, answer: Answer, now_ms: u64) {
        // What came between the request and its answer is newer than the answer.
        if request != self.request || !std::mem::take(&mut self.asking) {
            return;
        }
        self.stand = match (answer, self.stand, self.place()) {
            (Answer::Granted, ..) => Stand::Held,
            (Answer::Delayed, _, place) => Stand::Waiting {
                after_loss: place == SoundPlace::Taken,
            },
            // Nothing took the sound, and after a refusal nothing would ever end a silence.
            (Answer::Failed, stand, SoundPlace::Here) => {
                let failed = match stand {
                    Stand::Refused { failed, .. } => failed + 1,
                    _ => 1,
                };
                Stand::Refused {
                    failed,
                    again_ms: (failed <= RETRIES)
                        .then(|| now_ms + u64::from(failed) * RETRY_STEP_MS),
                }
            }
            (Answer::Failed, ..) => Stand::Taken,
        };
    }

    pub fn changed(&mut self, request: i32, change: Change) {
        if self.stream.is_none() || request != self.request {
            return;
        }
        self.asking = false;
        self.stand = match change {
            Change::Gained => Stand::Held,
            Change::Lost => Stand::Taken,
            Change::LostForAWhile => Stand::Waiting {
                after_loss: self.place() == SoundPlace::Taken,
            },
        };
    }
}

/// The system's audio focus, as the host reaches it.
pub trait FocusApi: Send + Sync {
    /// Make request `request`, in place of the one before.
    fn ask(&self, request: i32) -> Answer;
    /// Give the last request back.
    fn give_back(&self);
}

/// Android's [`Audio`]: the focus, and as yet no choice of a device and no microphone.
pub struct FocusAudio {
    rules: Mutex<AudioFocus>,
    api: Arc<dyn FocusApi>,
}

impl FocusAudio {
    pub fn new(api: Arc<dyn FocusApi>) -> Self {
        FocusAudio {
            rules: Mutex::new(AudioFocus::default()),
            api,
        }
    }

    /// The system's word on a request, as `onAudioFocusChange` has it. On any thread; the next
    /// refresh follows it.
    pub fn changed(&self, request: i32, change: i32) {
        crate::log_line!("photon: audio focus: request {request}, change {change}");
        if let Some(change) = Change::from_android(change) {
            self.rules().changed(request, change);
        }
    }

    fn rules(&self) -> MutexGuard<'_, AudioFocus> {
        self.rules.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Where the stream's sound is now.
    pub(super) fn place(&self) -> SoundPlace {
        self.rules().place()
    }

    /// The rules are not locked meanwhile: the system may call back on another thread.
    fn carry_out(&self, call: Option<Call>, now_ms: u64) {
        match call {
            Some(Call::Ask(request)) => {
                let answer = self.api.ask(request);
                crate::log_line!("photon: audio focus: request {request}, {answer:?}");
                self.rules().answered(request, answer, now_ms);
            }
            Some(Call::GiveBack) => {
                self.api.give_back();
                crate::log_line!("photon: audio focus: given back");
            }
            None => {}
        }
    }
}

impl Audio for FocusAudio {
    fn can_capture(&self) -> bool {
        NoAudio.can_capture()
    }
    fn mic_permission(&self) -> MicPermission {
        NoAudio.mic_permission()
    }
    fn request_mic(&self, done: Box<dyn FnOnce(bool) + Send>) {
        NoAudio.request_mic(done);
    }
    fn open_mic_settings(&self) {
        NoAudio.open_mic_settings();
    }
    fn output_devices(&self) -> Vec<OutputDevice> {
        NoAudio.output_devices()
    }
    fn picks_output(&self) -> bool {
        NoAudio.picks_output()
    }

    /// Only ever made for Android, on a host's tests too.
    fn backend(&self) -> &'static str {
        "android"
    }

    fn follow_stream(
        &self,
        stream: Option<StreamSound>,
        in_front: bool,
        now_ms: u64,
    ) -> SoundPlace {
        let call = self.rules().follow(stream, in_front, now_ms);
        self.carry_out(call, now_ms);
        self.place()
    }

    fn take_sound_back(&self, now_ms: u64) -> SoundPlace {
        let call = self.rules().take_back();
        self.carry_out(call, now_ms);
        self.place()
    }
}

#[cfg(test)]
#[path = "android_audio_focus/tests.rs"]
mod tests;
