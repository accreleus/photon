# NCR-20 microphone on gpu-test — 2026-09-03

MED-06's send path, verified on a live session for the first time. lab-host has the microphone
instance gate disabled (`docs/evidence/ncr-20-live-2026-09-03.md`), so the earlier runs could only
confirm the gate was closed. `docs/research/ncr-04-rig-discovery-2026-09-02.md` records gpu-test as
having it **enabled**, and it does.

Headless as before: `NullMetalSink` counts decoded frames and drops them. That does not limit the
microphone path, which is capture → encode → RTP and never touches a display.

## Command

```
eval "$(scripts/dev/rig-dev-login.sh gpu-test --ttl 2h)"
QUASAR_MEDIA_DEBUG=1 QUASAR_APP=Steam ./target/release/quasar-harness \
  --adapter gstreamer --wire h264-basic --profile 1080p60 --duration-s 45 \
  --scenario microphone --topology clean-lan \
  --evidence-dir artifacts/runtime --evidence-name ncr-20-mic-gpu-test
```

Session `dc4a8e4e-0f9e-42ad-879a-902e342880e8`, app `Steam`, `1080p60` → negotiated **h264**.
`--scenario microphone` launches with `mic=true` and now drives enable → device change → disable
on the live session.

## Result: every step passed, and the device did open

The machine's capture device was available and TCC did **not** block the harness process, so this
records the success path. The failure path (`MicrophoneChanged { enabled: false, error }`,
non-fatal) is therefore *not* exercised here — it remains covered only by unit tests.

### The gate is open and the offer carries two m-lines

```
discovery.microphone_enabled = true          (server-granted stream.mic)
SDP host_offer     [('audio0', 'sendrecv'), ('audio1', 'recvonly')]
SDP client_answer  [('audio0', 'recvonly'),  ('audio1', 'sendonly')]
```

The host offers the mic m-line `recvonly` from its side and Photon answers it **`sendonly`** —
the `signaling.md` microphone amendment, satisfied against a real host rather than a fixture.

### The branch attaches once, and the device stays shut until asked

```
photon-gstreamer: microphone branch attached to m-line 1 (pt=111) answering sendonly, muted, device closed
photon-gstreamer: microphone enabled=false device=None                            device_open=false renegotiated=false
photon-gstreamer: microphone enabled=true  device=None                            device_open=true  renegotiated=false
photon-gstreamer: microphone enabled=true  device=Some("BuiltInMicrophoneDevice") device_open=true  renegotiated=false
photon-gstreamer: microphone enabled=false device=Some("BuiltInMicrophoneDevice") device_open=false renegotiated=false
```

Counted over the whole run: `microphone branch attached` **1**, `inbound audio offer` **1**,
`audio answer sent` **1**, `recovery attempt` **0**. The review-item-2 re-attach guard holds — one
offer, one branch, one send pad.

`device_open=false` at attach is the review-item-4 behaviour: answering `sendonly` is a
negotiation fact, opening the capture device is a user decision. The device opens on enable and
closes again on disable, so the orange recording indicator matches what was asked for.

### Milestones

| step | at (ms from run start) |
|---|---|
| first frame | 3738 |
| microphone enable | 3741 |
| microphone device change (`BuiltInMicrophoneDevice`) | 5753 |
| microphone disable | 7771 |
| hold complete | 54998 |

Every step reported a `MicrophoneChanged` with **no** `error` field.

### No renegotiation, which is the whole point

The three user-driven changes are events 101–103 of 106. After the first of them there are **zero**
`sdp_observed` and after the last **zero** `trickle_ice`. The single `sdp_observed` that follows
the *initial* `MicrophoneChanged` is the audio answer itself — the branch is attached during
`accept_offer`, before `create-answer`, so that ordering is by design and is what puts
`a=sendonly` on the m-line in the first place.

### The session was unharmed

3141 frames, first frame **54 ms** from track attach, `DecodeMs` p50 0.85 ms,
`FullFrameCpuCopies` 0 across every frame, `AudioQueueDepthMs` p50 67.3 ms, clean stop in 57 ms,
`cleanup_succeeded=true`.

## Session hygiene

```
VERIFY pin=ok all_sessions= [('dc4a8e4e-0f9e-42ad-879a-902e342880e8', 'stopped')]
VERIFY live_after_settle= []
```

Both runs made against gpu-test for this document deleted their sessions and reached `stopped`,
with nothing live afterwards.

## One reporting bug this run found

The first attempt recorded `discovery.microphone_enabled: false` for a session whose offer plainly
carried a mic m-line the client answered `sendonly`. The discovery record was built *before* the
launch, so every field that is a property of the session rather than the account read as its
default — quietly asserting something untrue. Discovery is now re-read from the live session after
the run, alongside the codec label that was fixed for the same reason in #97. The numbers above
are from the corrected run.

## Not covered here

- **The microphone failure path.** This machine's capture device opened cleanly, so
  `MicrophoneChanged { enabled: false, error: Some(..) }` and its non-fatality were not exercised
  live. A machine with no input device, or one where TCC denies the harness, would exercise it.
- **Audio actually arriving at the host.** The client's send path is confirmed up to
  `rtpopuspay` → webrtcbin; whether the host decoded it needs host-side evidence.
- **Audio output device selection** is asserted on a real local pipeline but not on a rig run:
  choosing a local output device involves no server, so there is nothing a session would add.
  What is *not* covered is a device disappearing mid-session — the unplug path is unit-tested at
  the policy layer and its GStreamer half (`DeviceMonitor` -> fallback) has not been exercised by
  physically removing a device.

## Audio output device selection

NCR-14 criterion 2 ("select and change the audio output device with an understandable recovery
state"), met by **replacing the sink element**, not by reconfiguring it.

### Why replacement

Neither `unique-id` nor `device` is changeable in `PLAYING`, so a device change needs the sink out
of `PLAYING`. Three attempts at cycling the existing sink through `READY` all wedged the pipeline
— `pipeline=Paused sink=Ready`, audio stopped for good — measured on a real
`audiotestsrc -> queue -> osxaudiosink` pipeline:

1. a plain state cycle;
2. the same inside `set_locked_state`;
3. the same behind a `BLOCK_DOWNSTREAM` pad block.

The cause is that a `GstBin` recalculates its own state from its children, so a *child of the bin*
dropping out of `PLAYING` takes the bin with it. Removing the old sink **before** its state drops
sidesteps it entirely: by then it is not a child. That is GStreamer's canonical dynamic-relinking
recipe, and it works.

### Order, and why each step is where it is

1. Block the queue's src pad, so nothing is pushed into a sink being unplumbed.
2. Build the new sink and take it to `READY` **while it is still outside the pipeline**.
   `GstAudioBaseSink` acquires the device on `NULL -> READY`, so a UID that does not resolve fails
   here — as an ordinary `Err`, not a bus `ERROR` the engine's watch would treat as fatal and end
   the session over. Nothing has been unplumbed yet, so this failure costs the session nothing.
3. Unlink, `remove` the old sink **while it is still PLAYING**, then set it to `NULL`. Reversing
   the last two is what demotes the bin.
4. Add, link and `sync_state_with_parent` the new sink.
5. Release the block; the queue drains into the new device.

If step 4 fails the half-installed sink is taken back out and the previous one restored, so the
session keeps its audio.

### Asserted

`switching_output_device_while_playing_replaces_the_sink_and_audio_resumes` drives the whole thing
on a real playing pipeline and asserts: the pipeline stays `PLAYING`, the pinned shared
`GstSystemClock` is unchanged, the new sink carries the requested UID, nothing posted
`CLOCK_LOST`, and — the part that actually matters — **buffers reach the replacement sink**,
counted with a pad probe. A pipeline that is nominally `PLAYING` with no buffers flowing is
precisely what the three earlier attempts produced, so "no error" alone would not have been
evidence of anything.

`a_bad_output_device_restores_the_previous_sink` asserts the fallback: a UID that cannot be opened
leaves the pipeline playing.

### The audible cost

**A device change is audibly discontinuous.** The device is genuinely closed and reopened, and
what covers the gap is the decoded-audio queue — `AUDIO_QUEUE_TIME_NS`, ~65 ms, matching the
`AudioQueueDepthMs` p50 of 65–67 ms measured on both live runs in this file. Expect a brief break,
not a seamless crossfade. That is inherent to changing an output device on CoreAudio, not an
artefact of this implementation.

### Clock

The sink is built with `provide-clock=false`. A clocked audio sink offers the pipeline clock and
GStreamer prefers an audio clock over anything else; both pipelines are already pinned to one
shared `GstSystemClock`, so this sink's clock would never be *selected* — but providing one at all
means removing the sink posts `CLOCK_LOST` for a clock nothing was using. A `ClockLost` bus arm
does the documented PAUSED-then-PLAYING recovery as belt and braces, since a pipeline that ignores
the message runs on with no clock and skews silently.

## Not covered here

- **The microphone failure path.** This machine's capture device opened cleanly, so
  `MicrophoneChanged { enabled: false, error: Some(..) }` and its non-fatality were not exercised
  live. A machine with no input device, or one where TCC denies the harness, would exercise it.
- **Audio actually arriving at the host.** The client's send path is confirmed up to
  `rtpopuspay` → webrtcbin; whether the host decoded it needs host-side evidence.
- **Audio output device selection** (the other half of this branch) is unit-tested only, as
  scoped — no rig run is involved in choosing a local output device.

## Audio output device selection: what it does and does not do

Selecting a device **before the sink renders** works, and that is the product flow: the shell
restores a saved device and the engine applies it as the audio branch is built. Covered by
`an_output_device_can_be_chosen_before_the_sink_renders` and
`an_output_device_chosen_before_the_branch_exists_is_remembered`.

Switching **while audio is already playing** is refused. Neither `unique-id` nor `device` is
changeable in `PLAYING`, so it needs the sink taken to `READY` and back, and three attempts at
that all left the pipeline wedged — `pipeline=Paused sink=Ready`, audio stopped for good, measured
on a real `audiotestsrc` to `osxaudiosink` pipeline:

1. a plain state cycle — the `GstBin` recalculates its state from its children and demotes the
   whole pipeline the moment its sink leaves `PLAYING`;
2. `set_locked_state` around the cycle, which stops the bin managing the child but does not stop
   it settling at `PAUSED`;
3. a `BLOCK_DOWNSTREAM` pad block upstream of the sink — the standard dynamic-reconfiguration
   recipe — which parks upstream cleanly but still does not bring the pipeline back.

So the request returns an error and the session keeps playing on its current device, which is
strictly better than the alternative that was measured. `AudioOutputChanged { error }` carries it,
policy surfaces it as a visible retryable problem, and
`switching_output_device_while_playing_is_refused_and_audio_keeps_running` asserts the pipeline,
the sink and the clock are all untouched by the refusal. A working mid-session switch most likely
needs the sink replaced rather than reconfigured; that is larger than this story.

**Even when it works, a device change is audibly discontinuous**: the device is genuinely closed
and reopened, so roughly the decoded-audio queue's depth (~65 ms measured on these runs) is lost.
That is inherent to changing an output device, not an artefact of the implementation.

The sink is now built with `provide-clock=false`. A clocked audio sink would otherwise offer the
pipeline clock and GStreamer prefers an audio clock over anything else; both pipelines are already
pinned to one shared `GstSystemClock`, so it would never be *selected*, but it would still be
provided and any future state cycle would post `CLOCK_LOST` for a clock nothing was using. A
`ClockLost` bus arm does the documented PAUSED-then-PLAYING recovery as belt and braces, since a
pipeline that ignores the message runs on with no clock and skews silently.
