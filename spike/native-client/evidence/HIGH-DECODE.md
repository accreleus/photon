# P9-05 / P9-03-axis2 — native H.264 HIGH decode evidence (both rigs)

Date: 2026-06-20. libwebrtc m137. Server emits genuine High (profile-level-id=64002a)
via the explicit launch stream override: POST /v1/sessions {app_id, stream:{h264_profile:"high"}}.

## Root cause (why High needed reconciliation)
The LiveKit prebuilt's VideoToolbox (ObjC) decoder factory advertises Constrained-High
(640c1f) + constrained-baseline, NOT full High (64002a) or full Main (4d). So a full-High
offer is rejected and full-Main routes to the software OpenH264 decoder (baseline-only -> 0
frames). VideoToolbox itself decodes the real High bitstream (it reads the in-band SPS);
we reconcile WebRTC's SDP negotiation by rewriting the offered profile-level-id
64002a -> 640c2a so it routes to VideoToolbox. Bitstream is unchanged genuine High.

## aux-infra (AMD VA, vah264enc)
```
launch: sid=f5a78997-a07a-42c1-a736-b44c533293c6 server-side h264_profile=high 1920x1080@60 profile_id=None
<- offer (#1); offer H.264 profile-level-id=Some("64002a (high)")
(without munge: video m-line REJECTED, 0 frames — see aux-infra-high-rejected-without-munge.log)
```
with profile reconciliation 64002a->640c2a:
```
server h264_profile=high; offer 64002a (high); ICE Connected; first frame 335ms; 1418 frames; ~94fps @ 1920x1080
```
## lab-host (RTX 5090 NVENC)
```
server h264_profile=high; offer 64002a (high); ICE Connected; first frame 207ms; 1798 frames; ~120fps @ 1920x1080; DELETE 200
```
