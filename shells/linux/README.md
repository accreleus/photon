# photon-linux — the GTK4 Linux player shell (NCR-08)

A GTK4 / libadwaita Wayland client driven entirely by `quasar_client_core::player`. It consumes
the core as a plain Rust library — **not** through UniFFI, which exists for the shells that are
not Rust.

It is **its own Cargo workspace**, excluded from the repository workspace (`exclude =
["shells/linux"]` in the root `Cargo.toml`) and carrying its own `Cargo.lock`. That is deliberate:
GTK4 development packages exist on no developer Mac and in no CI runner, so making this a member
would break `cargo test --workspace` for everyone. It builds from **inside `shells/linux`**, never
with `-p` from the repository root.

The shell is thin on purpose. Authentication, library, launch admission, session lifecycle,
recovery, teardown, telemetry batching and held-input release are all the core's; this crate
owns the window, the widgets, the saved server list and its trust decisions, evdev keycode
conversion, the controller reader, and the `GdkPaintable` the video sink publishes. No protocol
or policy logic lives here, and no decoded frame, PCM sample or raw input sample crosses into it.

```
src/
  main.rs        process entry, rustls provider, stylesheet
  app.rs         window, screen router, intent loop   ← the only file that decides anything
  runtime.rs     one Player per server, on its own thread
  transport.rs   the core's HttpTransport, over reqwest
  tls.rs         certificate pinning and the add-server probe
  config.rs      servers.json / tokens.json, XDG paths
  capability.rs  the device probe
  input.rs       GDK → InputEvent, and the shared input sink
  gamepad.rs     gilrs → W3C Standard Gamepad
  engine.rs      candidate construction + the video-sink bridge
  dev.rs         the PHOTON_DEV_* path
  style.css      the Quasar v3 design tokens as GTK CSS
  pages/         servers, signin, library, details, session
```

## Building

Builds happen in the container, on gpu-test — never against a host toolchain. The image is derived
from Quasar's node-agent build image, which carries a from-source GStreamer 1.28.4 under
`/opt/gst`; `Dockerfile.dev` adds the GTK4 toolchain, `gtk4paintablesink` (Fedora's
`gstreamer1-plugin-gtk4`), weston, and Rust 1.100.0 — the base image's 1.94 cannot read this
crate's `Cargo.lock`.

Note the working directory: `-w /src/shells/linux`, not `/src`. This crate is its own workspace,
so `-p photon-linux` from the repository root will not find it.

```sh
# once, from the repository root, on gpu-test
docker build -f shells/linux/Dockerfile.dev -t photon-linux-dev:latest .

# then, for each build
docker run --rm -v "$PWD:/src" -w /src/shells/linux photon-linux-dev:latest \
    cargo build

docker run --rm -v "$PWD:/src" -w /src/shells/linux photon-linux-dev:latest \
    cargo clippy --all-targets -- -D warnings

docker run --rm -v "$PWD:/src" -w /src/shells/linux photon-linux-dev:latest \
    cargo test
```

Verified inside `photon-linux-dev:latest` on gpu-test: GStreamer 1.28.4, `gtk4paintablesink` 0.14.4,
`nvh264dec` / `nvh265dec` / `nvav1dec` present, `pulsesink` / `pulsesrc` present, GTK 4.20.4,
libadwaita 1.8.7, Rust 1.100.0 (pinned by `Dockerfile.dev`). **PipeWire elements are not in this
image** (`pipewiresink` /
`pipewiresrc` are absent), so the engine's audio path falls back to PulseAudio; there is also no
VA-API and no `avdec_*` software fallback, so this image decodes on NVIDIA or not at all.

Crate versions are `gtk4 0.11`, `libadwaita 0.9`, `gdk4 0.11`, `glib 0.22` and
`gstreamer 0.25` — forced by glib unification: gtk4 0.10 pulls glib 0.21 while the core's
GStreamer 0.25 pulls glib 0.22, and two glibs would make the two `Object` types distinct so the
sink's `paintable` property could not be read into a `gdk::Paintable`. `cargo tree -i glib` must
show exactly one glib.

The gtk4-rs *feature* level is deliberately `v4_12` (libadwaita `v1_4`), well below the runtime's
4.20/1.8. A lower API level is always safe at runtime, and it keeps the crate clear of the API GTK
deprecated in 4.10+ and libadwaita in 1.5+ — whose bindings only carry `#[deprecated]` once the
matching feature is enabled, which would fail `clippy -D warnings`.

`GST_PLUGIN_PATH` is already set in the image to `/opt/gst/lib64/gstreamer-1.0` **followed by**
`/usr/lib64/gstreamer-1.0`, so the 1.28.4 elements the client decodes with win, and the distro's
`gtk4paintablesink` (built against 1.26, loaded through GStreamer's stable 1.x plugin ABI) is
still found.

## Running headless

The client is Wayland-only. For an unattended run there is no compositor, so weston supplies
one:

```sh
docker run --rm -it \
    -e XDG_RUNTIME_DIR=/tmp/photon-xdg \
    -e PHOTON_DEV_API -e PHOTON_DEV_TOKEN -e PHOTON_DEV_TLS_SHA256 \
    -v "$PWD:/src" -w /src/shells/linux photon-linux-dev:latest \
    bash -c '
      weston --backend=headless-backend.so --socket=photon-wl --width=1920 --height=1080 &
      until [ -S "$XDG_RUNTIME_DIR/photon-wl" ]; do sleep 0.2; done
      WAYLAND_DISPLAY=photon-wl GDK_BACKEND=wayland cargo run
    '
```

Notes:

- `XDG_RUNTIME_DIR` must exist and be mode `0700`; the image creates `/tmp/photon-xdg`.
- The headless backend has no GPU output, so this proves the app runs, signs in, and drives the
  pipeline — it is not a presentation measurement. Anything about decode or glass-to-glass has
  to come from a real Wayland session on the hardware path.
- The heartbeat lives on the player's own thread rather than in a GTK timer precisely so it
  keeps ticking in a run like this.

Three things a headless run reports that are **not** faults:

- `Gtk-WARNING: Unable to acquire session bus: Cannot autolaunch D-Bus without X11 $DISPLAY` —
  the container has no session bus. The app runs through it. (It is also why tokens go to a file
  rather than the Secret Service; see below.)
- `libEGL warning: MESA-LOADER: failed to retrieve device information` — weston's headless
  backend has no GL renderer.
- **A non-zero `FullFrameCpuCopies`.** `nvh264dec` will hand `video/x-raw(memory:CUDAMemory)` to a
  permissive sink, but against `gtk4paintablesink` on the headless display it negotiates down to
  system-memory `NV12`, so frames are copied. That is the honest reading of what happened, not a
  regression: forcing the zero-copy path with `glupload ! video/x-raw(memory:GLMemory)` fails
  `not-negotiated (-4)` here, because there is no GL renderer to upload into. Zero-copy is a claim
  only a real Wayland session on the hardware path can make.

## Verifying a headless run (`PHOTON_SMOKE_SECONDS`)

Under the headless backend there is no screen, so a working app and an app stuck on a spinner
produce byte-identical output. `PHOTON_SMOKE_SECONDS=<n>` is the difference: it narrates every
policy state change to stderr as `photon-smoke:` lines, prints a verdict after `<n>` seconds, and
exits with a status that says whether the run got anywhere.

This is the line to run — it needs the three `PHOTON_DEV_*` values in the environment already:

```sh
eval "$(scripts/dev/rig-dev-login.sh gpu-test --ttl 2h)" && docker run --rm \
    -e XDG_RUNTIME_DIR=/tmp/photon-xdg \
    -e PHOTON_DEV_API="$QUASAR_API" \
    -e PHOTON_DEV_TOKEN="$QUASAR_TOKEN" \
    -e PHOTON_DEV_TLS_SHA256="$QUASAR_TLS_SHA256" \
    -e PHOTON_SMOKE_SECONDS=40 \
    -v "$PWD:/src" -w /src/shells/linux photon-linux-dev:latest \
    bash -c '
      weston --backend=headless-backend.so --socket=photon-wl --width=1920 --height=1080 &
      until [ -S "$XDG_RUNTIME_DIR/photon-wl" ]; do sleep 0.2; done
      WAYLAND_DISPLAY=photon-wl GDK_BACKEND=wayland cargo run
    '
echo "verdict exit status: $?"
```

No `timeout(1)`: the mode ends the run itself, so the status is the verdict rather than 124.

Output looks like this — one line per change, not per poll:

```
photon-smoke: observing for 40s, then reporting a verdict
photon-smoke: auth=signing_in signed_in=false library=unloaded profiles=unloaded resumable=0 session=none problem=none
photon-smoke: auth=signed_in signed_in=true library=loading profiles=unloaded resumable=0 session=none problem=none
photon-smoke: auth=signed_in signed_in=true library=ready(4) profiles=ready(3) resumable=0 session=none problem=none
photon-smoke: SUMMARY verdict=reached-library exit=0 auth=signed_in signed_in=true library=ready(4) ...
```

| Exit | Verdict | Meaning |
| --- | --- | --- |
| 0 | `reached-library` | Signed in and the library loaded with at least one app |
| 2 | `never-signed-in` | Sign-in never succeeded |
| 3 | `library-never-loaded` | Signed in, but the library request failed |
| 4 | `library-empty` | Library loaded with no apps — the chain works, the account has nothing |
| 5 | `still-waiting-at-deadline` | Alive and still working when the clock ran out |
| 64 | — | `PHOTON_SMOKE_SECONDS` was set to something that is not a number of seconds |

**What it does not do.** It observes. It dispatches no action, skips no step and reaches into no
engine, so if the ordinary path would sit on a spinner forever its job is to say so and exit
non-zero. A verification mode that could nudge the app along would be evidencing itself, and its
output would not be usable in the evidence record. The measured values are deliberately excluded
from the change detector, so a live session narrates its transitions rather than its metrics.

### Evidencing a decoded frame (`PHOTON_SMOKE_LAUNCH=1`)

Only meaningful together with `PHOTON_SMOKE_SECONDS`. Once the library is ready **and the profile
verdicts have settled**, it launches the first library app on the first *eligible* profile, then
keeps narrating the phase ladder into the session.

```sh
eval "$(scripts/dev/rig-dev-login.sh gpu-test --ttl 2h)" && docker run --rm \
    -e XDG_RUNTIME_DIR=/tmp/photon-xdg \
    -e PHOTON_DEV_API="$QUASAR_API" \
    -e PHOTON_DEV_TOKEN="$QUASAR_TOKEN" \
    -e PHOTON_DEV_TLS_SHA256="$QUASAR_TLS_SHA256" \
    -e PHOTON_SMOKE_SECONDS=30 \
    -e PHOTON_SMOKE_LAUNCH=1 \
    -v "$PWD:/src" -w /src/shells/linux photon-linux-dev:latest \
    bash -c '
      weston --backend=headless-backend.so --socket=photon-wl --width=1920 --height=1080 &
      until [ -S "$XDG_RUNTIME_DIR/photon-wl" ]; do sleep 0.2; done
      WAYLAND_DISPLAY=photon-wl GDK_BACKEND=wayland cargo run
    '
echo "verdict exit status: $?"
```

The bar moves: reaching the library is now only the precondition, and the run passes only if the
stream actually reached `Playing`. The summary carries the negotiated stream and the decoder
evidence — `stream=1920x1080@60 bitrate_kbps=… codec=h264 mic=false cpu_copies_per_frame=0.00`,
where `0` is the native zero-copy path and anything above it is frames going through system
memory. Both come from the `PlayerState` the shell already renders; this mode asks the engine
nothing.

| Exit | Verdict | Meaning |
| --- | --- | --- |
| 0 | `reached-library` | The stream reached `Playing` |
| 6 | `launch-refused` | Policy refused the launch, or the session ended in a failure |
| 7 | `no-stream-by-deadline` | A session was admitted but never played |
| 8 | `nothing-to-launch` | The library was empty |
| 9 | `lost-sight-of-the-session` | The launch was dispatched and **no state change followed** |
| 10 | `session-failed` | Admitted, then broke — the summary names the rung it broke on |
| 11 | `requested-profile-not-found` | `PHOTON_SMOKE_PROFILE` named a rung the app does not offer |

Statuses 2, 3 and 5 keep their meanings; 4 becomes 8 in this mode, because "the library was
empty" and "there was nothing to launch" are different things to have to explain.

The verdict rests on having *seen* `Playing`, not on the phase at the deadline: a stream that
played and then ended still proves a frame was decoded.

`lost-sight-of-the-session` (9) is deliberately **not** `launch-refused`. `Player::dispatch` holds
`&mut Player` across the blocking launch call and publishes nothing until it returns, so a server
that holds `POST /v1/sessions` open while it starts a container leaves the shell observing nothing
at all — no phase, no problem — for the whole of that time. That looks identical to a refusal from
the outside and is the opposite of one: the session may exist and be running. So a refusal is only
ever reported when the policy actually reported a problem, and the blind case gets its own status
and a printed warning telling you to check the control plane's session list before concluding
anything.

`session-failed` (10) is likewise not a refusal: the server said yes and something later broke.
The rig run that ended `problem=Media "media recovery exhausted its bounded retry budget"` is that
case, and calling it `launch-refused` would repeat the earlier mistake in a different place.

The summary always carries `blocked_in=` (what the policy worker was inside, and for how long),
`teardown=`, `last_problem=`, and — when the core named one — `launch_stage=` with its detail. The
stages come from #112 (`admission`, `signaling`, `decode`, `presentation`, `engine`), and they are
what turns "no stream by the deadline" into a rung: `Signaling` and `WaitingForFirstFrame` are now
distinct phases, so a launch that stalls negotiating is no longer indistinguishable from one that
connected and never decoded a frame.

Two things it deliberately does not do. It does not launch before the profile verdicts arrive — a
launch sent earlier is a different launch from the one a player makes. And it picks the first
**eligible** profile rather than simply the first, because a profile the server has already said
this device cannot sustain would exercise the rejection path, and this run exists to evidence the
decode path. With no eligible profile it sends no `profile_id` and lets the server choose, exactly
as the details page's default does.

#### Pinning the codec rung (`PHOTON_SMOKE_PROFILE`)

Launch mode otherwise takes the first *eligible* profile, and on a rig whose profile list is
AV1-first that is not the path you probably meant to test. `PHOTON_SMOKE_PROFILE=<id>` names the
rung instead — the `id` from `GET /v1/me/profiles` (`720p60`, `1440p120`), matched
case-insensitively, with the display name accepted as a fallback.

```sh
PHOTON_SMOKE_PROFILE=720p60 PHOTON_SMOKE_LAUNCH=1 PHOTON_SMOKE_SECONDS=60
```

**There is no fallback.** A value matching no profile launches nothing, prints what was asked for
and what the app actually offers, and exits `11`. Quietly launching a different rung would produce
a green run that evidences nothing about the rung you asked about.

A rung the server marks ineligible **is** honoured when it is named explicitly — with a warning.
The variable exists to isolate a codec path, and second-guessing the operator would defeat it.

> **"Eligible" is not a measurement of this device.** On a client that has not posted a device
> probe, the profiles response carries `notes: [{code: "probe_missing", …}]` and the verdicts are
> the server's default assumption. Do not read an eligible verdict in a smoke log as a capability
> claim about the machine the run happened on.

#### Teardown

**The run stops its session and the core deletes it server-side, on every path.** This matters on
a shared rig, so here is the actual mechanism rather than an assurance:

- The deadline handler calls the same `App::shutdown` that closing the window calls, which drops
  the `PlayerRuntime`.
- That trips the cancellation token first — the one mechanism that reaches a control-plane call
  already in flight, so policy abandons the result and tears down anything the server created —
  then sends the worker a `Shutdown` job.
- It then waits on a completion signal with a **12-second budget**, not `JoinHandle::join`.
  `join` has no deadline, and a worker blocked inside a launch the server is still holding open
  would hang the caller forever. If the budget runs out the thread is abandoned, and the reason
  (`blocked_in=…`) is printed and carried in the summary as `teardown=Abandoned`.
- The worker dispatches `PlayerAction::Stop`. In the core, `Player::stop` →
  `Player::finish_stop` → `ControlPlane::stop(session_id)`, which is the session `DELETE`.
- **One `Stop` is not enough, and the shell does not assume it is.** If the `DELETE` fails,
  `finish_stop` records the failure and returns with the phase still `Stopping` and its cleanup
  pending; nothing retries it on its own. The retry lever is another `Stop` dispatch, which finds
  `stop_sent` still `false` and re-issues the `DELETE`. So the worker loops — dispatch `Stop`,
  check the phase, sleep 250 ms — until the phase is terminal (`Stopped`/`Failed`/`TakenOver`) or
  the session is gone, for up to 10 seconds. `Stopped` is only reachable *after* the `DELETE`
  returned `Ok`, which is what makes the phase a sound proxy for "the server has released it".
- If the 10 s budget runs out, it says so on stderr naming the session as possibly still running,
  rather than exiting quietly.

**The process always exits.** After the summary, the verification path calls `process::exit`
rather than `application.quit()`. Quitting asks the main loop to unwind, which works only if every
thread and source is willing to let go — and the case this mode exists to report is precisely the
one where something is not. A verification run that hangs is worse than useless, because the
harness reads the hang as the run rather than the verdict. Teardown gets its bounded chance first
and its outcome is in the summary, so nothing is left worth waiting on.

This covers the deadline, a closed window, and an error return. It does **not** cover `SIGKILL`,
nor a panic inside a GTK callback: Rust aborts rather than unwinding across the C frame, so no
destructor runs. If a run ends that way, check the server's session list by hand.

## Dev auto-login (`PHOTON_DEV_*`)

Same semantics as the macOS shell's `DevTokenLogin`. Active only when all three variables are
present:

```sh
eval "$(scripts/dev/rig-dev-login.sh gpu-test --ttl 2h)" && cd shells/linux && \
  PHOTON_DEV_API=$QUASAR_API \
  PHOTON_DEV_TOKEN=$QUASAR_TOKEN \
  PHOTON_DEV_TLS_SHA256=$QUASAR_TLS_SHA256 \
  cargo run
```

There is **no trust-on-first-contact** here. The client reads back the certificate the control
plane presents and pins it *only* if its SHA-256 matches `PHOTON_DEV_TLS_SHA256` exactly. That
expected value comes from an independent handshake the operator's own machine performed
(`rig-dev-login.sh` runs `openssl s_client`), never from anything the app or the server says
about itself. No match, no login: the app prints why on stderr and falls through to the normal
server list. The injected server and its token are removed when the app exits.

## Certificate trust

The trust decision is **`quasar_client_core::tls_pin`'s** (#102/#110), not this crate's. The shell
builds a `TrustPolicy` from the saved server entry (`tls::policy_for`) and hands it to two places:
the control-plane HTTP client, and — through `CandidateConfig::trust` — the engine, which opens the
signaling socket itself.

Handing it to *both* is not optional. Before that plumbing existed the shell pinned the control
plane while the engine's signaling WebSocket went to the public roots, so a rig with a self-signed
certificate listed its library perfectly and then failed every launch with `certificate verify
failed`. One definition, used by both halves, is the fix.

`tls_pin` accepts exactly two paths:

- The presented chain verifies against the **public roots** — the ordinary case, and all an
  unpinned server ever gets.
- That failed, **and** the leaf's DER hashes to this server's stored pin, **and** that certificate
  is inside its own validity window.

Anything else is rejected. There is no "trust once", no per-connection escape hatch, and no global
bypass anywhere in this crate.

> **Changed in #110**, and worth noticing if you read an earlier version of this file: the shell's
> previous local implementation was pin-*only*, so a pinned server never consulted a chain. The
> core tries the public roots first, which means a pinned server whose certificate is *also*
> publicly valid now passes on path 1 without the pin being consulted. That is the ordinary WebPKI
> path rather than a weakening, and a server satisfying neither path is still unreachable.
>
> If the stricter, pin-only reading turns out to be the product intent, that is a change to
> `tls_pin` — and therefore to every platform at once — not something this shell should
> reintroduce locally. A second trust decision living here is exactly the drift #102 removed.

If the stricter, pin-only reading turns out to be the product intent, that is a change to
`tls_pin` — and therefore to every platform at once — not something this shell should reintroduce
locally. A second trust decision living here is exactly the drift #102 removed.

One place the two evaluators do not yet agree, recorded rather than silently absent: a pin that is
a private **CA** rather than a leaf. `TrustPolicy` carries only a SHA-256, so `tls_pin` cannot
install it as a trust anchor, and such a server takes path 1 or is rejected.

- A **plain HTTP** server needs an explicit, per-server, recorded acknowledgement before the
  transport will even be built. It is made once, on the add-server screen, underneath the warning
  that explains what is being given up, and it is stored on the server entry — so it survives a
  restart, and the server keeps working. There is deliberately **no** way to grant it to a server
  that already exists: such a control would be a way to downgrade a server's security later, from
  a screen that is not showing that warning. To make an existing server plain-HTTP, remove it and
  add it again.

The add-server screen makes the decision an informed one: it performs two throwaway handshakes —
one that reads the leaf, one that asks the ordinary WebPKI verifier whether it would accept the
server — and shows the fingerprint plus whether the ordinary path already accepts it. Neither
handshake carries a request, so nothing is sent to a server whose identity has not been
established. The fingerprint it shows is computed by `tls_pin::fingerprint`, the same function the
verifier later compares against, so the value on screen is exactly the value that will be checked.

When a pinned certificate stops matching, the refusal is loud and specific: a banner on whatever
screen is showing says the connection was refused by this client, that nothing was sent, and where
to go next — not the generic request failure the policy would otherwise report. The remedy is
**Check certificate** on the server's row, which re-reads what it presents now and, if the
fingerprint changed, shows the new one beside a **Trust the new certificate** button. The wording
is deliberate about the thing the shell cannot decide: a renewed certificate and an intercepted
connection look identical from here, and only the player, holding a value from the operator, can
tell them apart. Accepting re-pins and reconnects; without this flow the only way out of a routine
renewal would be deleting the server, which also deletes the sign-in.

## Where secrets are kept — and the gap versus macOS

`$XDG_CONFIG_HOME/photon/servers.json` holds the server list and each server's trust decision.
`$XDG_CONFIG_HOME/photon/tokens.json` holds the bearer tokens, written `0600` in a `0700`
directory, atomically (temp file, `chmod`, rename).

**Passwords are never persisted.** Tokens are, and that is weaker than the macOS shell's
Keychain: the Secret Service API needs a running keyring daemon and a session bus, and a headless
Wayland session — including the verification run above — has neither. Using it as the preferred
store with this file as the fallback is a follow-up ticket, not a decision to keep the file
forever.

## Gamepad backend: gilrs, not SDL3

`gilrs 0.11`. The reasoning:

- gilrs reads `/dev/input` evdev directly. It has **no system library dependency at build time**,
  so it cannot disagree with whichever SDL the host image ships — and the image ships Fedora's
  `SDL3-devel` 3.4, which is newer than what the Rust SDL3 bindings pin their headers against.
  A binding that build-time-checks the SDL version is a build failure waiting for the next
  Fedora bump, on a shell whose whole job is to be the portability proof.
- The wire format is the **W3C Standard Gamepad** layout, which is a fixed 16-button / 4-axis
  state vector. SDL's value here is its controller database and its haptics; neither is used —
  the mapping is a static table (`gamepad.rs`'s `W3C_BUTTONS`), and force feedback is gated
  behind the D5 amendment and not implemented on any Photon shell.
- gilrs's evdev backend already applies SDL's own mapping database for known pads, so the
  device-coverage argument for SDL mostly does not survive contact.

If controller coverage later turns out to need SDL's database at a version the distro pins,
swapping the backend touches one file: `gamepad.rs` produces `InputEvent::Gamepad` values and
nothing else.

The reader runs on its own thread and writes straight to the policy's input sink, so a pad sample
never queues behind an in-flight control-plane call. Poll cadence is 250 Hz; a poll with no
change sends nothing.

## Pointer lock: not available, and not faked

**GTK4 exposes no pointer lock.** GTK 4 removed explicit pointer grabs, and it does not surface
Wayland's `zwp_pointer_constraints_v1` / `zwp_relative_pointer_v1` — the two protocols an
unbounded relative pointer needs. There is no version of gtk4-rs in which this is a call you can
make.

So this shell sends **absolute, normalized** motion (`input.md`'s `ma` message), which is correct
and complete for a pointer that is not locked. It does **not** warp the cursor to the centre after
every sample to synthesize deltas. Warp-and-recentre produces phantom motion whenever the
compositor coalesces or reorders events, fights the compositor's own cursor handling, and behaves
differently on every compositor — it would make the client feel subtly broken in a way that is
very hard to attribute months later.

What this means in practice: pointer-driven apps and games with an on-screen cursor work; a
first-person game that expects a captured relative mouse will hit the window edge. Closing that
gap needs direct Wayland protocol access (a `gdk_wayland_surface_get_wl_surface` path into the
constraints protocols, or a compositor portal) and is a ticket of its own.

`gdk_toplevel_inhibit_system_shortcuts` *is* used while the session screen is up, so the
compositor stops eating the key combinations the streamed app needs. It covers the keyboard only,
and a compositor may still refuse it.

## Keyboard

Keys are captured at a `GtkEventControllerKey` on the session page and converted from GDK's
hardware keycode to the evdev code the wire requires: `evdev = hardware_keycode - 8`, on both the
Wayland and X11 backends. Keyvals are deliberately **not** used — a keyval is the character the
layout produced, so synthesizing from it would send `Z` when an AZERTY player presses the key
evdev calls `W`, and would lose every key that produces no character.

Two combinations are reserved by the shell, because a player whose keyboard is captured needs a
way out that does not depend on the stream being healthy:

| Key | Effect |
| --- | --- |
| `F11` | Toggle fullscreen (also a header-bar button) |
| `Ctrl+Alt+Shift+Q` | End the session |

Everything else — Escape, Super, the function row — goes to the streamed app.

## Video

The engine calls `media_gstreamer::linux::set_video_sink_observer`'s callback on its GStreamer
streaming thread, once per session, with the session's `gtk4paintablesink`. The shell forwards
that `gst::Element` over a channel to the GTK main thread, reads its `paintable` property there,
and sets the result on the `GtkPicture`. **GTK is never touched from the callback thread.**

The *sink* crosses the thread rather than the paintable because `gst::Element` is `Send + Sync`
and `glib::Object` is not — glib-rs is correctly refusing to let a GTK object be moved between
threads, and a `Box<dyn Fn(glib::Object) + Send + Sync>` cannot exist. `paintable` is nullable:
the sink publishes it when the pipeline reaches PAUSED, so a `None` leaves the phase overlay up
and waits for the next handover rather than being treated as a failure. A view mounted after the
callback already fired — a reattach — asks `media_gstreamer::linux::video_sink()` for the current
one when it enters the session screen.

The presentation surface handed to the core is `NativeSurfaceKind::Wayland` with the `GdkSurface`
pointer as the handle and the picture's extent in device pixels. The engine presents through the
paintable, not the handle; the handle is there because the surface contract rejects a null one for
any non-`Headless` kind, and claiming `Headless` for a mapped window would make every engine-side
diagnostic lie about where this client draws.

Identity and shape are separate operations (#117), and conflating them was a real bug.
`attach_surface` is sent once, before anything is live, because it invalidates the candidate's
configuration and only lands on the next attach. Every later resize goes through
`PresentSink::reconfigure_surface`, which reaches the engine outside the policy lock and is safe
while a stream is running — which is exactly when a fullscreen toggle happens. Using `attach` for
resizes forced the shell to suppress them mid-session, so F11 during a session did nothing.

Cover art is not fetched. `LibraryItem::cover_url` points at the same (possibly
privately-certified) control plane, and downloading it would mean a second image-loading
transport with its own trust story; tiles show the app's initial until artwork gets a ticket.

## Packaging

AppImage packaging is a later ticket. There is no packaging script here, and `cargo build`
produces a binary that expects the container's GTK4 and GStreamer runtimes.

## What this crate takes from `core`

Everything below is behind `quasar-client-core`'s `gstreamer-linux` feature.

- `media_gstreamer::GstreamerCandidate` — the engine the policy drives. Named in exactly one
  place (`engine.rs::build_candidate`), so a rename is a one-line change.
- `media_gstreamer::linux::{set_video_sink_observer, clear_video_sink_observer, video_sink}` —
  the video path. See **Video** above for why the contract carries a `gst::Element` and not a
  paintable.
- `media_gstreamer::linux::hardware_decode_support(max_height)` — the decode facts the capability
  report advertises. Asked of the engine rather than assumed from the platform, because on Linux
  "can this machine decode H.265?" depends on the GPU, the driver, and whether the container
  mounted the driver volume. It reads the same GStreamer registry the decoder selection reads, so
  the report and the pipeline cannot disagree, and a codec with no hardware decoder is advertised
  as `false` — this client refuses software decode, and advertising a codec it would then refuse
  to play is worse than advertising none.
- `tls_pin::{parse_pin, hex_lower, fingerprint, client_config}` and
  `media_candidate::TrustPolicy` — the whole trust decision. See **Certificate trust**.
- `capability::Capabilities::linux_gstreamer(...)` with `platform: "Linux"` and
  `RENDER_PATH_LINUX`. The macOS constructor is not reused with a different render path: it
  stamps `platform: "macOS"`, and platform is part of what the server resolves profile
  eligibility against. The shell does not override the render path — that string names the
  decoder family as well as the sink.

One cross-cutting constraint: `glib` must unify to a single version across this crate's gtk4/gdk4
and `core`'s GStreamer bindings, or `gst::Element` and `glib::Object` are different types on the
two sides of the observer.
