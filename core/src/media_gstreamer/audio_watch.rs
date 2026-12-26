//! Two always-on observations for #329's intermittent start-of-session audio stall.
//!
//! #329 saw, in two of four live sessions, the audio jitter buffer forwarding about 100 packets a
//! second while `opusdec` emitted one frame and then nothing for about 52 s. Its next step is a
//! comparison of a stalled run's first seconds with a healthy run's, at warning level. Both halves
//! of that are here, in every build, so the next stall in the field brings its own evidence:
//!
//! - [`StartWarnings`]: GStreamer's own warning- and error-level debug lines from the audio
//!   branch's elements during the first [`WARNING_WINDOW_MS`] of a session go to the app log, at
//!   most [`WARNING_LINE_CAP`] of them. The debug categories involved are raised to `WARNING` for
//!   the window only (never lowered below what `GST_DEBUG` asked for) and put back afterwards.
//!   Not the debug log at `DEBUG`: #329's two runs made with that were both healthy, which points
//!   at a race the logging hides; warning level costs nothing until something warns.
//! - [`DecodeStallDetector`]: the stall itself, read from the 1 Hz counters the `photon-audio:`
//!   line already has. Packets leaving the jitter buffer while the decoder produces almost
//!   nothing, for more than [`STALL_AFTER_MS`], is logged once per session and published as a
//!   diagnostic.
//!
//! Neither changes the audio path. Neither is a fix: #329 has no reproduction yet.

use super::*;

/// How long after the audio branch attaches its warnings are captured.
pub(super) const WARNING_WINDOW_MS: u64 = 10_000;
/// The most warning lines one session's window writes to the app log.
pub(super) const WARNING_LINE_CAP: u32 = 64;

/// The debug categories of the audio branch's elements: the receive path (`webrtcbin`'s jitter
/// buffer, the depayloader, the decoder, the queue's neighbours, the sink and its ring buffer) and
/// the base classes that log for them.
const AUDIO_CATEGORIES: &[&str] = &[
    "rtpjitterbuffer",
    "rtpopusdepay",
    "opusdec",
    "audiodecoder",
    "audioconvert",
    "audioresample",
    "audiobasesink",
    "audioringbuffer",
    "osxaudio",
    "osxaudiosink",
    "pulsesink",
    "pipewiresink",
    "openslessink",
    "opensles_ringbuffer",
];

/// The categories whose lines are kept whatever their object: the ring buffer that OpenSL ES's sink makes
/// has no name of the branch's. A microphone's, which is of the same kind, cannot be told from it.
const UNNAMED_CATEGORIES: &[&str] = &["opensles_ringbuffer"];

/// Which lines of the window are kept: pure, so the bound is tested without GStreamer.
#[derive(Debug, Default)]
pub(super) struct WarningWindow {
    /// When the window closes, in ms on the caller's clock; `None` while closed.
    until_ms: Option<u64>,
    written: u32,
}

impl WarningWindow {
    /// Open a fresh window at `now_ms`: a new session's branch.
    pub(super) fn open(&mut self, now_ms: u64) {
        self.until_ms = Some(now_ms.saturating_add(WARNING_WINDOW_MS));
        self.written = 0;
    }

    /// Whether a line arriving at `now_ms` is written. The line past the cap is answered with
    /// [`Admit::LastNotice`] once, so the log says it was cut rather than going quiet.
    pub(super) fn admit(&mut self, now_ms: u64) -> Admit {
        match self.until_ms {
            Some(until) if now_ms < until => {}
            _ => return Admit::No,
        }
        self.written = self.written.saturating_add(1);
        match self.written.cmp(&WARNING_LINE_CAP) {
            std::cmp::Ordering::Less | std::cmp::Ordering::Equal => Admit::Yes,
            std::cmp::Ordering::Greater if self.written == WARNING_LINE_CAP + 1 => {
                Admit::LastNotice
            }
            std::cmp::Ordering::Greater => Admit::No,
        }
    }

    /// Whether the window has closed by `now_ms` (and should be closed).
    pub(super) fn expired(&self, now_ms: u64) -> bool {
        self.until_ms.is_some_and(|until| now_ms >= until)
    }

    pub(super) fn close(&mut self) {
        self.until_ms = None;
    }

    pub(super) fn is_open(&self) -> bool {
        self.until_ms.is_some()
    }
}

/// [`WarningWindow::admit`]'s answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Admit {
    Yes,
    /// Over the cap: write one line saying so, then nothing more.
    LastNotice,
    No,
}

/// The process-wide warning capture: one GStreamer log function, gated by the current window.
pub(super) struct StartWarnings;

struct WarningState {
    window: WarningWindow,
    /// The thresholds this window raised, to put back when it closes.
    raised: Vec<(gst::DebugCategory, gst::DebugLevel)>,
    /// The receive branch's element names: only their lines (and their pads') are kept, so the
    /// video pipeline and the microphone branch, which share these categories, cannot use up
    /// the cap.
    branch: Vec<String>,
}

fn warning_state() -> &'static Mutex<WarningState> {
    static STATE: OnceLock<Mutex<WarningState>> = OnceLock::new();
    STATE.get_or_init(|| {
        Mutex::new(WarningState {
            window: WarningWindow::default(),
            raised: Vec::new(),
            branch: Vec::new(),
        })
    })
}

/// Milliseconds on one process-wide monotonic clock, shared by the log function and the tick.
pub(super) fn clock_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn is_audio_category(name: &str) -> bool {
    AUDIO_CATEGORIES.contains(&name)
}

/// Whether a debug line's object (GStreamer's label: an element's `name`, a pad's
/// `element:pad`) belongs to one of the `branch` elements.
pub(super) fn belongs(label: &str, branch: &[String]) -> bool {
    branch.iter().any(|name| {
        label == name
            || label
                .strip_prefix(name.as_str())
                .is_some_and(|rest| rest.starts_with(':'))
    })
}

/// Whether a line of an audio category is about the `branch`.
fn is_of_the_branch(category: &str, label: &str, branch: &[String]) -> bool {
    UNNAMED_CATEGORIES.contains(&category) || belongs(label, branch)
}

impl StartWarnings {
    /// Open the window for a session whose audio branch just attached, for the lines of the
    /// elements named in `branch`.
    pub(super) fn arm(branch: Vec<String>) {
        static INSTALLED: OnceLock<()> = OnceLock::new();
        INSTALLED.get_or_init(|| {
            gst::log::add_log_function(|category, level, _file, _function, _line, object, message| {
                if level > gst::DebugLevel::Warning || !is_audio_category(category.name()) {
                    return;
                }
                let label = object.map_or_else(String::new, |object| object.to_string());
                let admit = match warning_state().lock() {
                    Ok(mut state) if is_of_the_branch(category.name(), &label, &state.branch) => {
                        state.window.admit(clock_ms())
                    }
                    _ => return,
                };
                match admit {
                    Admit::Yes => crate::log_line!(
                        "photon-audio-warning: t_ms={} level={:?} category={} object={} {}",
                        clock_ms(),
                        level,
                        category.name(),
                        label,
                        message
                            .get()
                            .map_or_else(String::new, |text| text.to_string()),
                    ),
                    Admit::LastNotice => crate::log_line!(
                        "photon-audio-warning: cap of {WARNING_LINE_CAP} lines reached; the rest of \
                         this session's start window is not logged"
                    ),
                    Admit::No => {}
                }
            });
        });
        let Ok(mut state) = warning_state().lock() else {
            return;
        };
        restore_thresholds(&mut state.raised);
        for name in AUDIO_CATEGORIES {
            if let Some(category) = gst::DebugCategory::get(name) {
                let previous = category.threshold();
                if previous < gst::DebugLevel::Warning {
                    category.set_threshold(gst::DebugLevel::Warning);
                    state.raised.push((category, previous));
                }
            }
        }
        state.branch = branch;
        state.window.open(clock_ms());
        crate::log_line!(
            "photon-gstreamer: audio start warnings captured for {WARNING_WINDOW_MS} ms \
             (at most {WARNING_LINE_CAP} lines, {} categories raised)",
            state.raised.len()
        );
    }

    /// The 1 Hz tick: add elements the branch gained since it attached (the audio peer
    /// connection's jitter buffers, adopted as webrtcbin builds them), and close the window once
    /// it has run out, putting the thresholds back.
    pub(super) fn tick(more: &[String]) {
        let Ok(mut state) = warning_state().lock() else {
            return;
        };
        if !state.window.is_open() {
            return;
        }
        for name in more {
            if !state.branch.contains(name) {
                state.branch.push(name.clone());
            }
        }
        if state.window.expired(clock_ms()) {
            close_window(&mut state);
        }
    }

    /// The audio pipeline is going: close the window now and put the thresholds back, rather
    /// than leave them raised until a tick that will not come.
    pub(super) fn close() {
        if let Ok(mut state) = warning_state().lock() {
            close_window(&mut state);
        }
    }
}

fn close_window(state: &mut WarningState) {
    state.window.close();
    restore_thresholds(&mut state.raised);
    state.branch.clear();
}

fn restore_thresholds(raised: &mut Vec<(gst::DebugCategory, gst::DebugLevel)>) {
    for (category, previous) in raised.drain(..) {
        category.set_threshold(previous);
    }
}

/// Packets the jitter buffer must forward per second to count as "audio arriving".
pub(super) const FORWARDING_MIN_PER_S: u64 = 50;
/// Below this many decoded frames per second, with audio arriving, the decoder is stalled. The
/// host sends 10 ms frames, 100 a second; #329's stall produced one frame in 52 s.
pub(super) const DECODED_MIN_PER_S: u64 = 20;
/// How long the condition must hold before it is reported.
pub(super) const STALL_AFTER_MS: u64 = 3_000;

/// #329's stall, from the per-second counters: the jitter buffer forwarding while `opusdec`
/// emits almost nothing, for more than [`STALL_AFTER_MS`]. Reports once per session.
#[derive(Debug, Default)]
pub(super) struct DecodeStallDetector {
    since_ms: Option<u64>,
    reported: bool,
}

impl DecodeStallDetector {
    /// One tick's rates. Returns the report the first time the stall has held long enough.
    pub(super) fn observe(
        &mut self,
        now_ms: u64,
        jitter_pushed_per_s: u64,
        decoder_frames_per_s: u64,
    ) -> Option<String> {
        let stalled =
            jitter_pushed_per_s >= FORWARDING_MIN_PER_S && decoder_frames_per_s < DECODED_MIN_PER_S;
        if !stalled {
            self.since_ms = None;
            return None;
        }
        let since = *self.since_ms.get_or_insert(now_ms);
        let held_ms = now_ms.saturating_sub(since);
        if self.reported || held_ms <= STALL_AFTER_MS {
            return None;
        }
        self.reported = true;
        Some(format!(
            "audio decoder stall (#329): the jitter buffer forwarded {jitter_pushed_per_s} \
             packets/s while opusdec emitted {decoder_frames_per_s} frames/s, for {held_ms} ms"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_receive_branchs_elements_and_their_pads_belong() {
        let branch = vec!["audio-decoder".to_owned(), "rtpjitterbuffer3".to_owned()];
        assert!(belongs("audio-decoder", &branch));
        assert!(belongs("audio-decoder:sink", &branch));
        assert!(belongs("rtpjitterbuffer3:src", &branch));
        // Another jitter buffer (the video peer connection's), the microphone branch, a prefix.
        assert!(!belongs("rtpjitterbuffer30", &branch));
        assert!(!belongs("rtpjitterbuffer1:src", &branch));
        assert!(!belongs("microphone-encoder", &branch));
        assert!(!belongs("", &branch));
        assert!(is_of_the_branch("opensles_ringbuffer", "", &branch));
        assert!(!is_of_the_branch("audioringbuffer", "", &branch));
    }

    #[test]
    fn the_window_admits_lines_for_ten_seconds_up_to_the_cap_and_says_when_it_cuts() {
        let mut window = WarningWindow::default();
        assert_eq!(window.admit(0), Admit::No, "closed until opened");
        window.open(1_000);
        for _ in 0..WARNING_LINE_CAP {
            assert_eq!(window.admit(2_000), Admit::Yes);
        }
        assert_eq!(window.admit(2_000), Admit::LastNotice);
        assert_eq!(window.admit(2_000), Admit::No);
        assert!(!window.expired(10_999));
        assert!(window.expired(11_000));
        // A new session opens a fresh window with a fresh count.
        window.open(20_000);
        assert_eq!(window.admit(20_001), Admit::Yes);
        assert_eq!(window.admit(30_000), Admit::No, "past the window");
    }

    #[test]
    fn a_stall_is_reported_once_after_three_seconds_of_packets_without_frames() {
        let mut detector = DecodeStallDetector::default();
        // Healthy: 100 packets, 100 frames.
        assert_eq!(detector.observe(0, 100, 100), None);
        // #329's shape: packets keep coming, the decoder goes quiet.
        assert_eq!(detector.observe(1_000, 100, 1), None);
        assert_eq!(detector.observe(2_000, 100, 0), None);
        assert_eq!(
            detector.observe(4_000, 100, 0),
            None,
            "3 s exactly is not yet"
        );
        let report = detector.observe(5_000, 100, 0).expect("reported past 3 s");
        assert!(report.contains("#329"), "{report}");
        assert!(report.contains("4000 ms"), "{report}");
        // Once per session, however long it lasts or however often it recurs.
        assert_eq!(detector.observe(6_000, 100, 0), None);
        assert_eq!(detector.observe(7_000, 100, 100), None);
        assert_eq!(detector.observe(12_000, 100, 0), None);
    }

    #[test]
    fn no_packets_is_not_a_decoder_stall_and_recovery_resets_the_clock() {
        let mut detector = DecodeStallDetector::default();
        // Nothing arriving (the host paused, or the network): not the decoder's stall.
        for second in 0..10 {
            assert_eq!(detector.observe(second * 1_000, 0, 0), None);
        }
        // A short dip that recovers never reports.
        assert_eq!(detector.observe(10_000, 100, 0), None);
        assert_eq!(detector.observe(12_000, 100, 0), None);
        assert_eq!(detector.observe(13_000, 100, 100), None);
        assert_eq!(detector.observe(14_000, 100, 0), None);
        assert_eq!(detector.observe(17_000, 100, 0), None);
    }
}
