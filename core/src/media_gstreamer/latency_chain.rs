//! Where the audio path's reported latency comes from, element by element (#225).
//!
//! #225 measured the audio sink reporting 220 ms more than its own ring, in every run, and nobody
//! could say which element upstream adds it. A sink's `Latency` query walks the whole chain above
//! it, so one number hides every term. This module walks the same chain itself, from the sink
//! upstream, issuing the query at each element's src pad, and prints what each answered:
//! `latency_chain=elem:min/max,…`. The step where `min` jumps names the element that adds it.
//!
//! It descends into bins through their ghost pads (`webrtcbin`, and `rtpbin` inside it), so the
//! jitter buffer and whatever else webrtcbin puts on the receive path appear by name.
//!
//! Next to the chain it prints every sink in the pipeline with its own answer
//! ([`sink_latencies`]): a `GstBin` configures the pipeline at the largest `min` any *live* sink
//! reports, so a send-side sink that answers live with a larger figure (the microphone branch is
//! the candidate #225 names) would raise the receive path's latency without appearing on its chain.
//!
//! Read-only: queries only, nothing is set. Bounded: at most [`MAX_HOPS`] steps.

use super::*;

/// The most steps the walk takes before it stops, whatever it finds.
const MAX_HOPS: usize = 32;

/// One element on the chain and what its src pad answered.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct LatencyHop {
    /// The element's name (`decoded-audio-queue`, `rtpjitterbuffer3`, …).
    pub(super) element: String,
    /// `None` when the query was refused at this step.
    pub(super) answer: Option<LatencyAnswer>,
}

/// A `Latency` query's answer, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct LatencyAnswer {
    pub(super) live: bool,
    pub(super) min_ms: f64,
    /// `None` is unbounded.
    pub(super) max_ms: Option<f64>,
}

impl LatencyAnswer {
    fn from_query(query: &gst::query::Latency) -> Self {
        let (live, min, max) = query.result();
        Self {
            live,
            min_ms: min.nseconds() as f64 / 1_000_000.0,
            max_ms: max.map(|max| max.nseconds() as f64 / 1_000_000.0),
        }
    }

    fn label(&self) -> String {
        format!(
            "{:.1}/{}{}",
            self.min_ms,
            self.max_ms
                .map_or_else(|| "inf".to_string(), |max| format!("{max:.1}")),
            if self.live { "" } else { "(not-live)" },
        )
    }
}

/// `elem:min/max,…`, sink first. A refused step reads `elem:refused`; an empty chain reads `-`.
pub(super) fn format_chain(hops: &[LatencyHop]) -> String {
    if hops.is_empty() {
        return "-".to_string();
    }
    hops.iter()
        .map(|hop| {
            format!(
                "{}:{}",
                hop.element,
                hop.answer
                    .map_or_else(|| "refused".to_string(), |answer| answer.label())
            )
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Ask `pad` what latency is upstream of it.
fn query_pad(pad: &gst::Pad) -> Option<LatencyAnswer> {
    let mut query = gst::query::Latency::new();
    pad.query(&mut query)
        .then(|| LatencyAnswer::from_query(&query))
}

/// The src pad of the real element feeding `sink_pad`, seen through any bin boundary.
///
/// Going *into* a bin: the peer is the bin's ghost src pad, and its target is the inner element's
/// pad (which may itself be a ghost pad of a nested bin). Coming *out* of a bin: the peer is the
/// internal proxy pad of the bin's ghost sink pad, whose parent is that ghost pad; the element
/// feeding it is the ghost pad's own peer outside.
fn feeding_src_pad(sink_pad: &gst::Pad) -> Option<gst::Pad> {
    let mut pad = sink_pad.peer()?;
    for _ in 0..MAX_HOPS {
        if let Some(ghost) = pad.downcast_ref::<gst::GhostPad>() {
            match ghost.target() {
                Some(target) => {
                    pad = target;
                    continue;
                }
                None => return None,
            }
        }
        // The internal pad of a ghost *sink* pad: step out to the ghost pad, then to its peer.
        if let Some(ghost) = pad
            .parent()
            .and_then(|parent| parent.downcast::<gst::GhostPad>().ok())
        {
            pad = ghost.peer()?;
            continue;
        }
        return Some(pad);
    }
    None
}

/// The first linked sink pad of `element`, the one the walk follows upstream.
fn linked_sink_pad(element: &gst::Element) -> Option<gst::Pad> {
    element.sink_pads().into_iter().find(|pad| pad.is_linked())
}

/// Walk from `sink` upstream: the sink's own answer first, then each element's src pad.
pub(super) fn latency_chain(sink: &gst::Element) -> Vec<LatencyHop> {
    let mut hops = Vec::new();
    let mut query = gst::query::Latency::new();
    hops.push(LatencyHop {
        element: sink.name().to_string(),
        answer: sink
            .query(&mut query)
            .then(|| LatencyAnswer::from_query(&query)),
    });
    let mut next = linked_sink_pad(sink);
    while let Some(sink_pad) = next.take() {
        if hops.len() >= MAX_HOPS {
            break;
        }
        let Some(src_pad) = feeding_src_pad(&sink_pad) else {
            break;
        };
        let Some(element) = src_pad.parent_element() else {
            break;
        };
        hops.push(LatencyHop {
            element: element.name().to_string(),
            answer: query_pad(&src_pad),
        });
        next = linked_sink_pad(&element);
    }
    hops
}

/// Every sink element in `pipeline`, at any depth, with its own `Latency` answer:
/// `name:min/max,…`. A live sink's `min` is a candidate for the pipeline's configured latency.
pub(super) fn sink_latencies(pipeline: &gst::Pipeline) -> Vec<LatencyHop> {
    let mut sinks = Vec::new();
    let mut iterator = pipeline.iterate_recurse();
    while let Ok(Some(element)) = iterator.next() {
        if element.is::<gst::Bin>() || !element.element_flags().contains(gst::ElementFlags::SINK) {
            continue;
        }
        let mut query = gst::query::Latency::new();
        sinks.push(LatencyHop {
            element: element.name().to_string(),
            answer: element
                .query(&mut query)
                .then(|| LatencyAnswer::from_query(&query)),
        });
        if sinks.len() >= MAX_HOPS {
            break;
        }
    }
    sinks.sort_by(|a, b| a.element.cmp(&b.element));
    sinks
}

/// The latency the pipeline as a whole answers: what a `GstBin` configures (the largest `min` of
/// its live sinks). `None` when it refuses (not yet prerolled, or no live sink).
pub(super) fn pipeline_latency(pipeline: &gst::Pipeline) -> Option<LatencyAnswer> {
    let mut query = gst::query::Latency::new();
    pipeline
        .query(&mut query)
        .then(|| LatencyAnswer::from_query(&query))
}

/// The sink's own render term: what it reports less what is upstream of it.
///
/// The sink's answer to a `Latency` query is the *whole chain* (#225), so taking it as the sink's
/// render latency counts the jitter buffer and everything else upstream a second time. The step
/// down to the element feeding the sink is the sink's own share. `None` unless both answered and
/// the difference is positive.
pub(super) fn sink_own_latency_ms(hops: &[LatencyHop]) -> Option<f64> {
    let sink = hops.first()?.answer?;
    let upstream = hops.get(1)?.answer?;
    let own = sink.min_ms - upstream.min_ms;
    (own > 0.0).then_some(own)
}

/// The whole picture for one log line: `latency_chain=… latency_sinks=… pipeline_latency_ms=…`.
/// `chain` is [`latency_chain`]'s walk for this tick, taken once and shared with the lead.
pub(super) fn describe(pipeline: &gst::Pipeline, chain: &[LatencyHop]) -> String {
    let configured = pipeline.latency().map_or_else(
        || "unset".to_string(),
        |latency| format!("{:.1}", latency.nseconds() as f64 / 1_000_000.0),
    );
    format!(
        "latency_chain={} latency_sinks={} pipeline_latency_ms={} pipeline_latency_set_ms={}",
        format_chain(chain),
        format_chain(&sink_latencies(pipeline)),
        pipeline_latency(pipeline).map_or_else(|| "-".to_string(), |answer| answer.label()),
        configured,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_gstreamer::tests::skip_without_element;

    fn hop(element: &str, min_ms: f64, max_ms: Option<f64>) -> LatencyHop {
        LatencyHop {
            element: element.into(),
            answer: Some(LatencyAnswer {
                live: true,
                min_ms,
                max_ms,
            }),
        }
    }

    #[test]
    fn the_chain_reads_sink_first_with_refusals_and_unbounded_maxima_named() {
        let hops = vec![
            hop("audio-sink", 280.0, None),
            hop("decoded-audio-queue", 220.0, Some(500.0)),
            LatencyHop {
                element: "audio-decoder".into(),
                answer: None,
            },
        ];
        assert_eq!(
            format_chain(&hops),
            "audio-sink:280.0/inf,decoded-audio-queue:220.0/500.0,audio-decoder:refused"
        );
        assert_eq!(format_chain(&[]), "-");
    }

    /// #225's double count: the sink's answer already holds everything upstream, so its own term
    /// is the step down to the element feeding it.
    #[test]
    fn the_sinks_own_term_is_its_answer_less_the_upstream_answer() {
        let hops = vec![hop("audio-sink", 280.0, None), hop("queue", 220.0, None)];
        assert_eq!(sink_own_latency_ms(&hops), Some(60.0));
        // Nothing upstream answered, or the step is not positive: no own term.
        assert_eq!(sink_own_latency_ms(&hops[..1]), None);
        let flat = vec![hop("audio-sink", 80.0, None), hop("queue", 80.0, None)];
        assert_eq!(sink_own_latency_ms(&flat), None);
    }

    /// A real pipeline with a bin in the middle: the walk goes through the bin's ghost pads to the
    /// element inside it and out again, and every live step answers.
    #[test]
    fn the_walk_descends_into_bins_and_names_every_element() {
        skip_without_element!(
            "the_walk_descends_into_bins_and_names_every_element",
            "audiotestsrc",
            "queue",
            "fakesink"
        );
        let pipeline = gst::Pipeline::new();
        let source = gst::ElementFactory::make("audiotestsrc")
            .name("src")
            .property("is-live", true)
            .build()
            .unwrap();
        let bin = gst::Bin::with_name("middle");
        let inner = gst::ElementFactory::make("queue")
            .name("inner-queue")
            .build()
            .unwrap();
        bin.add(&inner).unwrap();
        bin.add_pad(&gst::GhostPad::with_target(&inner.static_pad("sink").unwrap()).unwrap())
            .unwrap();
        bin.add_pad(&gst::GhostPad::with_target(&inner.static_pad("src").unwrap()).unwrap())
            .unwrap();
        let outer = gst::ElementFactory::make("queue")
            .name("outer-queue")
            .build()
            .unwrap();
        let sink = gst::ElementFactory::make("fakesink")
            .name("sink")
            .property("sync", true)
            .build()
            .unwrap();
        pipeline
            .add_many([&source, bin.upcast_ref(), &outer, &sink])
            .unwrap();
        gst::Element::link_many([&source, bin.upcast_ref(), &outer, &sink]).unwrap();
        pipeline.set_state(gst::State::Playing).unwrap();
        let _ = pipeline.state(gst::ClockTime::from_seconds(5));

        let chain = latency_chain(&sink);
        let names: Vec<&str> = chain.iter().map(|hop| hop.element.as_str()).collect();
        assert_eq!(names, ["sink", "outer-queue", "inner-queue", "src"]);
        assert!(chain.iter().all(|hop| hop.answer.is_some_and(|a| a.live)));
        let line = describe(&pipeline, &chain);
        assert!(line.contains("latency_chain=sink:"), "{line}");
        assert!(line.contains("latency_sinks=sink:"), "{line}");
        pipeline.set_state(gst::State::Null).unwrap();
    }

    /// #225's candidate, as a property of GStreamer rather than of webrtcbin: a second chain in the
    /// same pipeline whose sink does not sync (the shape of a send path's network sink) does not
    /// raise the latency the pipeline configures, however much its live source reports; a second
    /// chain whose sink *does* sync does. Which of the two the microphone branch is inside
    /// webrtcbin is what the live `latency_sinks=` field answers.
    #[test]
    fn only_a_syncing_sink_raises_the_pipelines_latency() {
        skip_without_element!(
            "only_a_syncing_sink_raises_the_pipelines_latency",
            "audiotestsrc",
            "queue",
            "fakesink"
        );
        let configured = |send: Option<bool>| {
            let receive =
                "audiotestsrc is-live=true samplesperbuffer=480 ! queue ! fakesink name=recv sync=true";
            let description = match send {
                None => receive.to_string(),
                Some(sync) => format!(
                    "{receive} audiotestsrc is-live=true samplesperbuffer=9600 ! queue ! \
                     fakesink name=send sync={sync}"
                ),
            };
            let pipeline = gst::parse::launch(&description)
                .unwrap()
                .downcast::<gst::Pipeline>()
                .unwrap();
            pipeline.set_state(gst::State::Playing).unwrap();
            let _ = pipeline.state(gst::ClockTime::from_seconds(5));
            let answer = pipeline_latency(&pipeline).expect("a live pipeline answers");
            pipeline.set_state(gst::State::Null).unwrap();
            answer.min_ms
        };
        // 9600 samples at 44.1 kHz is ~217.7 ms of source latency on the second chain.
        let alone = configured(None);
        let unsynced = configured(Some(false));
        let synced = configured(Some(true));
        assert!(
            (unsynced - alone).abs() < 1.0,
            "an unsynced send sink moved the pipeline from {alone} to {unsynced} ms"
        );
        assert!(synced > 200.0, "a synced send sink only gave {synced} ms");
    }
}
