//! Debug-only trace of the host -> client audio branch, stage by stage (#329).
//!
//! Compiled only into debug builds (`#[cfg(debug_assertions)]` at the `mod` declaration) and
//! active only when `PHOTON_AUDIO_PROBE=1`. It exists to answer one question about the
//! intermittent start-of-session audio stall: at which element do buffers stop, and why.
//!
//! GStreamer debug output was the obvious instrument and the wrong one: both runs made with it
//! were healthy, which points at a timing race the logging hides. So this uses in-process pad
//! probes that do a few atomic-sized updates under a mutex per buffer and print nothing on the
//! buffer path. Everything is summarised once per second (`tick`), plus one line per *rare* event
//! (segments, caps, flushes, discontinuities, the first few gaps and packet-loss events, sequence
//! and SSRC jumps), each capped so a pathological stream cannot flood the log.
//!
//! Stages, in stream order:
//!
//! - `rtp`: the webrtcbin src pad the branch is linked to (what the jitter buffer pushed out).
//! - `depay`: `rtpopusdepay`'s src pad (= `opusdec`'s sink pad).
//! - `dec`: `opusdec`'s src pad.
//! - `sink`: the audio sink's sink pad.
//!
//! Every PTS is printed in milliseconds next to `lag`: the pipeline's running time minus the
//! buffer's PTS at the moment it passed. A buffer whose `lag` is far above the configured latency
//! is being timestamped in the past.

use super::*;

/// Lines logged per stage for each rare-event kind before that kind goes quiet.
const EVENT_LOG_CAP: u32 = 12;
/// A gap or loss event at least this long is always logged, whatever the cap.
const ALWAYS_LOG_DURATION: gst::ClockTime = gst::ClockTime::from_mseconds(100);
/// A PTS step this far from the previous buffer's end counts as a jump.
const PTS_JUMP: gst::ClockTime = gst::ClockTime::from_mseconds(200);

/// Whether the trace is on: debug build and `PHOTON_AUDIO_PROBE=1`.
pub(super) fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("PHOTON_AUDIO_PROBE").is_ok_and(|value| value == "1"))
}

fn process_start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

fn ms(time: gst::ClockTime) -> f64 {
    time.nseconds() as f64 / 1_000_000.0
}

fn fmt_opt(time: Option<gst::ClockTime>) -> String {
    time.map_or_else(|| "-".into(), |time| format!("{:.1}", ms(time)))
}

fn signed_ms(a: gst::ClockTime, b: gst::ClockTime) -> f64 {
    (a.nseconds() as i128 - b.nseconds() as i128) as f64 / 1_000_000.0
}

/// One trace line, prefixed with the process-relative time and the pipeline's running time.
fn line(pipeline: &gst::Pipeline, body: std::fmt::Arguments<'_>) {
    crate::log_line!(
        "photon-audio-trace: t={:.3} rt={} {body}",
        process_start().elapsed().as_secs_f64(),
        fmt_opt(pipeline.current_running_time()),
    );
}

#[derive(Debug, Default, Clone)]
struct Stage {
    buffers: u64,
    first_pts: Option<gst::ClockTime>,
    last_pts: Option<gst::ClockTime>,
    last_end: Option<gst::ClockTime>,
    /// Running time minus PTS for the most recent buffer, in ms.
    last_lag_ms: Option<f64>,
    no_pts: u64,
    disconts: u64,
    pts_jumps: u64,
    gaps: u64,
    gap_ms: f64,
    lost_events: u64,
    lost_ms: f64,
    segments: u64,
    // Rare-event log budgets.
    discont_logged: u32,
    jump_logged: u32,
    gap_logged: u32,
    lost_logged: u32,
    // RTP-only fields.
    rtp_seq: Option<u16>,
    rtp_ts: Option<u32>,
    rtp_ssrc: Option<u32>,
    rtp_pt: Option<u8>,
    seq_gaps: u64,
    seq_missing: u64,
    seq_backwards: u64,
    ssrc_changes: u64,
    rtp_logged: u32,
}

/// The per-branch trace state, shared between the pad probes and the engine's tick.
#[derive(Default)]
pub(super) struct AudioTrace {
    /// Weak: the audio probe has this trace, and a callback in this pipeline has the probe.
    pipeline: glib::WeakRef<gst::Pipeline>,
    elements: Vec<gst::Element>,
    stages: [Arc<Mutex<Stage>>; 4],
    previous: Mutex<[u64; 4]>,
}

const STAGE_NAMES: [&str; 4] = ["rtp", "depay", "dec", "sink"];

impl AudioTrace {
    /// Install the probes on a just-linked branch. `source` is the webrtcbin pad the depayloader
    /// was linked to; `elements` the branch in stream order (depay, decoder, ..., sink).
    pub(super) fn install(
        pipeline: &gst::Pipeline,
        source: &gst::Pad,
        depay: &gst::Element,
        decoder: &gst::Element,
        sink: &gst::Element,
        elements: &[&gst::Element],
    ) -> Arc<Self> {
        let trace = Arc::new(Self {
            pipeline: pipeline.downgrade(),
            elements: elements.iter().map(|element| (*element).clone()).collect(),
            ..Self::default()
        });
        let pads = [
            Some(source.clone()),
            depay.static_pad("src"),
            decoder.static_pad("src"),
            sink.static_pad("sink"),
        ];
        for (index, pad) in pads.into_iter().enumerate() {
            let Some(pad) = pad else { continue };
            let stage = trace.stages[index].clone();
            let pipeline = pipeline.downgrade();
            let is_rtp = index == 0;
            let name = STAGE_NAMES[index];
            pad.add_probe(
                gst::PadProbeType::BUFFER
                    | gst::PadProbeType::BUFFER_LIST
                    | gst::PadProbeType::EVENT_DOWNSTREAM,
                move |_pad, info| {
                    let Some(pipeline) = pipeline.upgrade() else {
                        return gst::PadProbeReturn::Ok;
                    };
                    if let Some(buffer) = info.buffer() {
                        observe_buffer(&pipeline, name, &stage, buffer, is_rtp);
                    } else if let Some(list) = info.buffer_list() {
                        for buffer in list.iter() {
                            observe_buffer(&pipeline, name, &stage, buffer, is_rtp);
                        }
                    } else if let Some(event) = info.event() {
                        observe_event(&pipeline, name, &stage, event);
                    }
                    gst::PadProbeReturn::Ok
                },
            );
        }

        // Where the branch starts: the pipeline's state, the source's caps and sticky segment,
        // and every element's state right after `sync_state_with_parent`.
        let (_, current, pending) = pipeline.state(gst::ClockTime::ZERO);
        line(
            pipeline,
            format_args!(
                "attach pipeline={current:?}/{pending:?} base_time={} start_time={} \
                 source={} caps={}",
                fmt_opt(pipeline.base_time()),
                fmt_opt(pipeline.start_time()),
                source.name(),
                source
                    .current_caps()
                    .map_or_else(|| "-".into(), |caps| caps.to_string()),
            ),
        );
        if let Some(segment) = source.sticky_event::<gst::event::Segment>(0) {
            line(
                pipeline,
                format_args!("attach sticky segment on source: {:?}", segment.segment()),
            );
        }
        line(
            pipeline,
            format_args!("attach element states: {}", trace.element_states()),
        );
        trace
    }

    fn element_states(&self) -> String {
        self.elements
            .iter()
            .map(|element| {
                let (_, current, pending) = element.state(gst::ClockTime::ZERO);
                let pending = if pending == gst::State::VoidPending {
                    String::new()
                } else {
                    format!("->{pending:?}")
                };
                format!("{}={current:?}{pending}", element.name())
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// One summary line: per-stage deltas and last PTS/lag, opusdec's own counters, every
    /// element's state, and the jitter buffers' latency and counters.
    pub(super) fn tick(&self, jitter_buffers: &[gst::Element]) {
        let Some(pipeline) = self.pipeline.upgrade() else {
            return;
        };
        let snapshot: Vec<Stage> = self
            .stages
            .iter()
            .map(|stage| stage.lock().map(|stage| stage.clone()).unwrap_or_default())
            .collect();
        let mut previous = self
            .previous
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut stages = String::new();
        for (index, stage) in snapshot.iter().enumerate() {
            let delta = stage.buffers.saturating_sub(previous[index]);
            previous[index] = stage.buffers;
            stages.push_str(&format!(
                " {}[n=+{delta} total={} pts={} lag={} disc={} jumps={} gaps={}/{:.0}ms",
                STAGE_NAMES[index],
                stage.buffers,
                fmt_opt(stage.last_pts),
                stage
                    .last_lag_ms
                    .map_or_else(|| "-".into(), |lag| format!("{lag:.1}")),
                stage.disconts,
                stage.pts_jumps,
                stage.gaps,
                stage.gap_ms,
            ));
            if index == 0 {
                stages.push_str(&format!(
                    " lost_ev={}/{:.0}ms seq={} ts={} ssrc={} pt={} seq_gaps={} missing={} \
                     backwards={} ssrc_changes={}",
                    stage.lost_events,
                    stage.lost_ms,
                    stage.rtp_seq.map_or_else(|| "-".into(), |v| v.to_string()),
                    stage.rtp_ts.map_or_else(|| "-".into(), |v| v.to_string()),
                    stage
                        .rtp_ssrc
                        .map_or_else(|| "-".into(), |v| format!("{v:08x}")),
                    stage.rtp_pt.map_or_else(|| "-".into(), |v| v.to_string()),
                    stage.seq_gaps,
                    stage.seq_missing,
                    stage.seq_backwards,
                    stage.ssrc_changes,
                ));
            }
            if stage.no_pts > 0 {
                stages.push_str(&format!(" no_pts={}", stage.no_pts));
            }
            stages.push(']');
        }

        let decoder_stats = self
            .elements
            .iter()
            .find(|element| {
                element
                    .factory()
                    .is_some_and(|factory| factory.name() == "opusdec")
            })
            .and_then(|decoder| {
                decoder
                    .find_property("stats")
                    .map(|_| decoder.property::<gst::Structure>("stats"))
            })
            .map_or_else(
                || "-".into(),
                |stats| {
                    format!(
                        "pushed={} gap={} plc_samples={} plc_ms={:.1}",
                        stats.get::<u64>("num-pushed").unwrap_or(0),
                        stats.get::<u64>("num-gap").unwrap_or(0),
                        stats.get::<u64>("plc-num-samples").unwrap_or(0),
                        stats.get::<u64>("plc-duration").unwrap_or(0) as f64 / 1_000_000.0,
                    )
                },
            );

        let jitter = jitter_buffers
            .iter()
            .map(|buffer| {
                let stats = buffer.property::<gst::Structure>("stats");
                format!(
                    "latency={} mode={} pushed={} lost={} late={} dup={} percent={}",
                    buffer.property::<u32>("latency"),
                    buffer
                        .find_property("mode")
                        .map(|_| {
                            let value = buffer.property_value("mode");
                            glib::EnumValue::from_value(&value)
                                .map_or_else(|| "?".into(), |(_, v)| v.nick().to_string())
                        })
                        .unwrap_or_else(|| "-".into()),
                    stats.get::<u64>("num-pushed").unwrap_or(0),
                    stats.get::<u64>("num-lost").unwrap_or(0),
                    stats.get::<u64>("num-late").unwrap_or(0),
                    stats.get::<u64>("num-duplicates").unwrap_or(0),
                    buffer
                        .find_property("percent")
                        .map(|_| buffer.property::<i32>("percent").to_string())
                        .unwrap_or_else(|| "-".into()),
                )
            })
            .collect::<Vec<_>>()
            .join(" | ");

        let (_, current, pending) = pipeline.state(gst::ClockTime::ZERO);
        line(
            &pipeline,
            format_args!(
                "tick pipeline={current:?}/{pending:?}{stages} opusdec[{decoder_stats}] \
                 jb[{jitter}] states[{}]",
                self.element_states(),
            ),
        );
    }
}

fn observe_buffer(
    pipeline: &gst::Pipeline,
    name: &str,
    stage: &Mutex<Stage>,
    buffer: &gst::BufferRef,
    is_rtp: bool,
) {
    let running = pipeline.current_running_time();
    let pts = buffer.pts();
    let duration = buffer.duration();
    let discont = buffer.flags().contains(gst::BufferFlags::DISCONT);
    // Parsed outside the lock: the RTP fixed header is twelve bytes.
    let rtp = if is_rtp {
        buffer.map_readable().ok().and_then(|map| {
            let data = map.as_slice();
            (data.len() >= 12).then(|| {
                (
                    data[1] & 0x7f,
                    u16::from_be_bytes([data[2], data[3]]),
                    u32::from_be_bytes([data[4], data[5], data[6], data[7]]),
                    u32::from_be_bytes([data[8], data[9], data[10], data[11]]),
                )
            })
        })
    } else {
        None
    };

    let mut logs: Vec<String> = Vec::new();
    {
        let Ok(mut stage) = stage.lock() else {
            return;
        };
        stage.buffers += 1;
        match pts {
            Some(pts) => {
                if stage.first_pts.is_none() {
                    stage.first_pts = Some(pts);
                    logs.push(format!(
                        "{name} first buffer pts={:.1} dur={} lag={} discont={discont} flags={:?}",
                        ms(pts),
                        fmt_opt(duration),
                        running
                            .map_or_else(|| "-".into(), |rt| format!("{:.1}", signed_ms(rt, pts))),
                        buffer.flags(),
                    ));
                }
                if let Some(end) = stage.last_end {
                    let step = signed_ms(pts, end);
                    if step.abs() >= ms(PTS_JUMP) {
                        stage.pts_jumps += 1;
                        if stage.jump_logged < EVENT_LOG_CAP {
                            stage.jump_logged += 1;
                            logs.push(format!(
                                "{name} pts jump {step:+.1} ms (prev end {:.1} -> pts {:.1}) buffer #{}",
                                ms(end),
                                ms(pts),
                                stage.buffers,
                            ));
                        }
                    }
                }
                stage.last_pts = Some(pts);
                stage.last_end = Some(pts + duration.unwrap_or(gst::ClockTime::ZERO));
                stage.last_lag_ms = running.map(|rt| signed_ms(rt, pts));
            }
            None => stage.no_pts += 1,
        }
        if discont {
            stage.disconts += 1;
            if stage.discont_logged < EVENT_LOG_CAP {
                stage.discont_logged += 1;
                logs.push(format!(
                    "{name} DISCONT buffer #{} pts={} dur={}",
                    stage.buffers,
                    fmt_opt(pts),
                    fmt_opt(duration),
                ));
            }
        }
        if let Some((pt, seq, ts, ssrc)) = rtp {
            if let Some(previous_ssrc) = stage.rtp_ssrc {
                if previous_ssrc != ssrc {
                    stage.ssrc_changes += 1;
                    if stage.rtp_logged < EVENT_LOG_CAP * 2 {
                        stage.rtp_logged += 1;
                        logs.push(format!(
                            "rtp SSRC change {previous_ssrc:08x} -> {ssrc:08x} seq={seq} ts={ts}"
                        ));
                    }
                }
            }
            if let (Some(previous_seq), Some(previous_ts)) = (stage.rtp_seq, stage.rtp_ts) {
                let step = seq.wrapping_sub(previous_seq) as i16;
                if step != 1 {
                    if step > 1 {
                        stage.seq_gaps += 1;
                        stage.seq_missing += (step - 1) as u64;
                    } else {
                        stage.seq_backwards += 1;
                    }
                    if stage.rtp_logged < EVENT_LOG_CAP * 2 {
                        stage.rtp_logged += 1;
                        logs.push(format!(
                            "rtp seq step {step:+} ({previous_seq} -> {seq}) ts step {:+} \
                             pts={} buffer #{}",
                            ts.wrapping_sub(previous_ts) as i32,
                            fmt_opt(pts),
                            stage.buffers,
                        ));
                    }
                }
            } else {
                logs.push(format!(
                    "rtp first packet pt={pt} seq={seq} ts={ts} ssrc={ssrc:08x}"
                ));
            }
            stage.rtp_pt = Some(pt);
            stage.rtp_seq = Some(seq);
            stage.rtp_ts = Some(ts);
            stage.rtp_ssrc = Some(ssrc);
        }
    }
    for message in logs {
        line(pipeline, format_args!("{message}"));
    }
}

fn observe_event(pipeline: &gst::Pipeline, name: &str, stage: &Mutex<Stage>, event: &gst::Event) {
    use gst::EventView;
    match event.view() {
        EventView::Segment(segment) => {
            if let Ok(mut stage) = stage.lock() {
                stage.segments += 1;
            }
            line(
                pipeline,
                format_args!("{name} SEGMENT {:?}", segment.segment()),
            );
        }
        EventView::Caps(caps) => {
            line(pipeline, format_args!("{name} CAPS {}", caps.caps()));
        }
        EventView::StreamStart(_) => line(pipeline, format_args!("{name} STREAM_START")),
        EventView::FlushStart(_) => line(pipeline, format_args!("{name} FLUSH_START")),
        EventView::FlushStop(_) => line(pipeline, format_args!("{name} FLUSH_STOP")),
        EventView::Eos(_) => line(pipeline, format_args!("{name} EOS")),
        EventView::Gap(gap) => {
            let (timestamp, duration) = gap.get();
            let log = {
                let Ok(mut stage) = stage.lock() else { return };
                stage.gaps += 1;
                stage.gap_ms += duration.map_or(0.0, ms);
                let long = duration.is_some_and(|duration| duration >= ALWAYS_LOG_DURATION);
                if stage.gap_logged < EVENT_LOG_CAP || long {
                    stage.gap_logged += 1;
                    Some(stage.gaps)
                } else {
                    None
                }
            };
            if let Some(count) = log {
                let running = pipeline.current_running_time();
                line(
                    pipeline,
                    format_args!(
                        "{name} GAP #{count} ts={:.1} dur={} lag={}",
                        ms(timestamp),
                        fmt_opt(duration),
                        running.map_or_else(
                            || "-".into(),
                            |rt| format!("{:.1}", signed_ms(rt, timestamp))
                        ),
                    ),
                );
            }
        }
        EventView::CustomDownstream(custom) => {
            let Some(structure) = custom.structure() else {
                return;
            };
            if structure.name() != "GstRTPPacketLost" {
                line(pipeline, format_args!("{name} custom event {structure}"));
                return;
            }
            let duration = structure
                .get::<u64>("duration")
                .ok()
                .map(gst::ClockTime::from_nseconds);
            let log = {
                let Ok(mut stage) = stage.lock() else { return };
                stage.lost_events += 1;
                stage.lost_ms += duration.map_or(0.0, ms);
                let long = duration.is_some_and(|duration| duration >= ALWAYS_LOG_DURATION);
                if stage.lost_logged < EVENT_LOG_CAP || long {
                    stage.lost_logged += 1;
                    Some(stage.lost_events)
                } else {
                    None
                }
            };
            if let Some(count) = log {
                line(
                    pipeline,
                    format_args!("{name} PACKET_LOST #{count} {structure}"),
                );
            }
        }
        _ => {}
    }
}

/// A webrtcbin pad appeared on `peer`'s pipeline: when, and in which pipeline state.
pub(super) fn note(pipeline: &gst::Pipeline, peer: &str, pad: &gst::Pad) {
    if !enabled() {
        return;
    }
    let (_, current, pending) = pipeline.state(gst::ClockTime::ZERO);
    line(
        pipeline,
        format_args!(
            "{peer} pad-added {} dir={:?} pipeline={current:?}/{pending:?}",
            pad.name(),
            pad.direction(),
        ),
    );
}

/// `peer`'s pipeline is being set to PLAYING.
pub(super) fn note_play(pipeline: &gst::Pipeline, peer: &str) {
    if !enabled() {
        return;
    }
    let (_, current, pending) = pipeline.state(gst::ClockTime::ZERO);
    line(
        pipeline,
        format_args!("{peer} play() from pipeline={current:?}/{pending:?}"),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The audio probe has the trace, and a callback in the pipeline has the probe.
    #[test]
    fn the_trace_does_not_keep_the_pipeline() {
        initialize_gstreamer().unwrap();
        let pipeline = gst::Pipeline::new();
        let [source, depay, decoder, sink] = ["fakesrc", "identity", "identity", "fakesink"]
            .map(|factory| gst::ElementFactory::make(factory).build().unwrap());
        let elements = [&source, &depay, &decoder, &sink];
        pipeline.add_many(elements).unwrap();
        let pad = source.static_pad("src").unwrap();
        let trace = AudioTrace::install(&pipeline, &pad, &depay, &decoder, &sink, &elements);
        trace.tick(&[]);
        let left = pipeline.downgrade();
        drop(pipeline);
        assert!(left.upgrade().is_none());
        trace.tick(&[]);
    }
}
