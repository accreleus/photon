//! Opus audio track playback wiring (P9-05, BEST-EFFORT scaffold — compile-level only).
//!
//! ## Status: compiles under `media-macos`; runtime playback NOT verified in this session
//!
//! libwebrtc owns Opus decode (its built-in audio decoder); the decoded PCM is delivered as
//! [`libwebrtc::prelude::AudioFrame`]s (interleaved `i16`, with `sample_rate` / `num_channels` /
//! `samples_per_channel`) via a `NativeAudioStream` over the inbound audio track. This module is
//! the seam that pumps those frames to a platform audio output.
//!
//! As with [`super::present`], the headless P9-05 session does not stand up a real audio device,
//! so this is the **compiling wiring** plus a GPU-/device-free [`AudioSink`] seam. The SwiftUI
//! shell (#4) supplies a real sink (an `AVAudioEngine` / `AudioUnit` renderer); a
//! [`NullAudioSink`] here counts frames and samples so the path can be smoke-exercised. Actual
//! audible playback is explicitly **not runtime-verified** in this ticket.

use libwebrtc::prelude::AudioFrame;

use crate::media::MediaError;

/// One chunk of decoded PCM ready for the platform audio output: interleaved `i16` samples plus
/// the format needed to configure the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcmChunk {
    /// Interleaved signed 16-bit PCM, `num_channels * samples_per_channel` entries.
    pub samples: Vec<i16>,
    /// Sample rate in Hz (Opus is typically 48 000).
    pub sample_rate: u32,
    /// Channel count (typically 2).
    pub num_channels: u32,
}

impl PcmChunk {
    /// Copy a libwebrtc [`AudioFrame`] into an owned [`PcmChunk`].
    pub fn from_audio_frame(frame: &AudioFrame<'_>) -> Self {
        PcmChunk {
            samples: frame.data.to_vec(),
            sample_rate: frame.sample_rate,
            num_channels: frame.num_channels,
        }
    }
}

/// The platform audio output the decoded Opus PCM is rendered to.
///
/// The SwiftUI shell (#4) implements this over `AVAudioEngine`/`AudioUnit`; the core stays
/// device-free. Each `render` enqueues one chunk to the output ring.
pub trait AudioSink: Send {
    /// Enqueue one PCM chunk for playback. An error surfaces as [`MediaError::Present`]
    /// (presentation of audio); the transport logs and continues.
    fn render(&mut self, chunk: &PcmChunk) -> Result<(), MediaError>;
}

/// A no-op [`AudioSink`] for the headless build: tallies frames and samples, drops the PCM.
#[derive(Debug, Default)]
pub struct NullAudioSink {
    /// Number of PCM chunks "rendered".
    pub frames: u64,
    /// Total interleaved samples seen.
    pub samples: u64,
}

impl AudioSink for NullAudioSink {
    fn render(&mut self, chunk: &PcmChunk) -> Result<(), MediaError> {
        self.frames += 1;
        self.samples += chunk.samples.len() as u64;
        Ok(())
    }
}

/// Shared, thread-safe tallies for a [`CountingAudioSink`]. The sink is moved by value into the
/// transport, so a caller that needs to read the counts *after* a session (e.g. the acceptance
/// harness asserting "audio actually arrived") holds a clone of this handle instead.
#[derive(Debug, Default, Clone)]
pub struct AudioCounters {
    frames: std::sync::Arc<std::sync::atomic::AtomicU64>,
    samples: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl AudioCounters {
    /// PCM chunks rendered so far.
    pub fn frames(&self) -> u64 {
        self.frames.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Total interleaved samples rendered so far.
    pub fn samples(&self) -> u64 {
        self.samples.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// A device-free [`AudioSink`] that tallies rendered PCM into a shared [`AudioCounters`] the
/// caller retains. Like [`NullAudioSink`] it drops the audio, but its counts survive the sink
/// being moved into the transport — the acceptance harness uses this to prove the audio track
/// was received and decoded end-to-end (zero frames after a run ⇒ silent/absent audio).
#[derive(Debug, Default)]
pub struct CountingAudioSink {
    counters: AudioCounters,
}

impl CountingAudioSink {
    /// A fresh counting sink. Call [`CountingAudioSink::counters`] before moving it into the
    /// transport to keep a readable handle.
    pub fn new() -> Self {
        Self::default()
    }

    /// A clone of the shared counters handle (read the tallies after the session).
    pub fn counters(&self) -> AudioCounters {
        self.counters.clone()
    }
}

impl AudioSink for CountingAudioSink {
    fn render(&mut self, chunk: &PcmChunk) -> Result<(), MediaError> {
        self.counters
            .frames
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.counters.samples.fetch_add(
            chunk.samples.len() as u64,
            std::sync::atomic::Ordering::Relaxed,
        );
        Ok(())
    }
}

#[cfg(test)]
mod counting_tests {
    use super::*;

    fn chunk(n: usize) -> PcmChunk {
        PcmChunk {
            samples: vec![0i16; n],
            sample_rate: 48_000,
            num_channels: 2,
        }
    }

    #[test]
    fn counting_sink_tallies_survive_move() {
        let mut sink = CountingAudioSink::new();
        let counters = sink.counters(); // handle retained before the sink is consumed
        sink.render(&chunk(480)).unwrap();
        sink.render(&chunk(480)).unwrap();
        // Simulate the transport owning the sink.
        let boxed: Box<dyn AudioSink> = Box::new(sink);
        drop(boxed);
        assert_eq!(counters.frames(), 2);
        assert_eq!(counters.samples(), 960);
    }

    #[test]
    fn fresh_counters_are_zero() {
        let counters = CountingAudioSink::new().counters();
        assert_eq!(counters.frames(), 0);
        assert_eq!(counters.samples(), 0);
    }
}

/// A real [`AudioSink`] that renders decoded Opus PCM to the system default output device via
/// Core Audio's default-output `AudioUnit` (P9-06 audio).
///
/// ## How it works
///
/// libwebrtc decodes Opus to interleaved `i16` (typically 48 kHz / 2 ch). We declare exactly that
/// format as the unit's *input* stream format (`Scope::Input, Element::Output`) so Core Audio
/// resamples/format-converts to the hardware device for us. A bounded SPSC-style ring
/// (`Mutex<VecDeque<i16>>`) hands samples from [`AudioSink::render`] (called on the libwebrtc
/// decode thread) to the realtime render callback. On underrun the callback emits silence; when
/// the producer outruns the device the ring drops its oldest frames to keep latency bounded
/// (~0.5 s cap; steady-state is a few render quanta).
///
/// The unit is created lazily-started: it is built + initialized in [`CoreAudioSink::new`] but
/// only `start()`ed on the first [`AudioSink::render`], so a silent session never opens the
/// device. Dropping the sink stops + releases the unit.
#[cfg(target_os = "macos")]
pub use core_audio::CoreAudioSink;

#[cfg(target_os = "macos")]
mod core_audio {
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use coreaudio::audio_unit::audio_format::LinearPcmFlags;
    use coreaudio::audio_unit::render_callback::{self, data};
    use coreaudio::audio_unit::{AudioUnit, Element, IOType, SampleFormat, Scope, StreamFormat};

    use super::{AudioSink, PcmChunk};
    use crate::media::MediaError;

    /// Ring capacity in interleaved samples — ~0.5 s at 48 kHz stereo. Caps worst-case audio
    /// latency: if the decode thread ever outruns the device, the oldest frames are dropped to
    /// stay near real-time rather than accumulating an ever-growing delay.
    const RING_CAP_SAMPLES: usize = 48_000;

    /// See the module-level [`CoreAudioSink`](super::CoreAudioSink) docs.
    pub struct CoreAudioSink {
        unit: AudioUnit,
        ring: Arc<Mutex<VecDeque<i16>>>,
        channels: usize,
        started: bool,
    }

    // SAFETY: the `AudioUnit` is only touched from the thread that owns the sink (the libwebrtc
    // decode thread, via `&mut self`); its realtime render callback runs on Core Audio's own
    // thread and communicates solely through the `Mutex`-guarded ring (itself `Send + Sync`). No
    // `AudioUnit` method is called concurrently. Moving the sink to the decode thread is therefore
    // sound (mirrors the `CaMetalLayerSink` rationale).
    unsafe impl Send for CoreAudioSink {}

    impl CoreAudioSink {
        /// Build + initialize a default-output unit configured for `sample_rate`/`num_channels`
        /// interleaved `i16` (the libwebrtc Opus output format). The unit is not started until the
        /// first [`AudioSink::render`].
        pub fn new(sample_rate: u32, num_channels: u32) -> Result<Self, MediaError> {
            let channels = num_channels.max(1) as usize;
            let ring: Arc<Mutex<VecDeque<i16>>> =
                Arc::new(Mutex::new(VecDeque::with_capacity(RING_CAP_SAMPLES)));
            let consumer = ring.clone();

            let mut unit = AudioUnit::new_uninitialized(IOType::DefaultOutput)
                .map_err(|e| MediaError::Present(format!("core audio unit: {e}")))?;

            // Declare the format we FEED the unit (its input scope, output element). Core Audio
            // converts this to the hardware device format.
            let format = StreamFormat {
                sample_rate: sample_rate as f64,
                sample_format: SampleFormat::I16,
                flags: LinearPcmFlags::IS_SIGNED_INTEGER | LinearPcmFlags::IS_PACKED,
                channels: num_channels,
            };
            unit.set_stream_format(format, Scope::Input, Element::Output)
                .map_err(|e| MediaError::Present(format!("core audio format: {e}")))?;

            type Args = render_callback::Args<data::Interleaved<i16>>;
            unit.set_render_callback(move |args: Args| {
                let Args {
                    num_frames, data, ..
                } = args;
                let want = num_frames * channels;
                match consumer.lock() {
                    Ok(mut ring) => {
                        for slot in data.buffer.iter_mut().take(want) {
                            *slot = ring.pop_front().unwrap_or(0);
                        }
                    }
                    Err(_) => {
                        for slot in data.buffer.iter_mut() {
                            *slot = 0;
                        }
                    }
                }
                Ok(())
            })
            .map_err(|e| MediaError::Present(format!("core audio callback: {e}")))?;

            unit.initialize()
                .map_err(|e| MediaError::Present(format!("core audio init: {e}")))?;

            Ok(CoreAudioSink {
                unit,
                ring,
                channels,
                started: false,
            })
        }
    }

    impl AudioSink for CoreAudioSink {
        fn render(&mut self, chunk: &PcmChunk) -> Result<(), MediaError> {
            {
                let mut ring = self
                    .ring
                    .lock()
                    .map_err(|_| MediaError::Present("core audio ring poisoned".into()))?;
                // Bound latency: drop whole frames off the front until the incoming chunk fits.
                let incoming = chunk.samples.len();
                while !ring.is_empty() && ring.len() + incoming > RING_CAP_SAMPLES {
                    for _ in 0..self.channels {
                        ring.pop_front();
                    }
                }
                ring.extend(chunk.samples.iter().copied());
            }
            if !self.started {
                self.unit
                    .start()
                    .map_err(|e| MediaError::Present(format!("core audio start: {e}")))?;
                self.started = true;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libwebrtc::prelude::AudioFrame;

    #[test]
    fn pcm_chunk_round_trips_format() {
        let frame = AudioFrame::new(48_000, 2, 480);
        let chunk = PcmChunk::from_audio_frame(&frame);
        assert_eq!(chunk.sample_rate, 48_000);
        assert_eq!(chunk.num_channels, 2);
        assert_eq!(chunk.samples.len(), 2 * 480);
    }

    #[test]
    fn null_sink_tallies() {
        let mut sink = NullAudioSink::default();
        let frame = AudioFrame::new(48_000, 2, 480);
        let chunk = PcmChunk::from_audio_frame(&frame);
        sink.render(&chunk).unwrap();
        sink.render(&chunk).unwrap();
        assert_eq!(sink.frames, 2);
        assert_eq!(sink.samples, 2 * 2 * 480);
    }
}
