# First Apple TV hardware feedback and client corrections

Device: Living Apple TV, Apple TV 4K third generation, tvOS 26.6. The user reported good-looking playback, working controller input and low perceived latency after the first signed installation. These are user observations, not objective latency, frame pacing or audio measurements.

## Full-screen layout

The user's photograph showed a light perimeter around the whole library; the user reported the same perimeter during playback. A temporary layout probe in the actual `TVEventController` reproduced the root view at `{{80,60},{1760,960}}` inside a `{{0,0},{1920,1080}}` window. The native child hosting controller already pins all four edges to that root, so inner `ignoresSafeArea` modifiers cannot fill the space outside it.

Applying `ignoresSafeArea()` to the outer `TVEventHost` changed the measured root to the entire `1920×1080` window. A comparison of all recorded root/window pairs failed before the change and passed afterward. Simulator visual inspection confirmed an edge-to-edge dark background and safely inset controls. The temporary probe was removed. No TV settings or stream resolution were changed. The existing Metal vertex shader's aspect-correct contain fit remains unchanged.

Probe evidence: `photon-tvos-checkpoints/layout-red.log`, `layout-green.log`. Hardware confirmation of the replacement remains pending.

## Unobtrusive signaling recovery

The session phase was sufficient to identify recovery but insufficient to decide whether to obscure video: signaling replacement preserves native media while progressing through Reattaching and Connecting. The shell previously placed an overlay over every phase except Playing.

Shared policy now projects `background_media_active` separately from the real recovery phase. It requires a signaling-only close after established playback, a started engine, no current problem, and an advancing presentation sample less than one second old. The sample's measurement clock and a heartbeat deadline both constrain freshness; duplicate samples do not renew it. ICE recovery, engine stop, missing/stale presentation, and terminal states keep visible feedback. Phase transitions, retry budgets and recovery work remain intact. The tvOS shell uses this evidence for its overlay and controller gate; the core input sink uses the same evidence.

The regression failed before implementation and passed afterward. It covers the initial backoff, replacement-socket Connecting phase, expiration without new presentation, missing initial evidence, ICE failure, stopped engine and terminal takeover. A rolling FPS percentile is deliberately not treated as freshness evidence.

Validation: 177 policy tests, 466 native media unit tests, default workspace tests, Clippy (default and media), and full `scripts/check/check-apple-shells.sh` passed. Final tvOS packages and controller checks are recorded in the checkpoint directory. Replacement installation and on-device visual/recovery confirmation are separate from build validation.

## Hardware confirmation and subsequent input-latency question

The user confirmed the replacement library fills the screen and played a stream without the reconnect prompt. This verifies the reported visible symptoms during that run; no induced-failure hardware test was performed. The user subsequently described controls as somewhat laggy, in contrast to the earlier low-latency impression. Neither report is a measured latency result.

Read-only input-path inspection found event-driven `GCExtendedGamepad.valueChangedHandler` delivery on the main queue. Each changed snapshot is mapped and sent synchronously into the core input sink. Duplicate states are omitted, not rate-limited. The 250ms session synchronization is independent; the50ms timer serves Menu hold detection only. The core immediately enqueues input to a prioritized async command branch which writes the DataChannel; no fixed input polling or batching period exists there. This does not rule out main-thread contention, queue backlog, Bluetooth transport delay, host latency or TV processing.

The actual controller-adapter regression now asserts A press/release and stick changes send before their callback returns, without allowing a timer/run-loop turn. It passes, alongside the existing Menu tests (`input-callback-cadence-tests.log`). This is a software scheduling-contract check on a writable profile, not physical Bluetooth or end-to-end timing. No production timing changes were made.

The background-media flag gates ownership; its one-second freshness threshold expires evidence and does not hold input packets for a second. No live measurement showing it introduced latency was collected. Existing presentation telemetry can distinguish adapter scanout cadence, frame age and input-channel RTT, but these do not by themselves measure button-to-TV-pixel latency. The current hardware launch was not attached to a console capture; no debugger attach/restart was used to disturb gameplay.

Apple's current [Game Mode guide](https://support.apple.com/en-gb/105118) lists iPhone, iPad and Mac, and describes doubled Bluetooth sampling there. The official [LSSupportsGameMode key](https://developer.apple.com/documentation/bundleresources/information-property-list/lssupportsgamemode) metadata lists iOS/iPadOS/macOS, not tvOS. Apple's [tvOS video settings](https://support.apple.com/en-gb/guide/tv/atvb553e7afe/26/tvos/26) describe output format and content matching; these are not a documented tvOS equivalent of Mac Game Mode. No public HDMI ALLM request API was found in the inspected tvOS SDK AVKit/AVFoundation/UIKit/GameController headers. This is an availability finding, not proof about undocumented hardware behavior.

[HDMI's ALLM explanation](https://www.hdmi.org/spec2sub/autolowlatencymode) describes the distinct display-side low-processing mode. Next discriminating check: identify the television and read the current picture mode for the Apple TV HDMI input. If Game mode is already enabled, compare KK3 and Xbox in the same game/scene before attributing delay to Photon. Any picture-mode A/B or instrumented latency capture should be a controlled next test; no television or server settings changed here.
