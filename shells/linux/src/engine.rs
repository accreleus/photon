//! The two places this shell touches the media engine, and the only two.
//!
//! 1. It constructs the candidate the policy drives ([`build_candidate`]).
//! 2. It receives the session's video sink and reads the paintable off it
//!    ([`observe_video_sinks`], [`paintable_of`]).
//!
//! Nothing else about media crosses into the shell. Decoded frames, PCM, SDP, ICE, the pipeline
//! and its restart ladder all stay behind `MediaCandidate`; a `gdk::Paintable` is an opaque
//! handle to "whatever the sink is drawing", which is exactly the seam the architecture reset
//! asks for — the shell renders a rectangle it cannot read.
//!
//! ## Why the sink crosses the thread and the paintable does not
//!
//! The engine calls the observer on its **GStreamer streaming thread**. `glib::Object` is `!Send`
//! — it wraps a raw pointer, and glib-rs is correctly refusing to let a GTK object be moved
//! between threads — so the paintable itself cannot travel. `gst::Element` is `Send + Sync`, so
//! the *sink* travels instead, and the `paintable` property is read on the GTK main thread, which
//! is the only thread where touching it is legal.

use glib::prelude::ObjectExt;
use quasar_client_core::media_candidate::MediaCandidate;
use quasar_client_core::media_gstreamer;

/// Build the GStreamer candidate the policy will drive.
///
/// Kept in one function on purpose: it is the single symbol this crate takes from the engine
/// module, so an engine rename is a one-line change here rather than a sweep.
pub fn build_candidate() -> Box<dyn MediaCandidate> {
    Box::new(media_gstreamer::GstreamerCandidate::new())
}

/// Register the video-sink observer and return the receiver the GTK main thread reads.
///
/// The channel is unbounded, so the streaming thread never blocks on a UI that is busy — a sink
/// handover must not be able to stall the pipeline.
pub fn observe_video_sinks() -> async_channel::Receiver<gst::Element> {
    let (sender, receiver) = async_channel::unbounded::<gst::Element>();
    media_gstreamer::linux::set_video_sink_observer(Box::new(move |sink| {
        // `try_send` on an unbounded channel fails only when the receiver is gone, which means
        // the window is being torn down. Reporting it is right; blocking the streaming thread to
        // wait for a receiver that will never come back is not.
        if sender.try_send(sink).is_err() {
            eprintln!("photon: dropped a video sink — the session view is gone");
        }
    }));
    receiver
}

/// Drop the observer. Called on shutdown so the engine is not holding a channel into a torn-down
/// UI.
pub fn stop_observing_video_sinks() {
    media_gstreamer::linux::clear_video_sink_observer();
}

/// The current session's video sink, for a view that is mounted after the callback already fired.
pub fn current_video_sink() -> Option<gst::Element> {
    media_gstreamer::linux::video_sink()
}

/// Read the sink's paintable. **GTK main thread only.**
///
/// `None` is a normal, expected answer, not a failure: `gtk4paintablesink` publishes its
/// paintable when the pipeline reaches PAUSED, so a sink handed over any earlier has nothing to
/// give yet. The caller leaves the phase overlay up and waits for the next handover rather than
/// treating it as an error — and certainly rather than unwrapping a nullable property.
pub fn paintable_of(sink: &gst::Element) -> Option<gdk4::Paintable> {
    if sink.find_property("paintable").is_none() {
        eprintln!(
            "photon: the engine's video sink has no `paintable` property \
             (is this build using gtk4paintablesink?)"
        );
        return None;
    }
    sink.property_value("paintable")
        .get::<Option<gdk4::Paintable>>()
        .ok()
        .flatten()
}
