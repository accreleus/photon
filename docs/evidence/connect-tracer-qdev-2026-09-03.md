# `quasar-harness trace` — first real run, qdev

- **Date:** 2026-09-03
- **Server:** `qdev.example.com` (Caddy in front of the gpu-test control plane, 192.0.2.5)
- **App:** Steam
- **Profile:** recommended, 720p60
- **Codec:** h264 (server-resolved and engine-decoded)
- **Session id:** `44121db7-6044-43f0-b405-38885c7f2b81`

This is the first real-server run of the CONNECT-SPEC Step 0 tracer (PR #189), captured
before the follow-up fixes below landed. It surfaced two bugs on the way:

- **#188** — `restart_ice` was sent on a fresh launch's signaling socket at open, which
  CONNECT-SPEC Step 7 reserves for a reattach with replacement coordinates. Fixed and merged.
- **#190** / **quasar#99** — `GET /v1/apps` returned `next_cursor: ""` on the last page instead
  of `null` per `control-api.md`; the client's bounded pagination loop treated the repeated page
  as a possible infinite loop and refused. Photon now treats an empty `next_cursor` as end-of-list
  (#190, merged); the server-side contract deviation is tracked upstream as quasar#99 (open).

The transition log below also shows the bug this branch (`fix/tracer-followups`) fixes: the
final line reads `final state stopping` because the tracer's original single post-`DELETE` GET
raced the server's own transition through `stopping` to a terminal state. The tracer now polls
`GET /v1/sessions/{id}` every 500 ms (capped at 15 s) until a terminal state before printing this
line.

## Transition log

```
[     67.4ms] login ok (user qdev)
[     94.2ms] probe posted
[     99.9ms] 1 apps
[    112.7ms] profiles for "Steam" (recommended 720p60)
[    133.6ms] session 44121db7-6044-43f0-b405-38885c7f2b81 codec=h264
[    343.1ms] WS open
[   3072.2ms] video offer received
[   3076.4ms] video answer sent
[   4341.2ms] audio offer received
[   4345.3ms] audio answer sent
[   4349.9ms] ICE connected (video)
[   4563.4ms] ICE connected (audio)
[   4569.3ms] first decoded frame
[   4573.3ms] input channel open
[   4579.0ms] first pong (rtt 3.4ms)
[  24779.0ms] DELETE acknowledged
[  24782.9ms] final state stopping
```

## Codec / pipeline summary

```
photon-gstreamer: element=webrtcbin plugin=webrtc version=1.28.6 license=LGPL
photon-gstreamer: element=nicesrc plugin=nice version=0.1.23 license=LGPL
photon-gstreamer: element=nicesink plugin=nice version=0.1.23 license=LGPL
photon-gstreamer: element=dtlssrtpdec plugin=dtls version=1.28.6 license=BSD
photon-gstreamer: element=srtpdec plugin=srtp version=1.28.6 license=LGPL
photon-gstreamer: element=sctpdec plugin=sctp version=1.28.6 license=BSD
photon-gstreamer: element=rtpbin plugin=rtpmanager version=1.28.6 license=LGPL
photon-gstreamer: element=rtpulpfecdec plugin=rtp version=1.28.6 license=LGPL
photon-gstreamer: element=rtph264depay plugin=rtp version=1.28.6 license=LGPL
photon-gstreamer: element=h264parse plugin=videoparsersbad version=1.28.6 license=LGPL
photon-gstreamer: element=rtph265depay plugin=rtp version=1.28.6 license=LGPL
photon-gstreamer: element=h265parse plugin=videoparsersbad version=1.28.6 license=LGPL
photon-gstreamer: element=rtpav1depay plugin=rsrtp version=0.15.3-RELEASE license=MPL-2.0
photon-gstreamer: element=av1parse plugin=videoparsersbad version=1.28.6 license=LGPL
photon-gstreamer: element=vtdec_hw plugin=applemedia version=1.28.6 license=LGPL
photon-gstreamer: element=appsink plugin=app version=1.28.6 license=LGPL
photon-gstreamer: element=rtpopusdepay plugin=rtp version=1.28.6 license=LGPL
photon-gstreamer: element=opusdec plugin=opus version=1.28.6 license=LGPL
photon-gstreamer: element=audioconvert plugin=audioconvert version=1.28.6 license=LGPL
photon-gstreamer: element=audioresample plugin=audioresample version=1.28.6 license=LGPL
photon-gstreamer: element=osxaudiosink plugin=osxaudio version=1.28.6 license=LGPL
photon-gstreamer: runtime=GStreamer 1.28.6 webrtc_latency_ms=100 decoded_video_queue_buffers=2 decoded_video_queue_bytes=0 decoded_video_queue_time_ns=0 decoded_video_queue_leaky=downstream audio_queue_buffers=0 audio_queue_bytes=0 audio_queue_time_ns=60000000 audio_queue_leaky=downstream appsink_buffers=1 appsink_drop=true appsink_sync=false decoder=vtdec_hw(hardware-only) present=Metal audio=opus/osxaudiosink
photon-gstreamer: revision=git-14bc428 full_frame_cpu_map=enabled (instrumented NCR-05 fallback)
photon-gstreamer: hardware VideoToolbox H.264 decode available (VTIsHardwareDecodeSupported)
photon-gstreamer: video branch attached: H264 -> h264parse -> vtdec_hw -> zero-copy surface -> Metal
photon-gstreamer: zero-copy present active (VideoToolbox IOSurface -> CVMetalTextureCache); full-frame CPU copies = 0
photon-gstreamer: video jitter buffer adopted latency_ms=100 drop_on_latency=true do_retransmission=false adaptive=true
photon-gstreamer: microphone branch attached to m-line 1 (pt=111) answering sendonly, muted, device closed
photon-gstreamer: microphone enabled=false device=None device_open=false renegotiated=false
photon-gstreamer: audio branch attached: Opus -> decoded queue 60 ms (leaky) -> CoreAudio (sync=true)
photon-gstreamer: audio jitter buffer adopted latency_ms=80 drop_on_latency=false do_retransmission=false adaptive=false
photon-gstreamer: teardown complete software_fallback_frames=0
```

Reviewed for secrets before commit (token/bearer/password/ice-pwd/fingerprint): none present.
