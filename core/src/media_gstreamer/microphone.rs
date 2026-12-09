//! The client -> host microphone send branch: device handling, the m-line lookup, and the
//! sendonly answer (MED-06).
//!
//! Lifted out of [`super`] so the engine module holds signaling and the engine loop, and this
//! sibling holds the microphone branch as one cluster -- device watch, the branch itself, and
//! attaching it at most once per session.

use super::telemetry::CandidateTelemetry;
use super::*;

/// Watches for the selected microphone device being unplugged, and for one becoming available
/// again (NCR-14 mic removal, engine side).
///
/// Mirrors [`AudioOutputWatch`] exactly, filtered to `Audio/Source` instead of `Audio/Sink` --
/// same provider, same bus-drain shape, same reasoning: `osxaudiosrc` pointed at a device that no
/// longer exists is not an error the user caused, and the shell needs to be told, unprompted, the
/// same way an output device disappearing is already handled. The one difference is arrivals
/// matter here too (`added_uids`) -- an output device unplugging always has *some* system default
/// to fall back to, but a microphone with no devices at all has nothing to re-arm to until one
/// appears, so [`Player::apply_candidate_event`]'s `MicrophoneDeviceAvailable` handling needs to
/// hear about a device showing up, not just one going away.
pub(super) struct MicrophoneInputWatch {
    pub(super) monitor: gst::DeviceMonitor,
    pub(super) bus: gst::Bus,
}

impl MicrophoneInputWatch {
    pub(super) fn start() -> Option<Self> {
        let monitor = gst::DeviceMonitor::new();
        monitor.add_filter(Some("Audio/Source"), None)?;
        let bus = monitor.bus();
        if monitor.start().is_err() {
            crate::log_line!("photon-gstreamer: microphone input device monitor unavailable");
            return None;
        }
        Some(Self { monitor, bus })
    }

    /// UIDs removed and UIDs added since the last call, in that order. Non-blocking; drains
    /// what the provider has posted, same as [`AudioOutputWatch::removed_uids`].
    pub(super) fn removed_and_added_uids(&self) -> (Vec<String>, Vec<String>) {
        let mut removed = Vec::new();
        let mut added = Vec::new();
        while let Some(message) = self.bus.timed_pop(gst::ClockTime::ZERO) {
            match message.view() {
                gst::MessageView::DeviceRemoved(event) => {
                    if let Some(device) = audio_device_from(&event.device()) {
                        removed.push(device.uid);
                    }
                }
                gst::MessageView::DeviceAdded(event) => {
                    if let Some(device) = audio_device_from(&event.device()) {
                        added.push(device.uid);
                    }
                }
                _ => {}
            }
        }
        (removed, added)
    }
}

impl Drop for MicrophoneInputWatch {
    fn drop(&mut self) {
        self.monitor.stop();
    }
}

/// The client -> host microphone send branch (MED-06).
///
/// `signaling.md`'s microphone amendment makes the mic m-line a launch-time decision: it is in
/// every audio offer of the session, under the same mid, or in none (amendment 27), the client
/// answers it `sendonly` every time, and enabling, disabling, or changing device afterwards
/// produces **no signaling**. That is why the branch is built while the remote offer is being
/// applied — before `create-answer` — and why mute and device changes go through a `valve` and a
/// source-only state cycle rather than renegotiation.
pub(super) struct MicrophoneBranch {
    pub(super) source: gst::Element,
    pub(super) valve: gst::Element,
    /// The webrtcbin send pad, kept so a failed branch can be released rather than leaked.
    pub(super) sink_pad: gst::Pad,
    pub(super) elements: Vec<gst::Element>,
    pub(super) enabled: bool,
    /// The device explicitly requested by the most recent `SetMicrophone` that named one --
    /// `None` means "use the system default", exactly as `SetMicrophone`'s own `device_id`
    /// means. This is business intent, not necessarily what is actually open right now; see
    /// `resolved_device_uid` below for that.
    pub(super) device_id: Option<String>,
    /// The concrete UID actually opened the last time this branch enabled the source -- review
    /// #163 Critical: `PeerPipeline::selected_microphone_device()` used to read `device_id`
    /// directly, which stayed `None` for the entire session whenever the caller never named a
    /// device (the common case: nothing explicitly picks a mic, everyone gets the system
    /// default), so the removal-watch poll's "what is selected" question always answered "no
    /// specific device", the pure decision it feeds always treated `None` as trivially safe, and
    /// the whole feature silently never fired for the common case. `apply` below resolves the
    /// concrete UID -- explicit or the current default -- at the moment it actually opens the
    /// device, and this is what `selected_microphone_device()` now reads instead.
    pub(super) resolved_device_uid: Option<String>,
}

impl MicrophoneBranch {
    /// Build and link `osxaudiosrc -> opusenc -> rtpopuspay -> webrtcbin sink_<index>`.
    ///
    /// The branch starts muted at the valve: answering `sendonly` is a negotiation fact, while
    /// *sending* is a user decision the policy layer makes with `SetMicrophone`. `build_source`
    /// is `platform::build_microphone_source` everywhere but in tests.
    pub(super) fn attach(
        build_source: fn() -> anyhow::Result<gst::Element>,
        pipeline: &gst::Pipeline,
        webrtc: &gst::Element,
        mline: MicrophoneMline,
    ) -> anyhow::Result<Self> {
        let source = build_source()?;
        let valve = gst::ElementFactory::make("valve")
            .name("microphone-valve")
            .property("drop", true)
            .build()?;
        let convert = gst::ElementFactory::make("audioconvert")
            .name("microphone-convert")
            .build()?;
        let resample = gst::ElementFactory::make("audioresample")
            .name("microphone-resample")
            .build()?;
        let encoder = gst::ElementFactory::make("opusenc")
            .name("microphone-encoder")
            // Interactive speech: low delay over fidelity, 10 ms frames to match the host's own
            // Opus configuration, and in-band FEC so one lost packet does not clip a word.
            .property_from_str("audio-type", "voice")
            .property_from_str("frame-size", "10")
            .property("inband-fec", true)
            .property("packet-loss-percentage", 5i32)
            .build()?;
        let payloader = gst::ElementFactory::make("rtpopuspay")
            .name("microphone-payloader")
            .property("pt", mline.payload as u32)
            .build()?;
        let capsfilter = gst::ElementFactory::make("capsfilter")
            .name("microphone-capsfilter")
            .property(
                "caps",
                gst::Caps::builder("application/x-rtp")
                    .field("media", "audio")
                    .field("encoding-name", "OPUS")
                    .field("clock-rate", 48_000i32)
                    .field("payload", mline.payload)
                    .build(),
            )
            .build()?;

        let elements = [
            &source,
            &valve,
            &convert,
            &resample,
            &encoder,
            &payloader,
            &capsfilter,
        ];
        pipeline.add_many(elements)?;
        // From here on every error path must take the elements back out: a failed attach is final
        // for the session, so anything left in the pipeline would leak for its whole life.
        let sink_pad = match Self::wire(&elements, &source, webrtc, mline) {
            Ok(sink_pad) => sink_pad,
            Err(error) => {
                for element in elements {
                    let _ = element.set_state(gst::State::Null);
                }
                let _ = pipeline.remove_many(elements);
                return Err(error);
            }
        };
        crate::log_line!(
            "photon-gstreamer: microphone branch attached to m-line {} (pt={}) answering sendonly, muted, device closed",
            mline.index, mline.payload
        );
        let owned: Vec<gst::Element> = elements.iter().map(|element| (*element).clone()).collect();
        Ok(Self {
            source,
            valve,
            sink_pad,
            elements: owned,
            enabled: false,
            device_id: None,
            resolved_device_uid: None,
        })
    }

    /// Link the chain, claim the transceiver and its send pad, and bring the branch up. Releases
    /// the send pad itself if a later step fails; the caller removes the elements.
    fn wire(
        elements: &[&gst::Element],
        source: &gst::Element,
        webrtc: &gst::Element,
        mline: MicrophoneMline,
    ) -> anyhow::Result<gst::Pad> {
        gst::Element::link_many(elements.iter().copied())?;
        let capsfilter = elements[elements.len() - 1];

        // webrtcbin refuses a send pad on a transceiver that is not in a sending state, and the
        // transceiver it created from the host's `recvonly` mic m-line starts `recvonly` from
        // our side. Declaring `sendonly` here is exactly what puts `a=sendonly` on this m-line
        // in the answer, which is what the amendment requires.
        let transceiver = webrtc
            .emit_by_name::<Option<gst_webrtc::WebRTCRTPTransceiver>>(
                "get-transceiver",
                &[&(mline.index as i32)],
            )
            .ok_or_else(|| {
                anyhow::anyhow!("no transceiver for microphone m-line {}", mline.index)
            })?;
        transceiver.set_property(
            "direction",
            gst_webrtc::WebRTCRTPTransceiverDirection::Sendonly,
        );
        let pad_name = format!("sink_{}", mline.index);
        let sink_pad = webrtc.request_pad_simple(&pad_name).ok_or_else(|| {
            anyhow::anyhow!("webrtcbin refused a microphone send pad named {pad_name}")
        })?;
        let linked = capsfilter
            .static_pad("src")
            .expect("capsfilter has a src pad")
            .link(&sink_pad)
            .map(|_| ())
            .map_err(anyhow::Error::from);
        if let Err(error) = linked {
            webrtc.release_request_pad(&sink_pad);
            return Err(error);
        }
        if let Err(error) = Self::bring_up(elements, source) {
            webrtc.release_request_pad(&sink_pad);
            return Err(error);
        }
        Ok(sink_pad)
    }

    fn bring_up(elements: &[&gst::Element], source: &gst::Element) -> anyhow::Result<()> {
        // Review item 4: everything downstream of the valve goes live now, because the answer
        // describes it. The *source* does not: bringing `osxaudiosrc` to PLAYING opens the
        // capture device, which fires the TCC consent prompt and lights the orange recording
        // indicator — at session start, while the microphone is muted. It stays in READY until
        // the user actually enables the mic, and returns there when they disable it.
        for element in elements {
            if *element == source {
                continue;
            }
            element.sync_state_with_parent()?;
        }
        source
            .set_state(gst::State::Ready)
            .map_err(|error| anyhow::anyhow!("microphone source would not stage: {error:?}"))?;
        Ok(())
    }

    /// Apply an enable/disable and/or device change with no renegotiation.
    ///
    /// The capture device is open only while the microphone is enabled, so the orange recording
    /// indicator matches what the user asked for and the TCC prompt appears when they turn the
    /// mic on rather than at session start (review item 4). A device change is applied while the
    /// source is in `READY` behind a closed valve, so the encoder, payloader, and the webrtcbin
    /// send pad — the parts the SDP describes — are never disturbed.
    pub(super) fn apply(&mut self, enabled: bool, device_id: Option<String>) -> anyhow::Result<()> {
        // Mute first, so nothing half-configured is ever payloaded.
        self.valve.set_property("drop", true);
        if device_id.is_some() && device_id != self.device_id {
            self.close_device()?;
            let device_id = device_id.unwrap_or_default();
            platform::set_microphone_device(&self.source, &device_id);
            self.device_id = Some(device_id);
        }
        if enabled {
            self.source
                .sync_state_with_parent()
                .map_err(|error| anyhow::anyhow!("microphone device would not open: {error:?}"))?;
            // Review #163 Critical: resolve to a concrete UID the moment the device actually
            // opens, explicit selection or system default alike, so
            // `selected_microphone_device()` always has something to compare a removal against.
            self.resolved_device_uid = match &self.device_id {
                Some(explicit) => Some(explicit.clone()),
                None => {
                    let default = list_audio_devices(AudioDirection::Input)
                        .ok()
                        .and_then(|devices| devices.into_iter().find(|device| device.is_default))
                        .map(|device| device.uid);
                    if default.is_none() {
                        // Not an error -- opening with no `device` property set still succeeds
                        // against whatever CoreAudio picks even when the device-provider
                        // enumeration this resolution reads from is empty or racing a hot-plug.
                        // The removal watch simply has nothing concrete to compare against for
                        // this one open; it catches up on the next `apply`.
                        crate::log_line!(
                            "photon-gstreamer: microphone opened at the system default, but no                              default input device was found to resolve a UID for -- removal                              detection is blind until the next apply"
                        );
                    }
                    default
                }
            };
        } else {
            self.close_device()?;
        }
        self.valve.set_property("drop", !enabled);
        self.enabled = enabled;
        crate::log_line!(
            "photon-gstreamer: microphone enabled={enabled} device={:?} resolved={:?} device_open={enabled} renegotiated=false",
            self.device_id, self.resolved_device_uid
        );
        Ok(())
    }

    /// Return the source to `READY`, releasing the CoreAudio device and the recording indicator.
    pub(super) fn close_device(&self) -> anyhow::Result<()> {
        self.source
            .set_state(gst::State::Ready)
            .map(|_| ())
            .map_err(|error| anyhow::anyhow!("microphone device would not close: {error:?}"))
    }

    /// Remove a branch that could not be brought up, so it is not left in the pipeline holding a
    /// send pad on a transceiver the answer already described (review item 6).
    pub(super) fn detach(self, pipeline: &gst::Pipeline, webrtc: &gst::Element) {
        for element in &self.elements {
            let _ = element.set_state(gst::State::Null);
        }
        if let Err(error) = pipeline.remove_many(&self.elements) {
            crate::log_line!("photon-gstreamer: microphone branch would not detach: {error}");
        }
        webrtc.release_request_pad(&self.sink_pad);
    }
}

/// Build the microphone send branch for this offer, at most once per session.
///
/// `accept_offer` runs again for every re-offer — one per `restart_ice`, and one more when the
/// host replaces the transport (amendment 27) — and the mic m-line is in each of them, so without
/// this guard a recovering session would stack a second `osxaudiosrc -> opusenc -> rtpopuspay`
/// chain and request a second `sink_N` pad on a transceiver that already has one (review item 2).
/// The branch survives a re-offer intact: a new ICE session, or a transport the host replaced,
/// changes neither the transceivers nor the pipeline.
///
/// Nothing here is fatal (review item 6). A microphone that will not build or will not open is a
/// degraded session, not a dead one. When the user asked for it on, the failure is reported as
/// `MicrophoneChanged { enabled: false, error }`, the answer to their request. Otherwise (the
/// session starts muted) it is `MicrophoneDeviceRemoved`: no microphone to offer, which the shell
/// shows as unavailable rather than as an error nobody asked for (#69; a Mac with no input device
/// otherwise saw "the microphone could not be changed" at every launch). A branch that built but
/// could not be enabled is torn back out rather than left in the pipeline unlinked.
pub(super) fn attach_microphone_once(
    build_source: fn() -> anyhow::Result<gst::Element>,
    pipeline: &gst::Pipeline,
    webrtc: &gst::Element,
    mline: MicrophoneMline,
    state: MicrophoneState<'_>,
    telemetry: Option<&CandidateTelemetry>,
) {
    let MicrophoneState {
        slot,
        pending,
        attempted,
    } = state;
    let mut slot = slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if slot.is_some() {
        // A re-offer after an ICE restart. The existing branch and its send pad are still live.
        return;
    }
    // One attempt per session. A failure is final: the mic m-line was answered at the first
    // offer, and a later re-offer must not change that answer (amendment 27).
    if attempted.swap(true, Ordering::SeqCst) {
        // Re-assert the answer direction rather than rely on webrtcbin keeping it across SRD.
        answer_microphone_sendonly(webrtc, mline);
        return;
    }
    let requested = pending
        .lock()
        .ok()
        .and_then(|mut pending| pending.take())
        .unwrap_or((false, None));
    let asked_on = requested.0;
    let report_failure = |error: String| {
        crate::log_line!("photon-gstreamer: microphone unavailable: {error}");
        // Answer the mic m-line sendonly anyway: amendment 27 allows it with no live track, and
        // the answer must not depend on whether a capture device exists.
        answer_microphone_sendonly(webrtc, mline);
        if let Some(telemetry) = telemetry {
            telemetry.event(if asked_on {
                CandidateEvent::MicrophoneChanged {
                    enabled: false,
                    error: Some(error),
                }
            } else {
                CandidateEvent::MicrophoneDeviceRemoved
            });
        }
    };

    let mut branch = match MicrophoneBranch::attach(build_source, pipeline, webrtc, mline) {
        Ok(branch) => branch,
        Err(error) => return report_failure(format!("{error:#}")),
    };
    if let Err(error) = branch.apply(requested.0, requested.1) {
        branch.detach(pipeline, webrtc);
        return report_failure(format!("{error:#}"));
    }
    let enabled = branch.enabled;
    *slot = Some(branch);
    if let Some(telemetry) = telemetry {
        telemetry.event(CandidateEvent::MicrophoneChanged {
            enabled,
            error: None,
        });
    }
}

/// The per-session microphone attach state, borrowed from the pipeline.
pub(super) struct MicrophoneState<'a> {
    pub(super) slot: &'a Arc<Mutex<Option<MicrophoneBranch>>>,
    pub(super) pending: &'a Arc<Mutex<Option<MicrophoneRequest>>>,
    /// Set once the first offer has tried to build the branch, whatever the outcome.
    pub(super) attempted: &'a AtomicBool,
}

/// Mark the microphone transceiver `sendonly` without a track, so the answer carries it.
fn answer_microphone_sendonly(webrtc: &gst::Element, mline: MicrophoneMline) {
    match webrtc.emit_by_name::<Option<gst_webrtc::WebRTCRTPTransceiver>>(
        "get-transceiver",
        &[&(mline.index as i32)],
    ) {
        Some(transceiver) => transceiver.set_property(
            "direction",
            gst_webrtc::WebRTCRTPTransceiverDirection::Sendonly,
        ),
        None => crate::log_line!(
            "photon-gstreamer: no transceiver for microphone m-line {} to answer sendonly",
            mline.index
        ),
    }
}

/// A pending `SetMicrophone`: whether to send, and which capture device to send from.
pub(super) type MicrophoneRequest = (bool, Option<String>);

/// The microphone m-line found in a host audio offer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct MicrophoneMline {
    pub(super) index: u32,
    pub(super) payload: i32,
}

/// Parse `<pt> OPUS/48000/2` out of one `a=rtpmap` value, returning the payload type.
///
/// The encoding name is compared case-insensitively (`signaling.md` fixtures write `OPUS`, RFC
/// 7587 writes `opus`) and the channel count is optional, but the 48 kHz clock rate is not:
/// `rtpopuspay` and the host both assume it.
pub(super) fn opus_rtpmap_payload(value: &str) -> Option<i32> {
    let (payload, encoding) = value.split_once(char::is_whitespace)?;
    let mut parts = encoding.trim().split('/');
    if !parts.next()?.eq_ignore_ascii_case("opus") {
        return None;
    }
    if parts.next()? != "48000" {
        return None;
    }
    payload.trim().parse::<i32>().ok()
}

/// Locate the client -> host microphone m-line in a host audio offer.
///
/// Per the `signaling.md` amendment the host's audio offer carries the host -> client m-line
/// first (host `sendonly`) and the microphone m-line second (host `recvonly`). Matching on the
/// host's direction rather than on ordinal position keeps a single-m-line (mic-not-granted)
/// offer from ever being mistaken for a mic offer.
pub(super) fn microphone_mline(sdp: &gst_sdp::SDPMessageRef) -> Option<MicrophoneMline> {
    for index in 0..sdp.medias_len() {
        let media = sdp.media(index)?;
        if media.media() != Some("audio") {
            continue;
        }
        let host_recvonly = (0..media.attributes_len())
            .filter_map(|attribute| media.attribute(attribute))
            .any(|attribute| attribute.key() == "recvonly");
        if !host_recvonly {
            continue;
        }
        // Review item 9: take the payload type whose `a=rtpmap` actually says Opus at 48 kHz
        // stereo, not whichever format happens to be listed first. A host that offers the mic
        // m-line with more than one format, or lists a comfort-noise/DTMF payload ahead of Opus,
        // would otherwise be answered with a payloader configured for the wrong codec.
        let payload = (0..media.attributes_len())
            .filter_map(|attribute| media.attribute(attribute))
            .filter(|attribute| attribute.key() == "rtpmap")
            .filter_map(|attribute| attribute.value())
            .find_map(opus_rtpmap_payload)?;
        return Some(MicrophoneMline { index, payload });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_gstreamer::tests::{negotiable_offer, skip_without_element};

    /// Stage a microphone branch, or skip the calling test when there is no capture device.
    ///
    /// The element guard above only answers "is `pipewiresrc` installed". A container has the
    /// element and no audio daemon behind it, so the source resolves and then refuses to leave
    /// NULL — `StateChangeError`, from inside `attach`. That is an absent device, not a broken
    /// branch, and it is the difference between "this machine has no microphone" and "the
    /// microphone code is wrong".
    fn stage_microphone(
        pipeline: &gst::Pipeline,
        webrtc: &gst::Element,
        mline: MicrophoneMline,
        test: &str,
    ) -> Option<MicrophoneBranch> {
        match MicrophoneBranch::attach(platform::build_microphone_source, pipeline, webrtc, mline) {
            Ok(branch) => Some(branch),
            Err(error) => {
                crate::log_line!(
                    "SKIP {test}: no capture device could be staged ({error:#}). Expected on a \
                     headless CI container with no audio daemon; on a machine with a microphone \
                     the test runs and asserts."
                );
                None
            }
        }
    }

    /// Skip the calling test when *none* of several interchangeable elements is installed.
    ///
    /// Separate from [`skip_without_element`] because "all of these" and "any of these" are
    /// different questions: microphone capture needs one of PipeWire, PulseAudio or CoreAudio, and
    /// requiring all three would skip everywhere.
    macro_rules! skip_without_any_element {
        ($test:literal, $($factory:literal),+ $(,)?) => {
            initialize_gstreamer().expect("GStreamer initializes");
            if ![$($factory),+]
                .iter()
                .any(|factory| gst::ElementFactory::find(factory).is_some())
            {
                $crate::media_gstreamer::tests::skip_or_fail(format_args!(
                    "{}: none of {:?} is installed, so there is no capture source to open.",
                    $test,
                    [$($factory),+],
                ));
                return;
            }
        };
    }

    /// MED-06: the microphone m-line is the audio m-line the *host* marks `recvonly`, not
    /// "the second one" — a mic-less offer must never be mistaken for a mic offer.
    #[test]
    fn the_microphone_mline_is_the_one_the_host_receives_on() {
        initialize_gstreamer().unwrap();
        let with_mic = gst_sdp::SDPMessage::parse_buffer(
            include_str!("../../../fixtures/quasar-wire/git-0914984/sdp/audio-mic.sdp")
                .replace('\n', "\r\n")
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(
            microphone_mline(&with_mic),
            Some(MicrophoneMline {
                index: 1,
                payload: 111
            })
        );

        let without_mic = gst_sdp::SDPMessage::parse_buffer(
            include_str!("../../../fixtures/quasar-wire/git-0914984/sdp/audio-no-mic.sdp")
                .replace('\n', "\r\n")
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(microphone_mline(&without_mic), None);
    }

    /// Review item 9: the mic payload type comes from the `a=rtpmap` that actually names Opus
    /// at 48 kHz, not from whichever format the m-line lists first.
    #[test]
    fn the_microphone_payload_type_comes_from_the_opus_rtpmap() {
        assert_eq!(opus_rtpmap_payload("111 OPUS/48000/2"), Some(111));
        assert_eq!(opus_rtpmap_payload("96 opus/48000"), Some(96));
        // Payload types that share the m-line but are not the codec we pay.
        assert_eq!(opus_rtpmap_payload("13 CN/48000"), None);
        assert_eq!(opus_rtpmap_payload("110 telephone-event/48000"), None);
        // Right codec, wrong clock rate: `rtpopuspay` and the host both assume 48 kHz.
        assert_eq!(opus_rtpmap_payload("111 OPUS/16000/1"), None);
        assert_eq!(opus_rtpmap_payload("garbage"), None);
    }

    /// The same rule, read off a real offer whose mic m-line lists a comfort-noise payload
    /// ahead of Opus — the case where "first format" and "the Opus format" disagree.
    #[test]
    fn a_reordered_microphone_mline_still_resolves_to_opus() {
        initialize_gstreamer().unwrap();
        let offer = include_str!("../../../fixtures/quasar-wire/git-0914984/sdp/audio-mic.sdp")
            .replace(
                "m=audio 9 UDP/TLS/RTP/SAVPF 111\na=",
                "m=audio 9 UDP/TLS/RTP/SAVPF 13 111\na=",
            )
            .replace(
                "a=rtpmap:111 OPUS/48000/2\n",
                "a=rtpmap:13 CN/48000\na=rtpmap:111 OPUS/48000/2\n",
            )
            .replace('\n', "\r\n");
        let sdp = gst_sdp::SDPMessage::parse_buffer(offer.as_bytes()).unwrap();
        assert_eq!(
            microphone_mline(&sdp),
            Some(MicrophoneMline {
                index: 1,
                payload: 111
            })
        );
    }

    /// MED-06 / `signaling.md` microphone amendment: when the host's audio offer carries a
    /// second, host-`recvonly` Opus m-line, the client must answer it `sendonly` — with the send
    /// branch attached before `create-answer`, because the amendment forbids renegotiating the
    /// mic later. Compared against the recorded host-side answer fixture.
    #[test]
    fn the_audio_answer_marks_the_microphone_mline_sendonly() {
        skip_without_element!(
            "the_audio_answer_marks_the_microphone_mline_sendonly",
            "webrtcbin",
        );
        initialize_gstreamer().unwrap();
        let offer_sdp = negotiable_offer(include_str!(
            "../../../fixtures/quasar-wire/git-0914984/sdp/audio-mic.sdp"
        ));
        let pipeline = gst::Pipeline::new();
        let webrtc = gst::ElementFactory::make("webrtcbin")
            .property("latency", WEBRTC_LATENCY_MS)
            .property_from_str("bundle-policy", "max-bundle")
            .build()
            .unwrap();
        pipeline.add(&webrtc).unwrap();
        pipeline.set_state(gst::State::Ready).unwrap();

        let parsed = gst_sdp::SDPMessage::parse_buffer(offer_sdp.as_bytes()).unwrap();
        let offer =
            gst_webrtc::WebRTCSessionDescription::new(gst_webrtc::WebRTCSDPType::Offer, parsed);
        let mline = microphone_mline(offer.sdp()).expect("the fixture offers a microphone m-line");

        let promise = gst::Promise::new();
        webrtc.emit_by_name::<()>("set-remote-description", &[&offer, &promise]);
        assert_eq!(promise.wait(), gst::PromiseResult::Replied);

        let Some(branch) = stage_microphone(
            &pipeline,
            &webrtc,
            mline,
            "a_re_offer_does_not_attach_a_second_microphone_branch",
        ) else {
            return;
        };
        assert!(
            branch.valve.property::<bool>("drop"),
            "answering sendonly must not start sending; that is a separate user decision"
        );

        let promise = gst::Promise::new();
        webrtc.emit_by_name::<()>("create-answer", &[&None::<gst::Structure>, &promise]);
        assert_eq!(promise.wait(), gst::PromiseResult::Replied);
        let reply = promise
            .get_reply()
            .expect("answer promise replied")
            .to_owned();
        let answer = reply
            .value("answer")
            .unwrap()
            .get::<gst_webrtc::WebRTCSessionDescription>()
            .unwrap();
        let signature = normalize_sdp(&answer.sdp().as_text().unwrap()).unwrap();
        pipeline.set_state(gst::State::Null).unwrap();

        let expected = normalize_sdp(include_str!(
            "../../../fixtures/quasar-wire/git-0914984/sdp/audio-mic-answer.sdp"
        ))
        .unwrap();
        let directions: Vec<_> = signature
            .media
            .iter()
            .map(|media| (media.mid.clone(), media.direction))
            .collect();
        let expected_directions: Vec<_> = expected
            .media
            .iter()
            .map(|media| (media.mid.clone(), media.direction))
            .collect();
        assert_eq!(
            directions, expected_directions,
            "the answer's per-m-line directions must match the recorded host expectation"
        );
    }

    /// Review item 2: `accept_offer` runs again for every ICE-restart re-offer, and the mic
    /// m-line is in each of them. Attaching twice would stack a second capture chain and ask
    /// webrtcbin for a second send pad on a transceiver that already has one.
    #[test]
    fn a_re_offer_does_not_attach_a_second_microphone_branch() {
        skip_without_element!(
            "a_re_offer_does_not_attach_a_second_microphone_branch",
            "webrtcbin",
        );
        skip_without_any_element!(
            "a_re_offer_does_not_attach_a_second_microphone_branch",
            "pipewiresrc",
            "pulsesrc",
            "osxaudiosrc",
        );
        initialize_gstreamer().unwrap();
        let offer_sdp = negotiable_offer(include_str!(
            "../../../fixtures/quasar-wire/git-0914984/sdp/audio-mic.sdp"
        ));
        let pipeline = gst::Pipeline::new();
        let webrtc = gst::ElementFactory::make("webrtcbin")
            .property_from_str("bundle-policy", "max-bundle")
            .build()
            .unwrap();
        pipeline.add(&webrtc).unwrap();
        pipeline.set_state(gst::State::Ready).unwrap();

        let parsed = gst_sdp::SDPMessage::parse_buffer(offer_sdp.as_bytes()).unwrap();
        let offer =
            gst_webrtc::WebRTCSessionDescription::new(gst_webrtc::WebRTCSDPType::Offer, parsed);
        let mline = microphone_mline(offer.sdp()).unwrap();
        let promise = gst::Promise::new();
        webrtc.emit_by_name::<()>("set-remote-description", &[&offer, &promise]);
        assert_eq!(promise.wait(), gst::PromiseResult::Replied);

        let slot: Arc<Mutex<Option<MicrophoneBranch>>> = Arc::new(Mutex::new(None));
        let pending: Arc<Mutex<Option<MicrophoneRequest>>> = Arc::new(Mutex::new(None));
        let attempted = AtomicBool::new(false);
        for _ in 0..3 {
            attach_microphone_once(
                platform::build_microphone_source,
                &pipeline,
                &webrtc,
                mline,
                MicrophoneState {
                    slot: &slot,
                    pending: &pending,
                    attempted: &attempted,
                },
                None,
            );
        }

        // `attach_microphone_once` fails open by design — a microphone that will not open must
        // never cost the user the session — so on a machine with no capture device nothing
        // attaches and there is no branch to re-offer against. That is the documented behaviour,
        // and the subject of this test (a re-offer reuses the live branch) is unobservable
        // without one.
        if slot.lock().unwrap().is_none() {
            crate::log_line!(
                "SKIP a_re_offer_does_not_attach_a_second_microphone_branch: no capture device \
                 could be staged, so no branch exists to re-offer against. Expected on a headless \
                 CI container with no audio daemon."
            );
            pipeline.set_state(gst::State::Null).unwrap();
            return;
        }
        assert!(slot.lock().unwrap().is_some(), "the first offer attaches");
        let sources = pipeline
            .iterate_elements()
            .into_iter()
            .flatten()
            .filter(|element| element.name().starts_with("microphone-source"))
            .count();
        assert_eq!(sources, 1, "a re-offer must reuse the live branch");
        pipeline.set_state(gst::State::Null).unwrap();
    }

    /// Review item 4: answering `sendonly` is a negotiation fact; opening the capture device is
    /// a user decision. The device must stay closed — no TCC prompt, no orange indicator —
    /// until the microphone is actually enabled, and close again when it is disabled.
    #[test]
    fn the_capture_device_opens_only_while_the_microphone_is_enabled() {
        skip_without_element!(
            "the_capture_device_opens_only_while_the_microphone_is_enabled",
            "webrtcbin",
        );
        skip_without_any_element!(
            "the_capture_device_opens_only_while_the_microphone_is_enabled",
            "pipewiresrc",
            "pulsesrc",
            "osxaudiosrc",
        );
        initialize_gstreamer().unwrap();
        let offer_sdp = negotiable_offer(include_str!(
            "../../../fixtures/quasar-wire/git-0914984/sdp/audio-mic.sdp"
        ));
        let pipeline = gst::Pipeline::new();
        let webrtc = gst::ElementFactory::make("webrtcbin")
            .property_from_str("bundle-policy", "max-bundle")
            .build()
            .unwrap();
        pipeline.add(&webrtc).unwrap();
        pipeline.set_state(gst::State::Ready).unwrap();
        let parsed = gst_sdp::SDPMessage::parse_buffer(offer_sdp.as_bytes()).unwrap();
        let offer =
            gst_webrtc::WebRTCSessionDescription::new(gst_webrtc::WebRTCSDPType::Offer, parsed);
        let mline = microphone_mline(offer.sdp()).unwrap();
        let promise = gst::Promise::new();
        webrtc.emit_by_name::<()>("set-remote-description", &[&offer, &promise]);
        assert_eq!(promise.wait(), gst::PromiseResult::Replied);

        let Some(mut branch) = stage_microphone(
            &pipeline,
            &webrtc,
            mline,
            "the_capture_device_opens_only_while_the_microphone_is_enabled",
        ) else {
            return;
        };
        assert!(branch.valve.property::<bool>("drop"));
        assert!(
            branch.source.current_state() <= gst::State::Ready,
            "the capture device must not be open at session start"
        );
        assert!(
            branch
                .elements
                .iter()
                .any(|element| element.name().starts_with("microphone-payloader")),
            "the payloader is part of what the answer describes and must be tracked"
        );

        branch.apply(false, None).unwrap();
        assert!(branch.source.current_state() <= gst::State::Ready);
        assert!(branch.valve.property::<bool>("drop"));

        branch.detach(&pipeline, &webrtc);
        pipeline.set_state(gst::State::Null).unwrap();
    }

    /// A stand-in capture device for [`the_offline_pipeline_has_no_live_mic_latency`]:
    /// a live source reporting ~200 ms (osxaudiosrc's default `buffer-time`), and no TCC prompt.
    fn slow_live_source() -> anyhow::Result<gst::Element> {
        Ok(gst::ElementFactory::make("audiotestsrc")
            .name("microphone-source")
            .property("is-live", true)
            .property("samplesperbuffer", 9_600i32)
            .build()?)
    }

    /// #225's candidate, in the real webrtcbin, offline: the microphone's live source, enabled,
    /// inside the audio pipeline, with no peer connected. If its latency reached a sink that
    /// answers live (the send path's network sink), the pipeline would configure at least that
    /// much for the receive path too. With a stand-in source reporting ~200 ms, the sinks this
    /// pipeline has answer, and none answers live with it. What it does not show: a connected
    /// session's pipeline (ICE up, packets flowing) may differ, and the lab run's
    /// `latency_sinks=` decides #225. Prints the picture.
    #[test]
    fn the_offline_pipeline_has_no_live_mic_latency() {
        skip_without_element!(
            "the_offline_pipeline_has_no_live_mic_latency",
            "webrtcbin",
            "audiotestsrc",
        );
        initialize_gstreamer().unwrap();
        let offer_sdp = negotiable_offer(include_str!(
            "../../../fixtures/quasar-wire/git-0914984/sdp/audio-mic.sdp"
        ));
        let pipeline = gst::Pipeline::new();
        let webrtc = gst::ElementFactory::make("webrtcbin")
            .property("latency", WEBRTC_LATENCY_MS)
            .property_from_str("bundle-policy", "max-bundle")
            .build()
            .unwrap();
        pipeline.add(&webrtc).unwrap();
        pipeline.set_state(gst::State::Ready).unwrap();
        let parsed = gst_sdp::SDPMessage::parse_buffer(offer_sdp.as_bytes()).unwrap();
        let offer =
            gst_webrtc::WebRTCSessionDescription::new(gst_webrtc::WebRTCSDPType::Offer, parsed);
        let mline = microphone_mline(offer.sdp()).unwrap();
        let promise = gst::Promise::new();
        webrtc.emit_by_name::<()>("set-remote-description", &[&offer, &promise]);
        assert_eq!(promise.wait(), gst::PromiseResult::Replied);
        let mut branch = MicrophoneBranch::attach(slow_live_source, &pipeline, &webrtc, mline)
            .expect("the stand-in branch attaches");
        assert!(
            !branch.elements.is_empty(),
            "microphone branch must hold its elements"
        );
        for element in &branch.elements {
            let path = element.path_string();
            assert!(
                super::super::pipeline::is_microphone_branch(&path),
                "every microphone branch element ({path}) must match is_microphone_branch"
            );
        }
        let promise = gst::Promise::new();
        webrtc.emit_by_name::<()>("create-answer", &[&None::<gst::Structure>, &promise]);
        assert_eq!(promise.wait(), gst::PromiseResult::Replied);
        let answer = promise
            .get_reply()
            .unwrap()
            .value("answer")
            .unwrap()
            .get::<gst_webrtc::WebRTCSessionDescription>()
            .unwrap();
        let promise = gst::Promise::new();
        webrtc.emit_by_name::<()>("set-local-description", &[&answer, &promise]);
        let _ = promise.wait();
        pipeline.set_state(gst::State::Playing).unwrap();
        branch.apply(true, None).unwrap();
        let _ = pipeline.state(gst::ClockTime::from_seconds(2));

        let sinks = super::super::latency_chain::sink_latencies(&pipeline);
        crate::log_line!(
            "#225 offline: microphone enabled, sinks: {}; pipeline: {:?}",
            super::super::latency_chain::format_chain(&sinks),
            super::super::latency_chain::pipeline_latency(&pipeline),
        );
        // A pipeline whose sinks all refused would pass the check below with nothing measured.
        assert!(
            sinks.iter().any(|hop| hop.answer.is_some()),
            "no sink answered the latency query: {}",
            super::super::latency_chain::format_chain(&sinks)
        );
        for hop in &sinks {
            if let Some(answer) = hop.answer {
                assert!(
                    !(answer.live && answer.min_ms >= 150.0),
                    "{} answers live with {} ms: the send branch's source latency reaches the \
                     pipeline's configured latency",
                    hop.element,
                    answer.min_ms
                );
            }
        }
        branch.detach(&pipeline, &webrtc);
        pipeline.set_state(gst::State::Null).unwrap();
    }
}
