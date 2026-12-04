# tvOS signaling disconnect evidence — 2026-09-11

Read-only lab-host inspection found Caddy configuration reloads approximately every
60 seconds, often in pairs about 0.4 seconds apart. The session opened at
08:38:46.228 UTC; Caddy began a reload at 08:39:16.7669 and the control plane
recorded `client-hung-up` at 08:39:16.768. This millisecond correlation strongly
identifies proxy reload as the source of the observed WebSocket closure.

The effective `quasar.example.com` reverse proxy targets `192.0.2.4:18443` and has
neither `stream_close_delay` nor `stream_timeout` configured. Caddy defaults to
closing WebSockets on configuration reload with close frames to both endpoints.
[Official Caddy streaming documentation](https://caddyserver.com/docs/caddyfile/directives/reverse_proxy#streaming).

No competing web client was reported by the user. The local control-plane source
uses a 120-second read timeout and 30-second ping interval; those values alone do
not explain a close synchronized to the proxy reload.

Separate infrastructure follow-up: investigate periodic configuration churn and
choose an appropriate stream-close delay for the Quasar route. No proxy, rig, or
server configuration was modified during this diagnosis. Only sanitized timestamps,
message classifications, and relevant non-secret proxy fields are recorded here.

## Client correction and checks

The old engine exited and destroyed both peer connections when signaling closed.
The replacement received offers without trickled candidates and never established
ICE. Two local real-GStreamer lifecycle tests initially failed on this teardown.
The player-policy mock test passed, demonstrating why it had missed the engine bug.

Recoverable socket loss now retains native media pipelines. Policy supplies a fresh
signaling token through its existing bounded recovery path; the engine replaces only
the socket when ICE settings are unchanged. A changed ICE configuration or an ended
engine deliberately rebuilds. Connection attempts are bounded and cancellable, and
terminal close codes still stop the engine. Obsolete answer callbacks are fenced
from changing retained native state or reporting stale failures.

The full media-enabled library suite passes 466 tests. Focused tests cover protocol
Pong, 1001/1006 pipeline retention, fresh-token socket replacement, no premature ready
event, cancellation during handshake, changed-ICE rebuild, terminal closure, and the
stale-answer interleaving found and resolved in separate review. The old fixed-sleep
restart test was changed to wait for both recorded restart hints under a bounded
notification wait.

This is automated lifecycle evidence without a negotiated RTP sender. Continued
live video/audio/input through a Caddy reload still requires a user session. The Mac
was locked during final preparation, so the installed Simulator app was not replaced.

## Controller HUD correction

Repeated state updates used to cancel the Start/Menu hold timer. Stable routing
updates are now no-ops, and menu availability is independent of gameplay ownership,
so controls remain reachable while reconnecting or failed. A writable GameController
profile test invokes the installed callback and real timer while repeating ownership
updates every 100 ms. Both gameplay and nonplaying menu cases pass.

The physical GuliKit KK3 '+' mapping remains unverified. A single press/release in
the updated Debug build will identify its semantic callback in sanitized diagnostics;
the user should then test opening and resuming from the HUD. Earlier user-confirmed
real video, audio, and gameplay passthrough remain valid milestones, not evidence for
these subsequent fixes.
