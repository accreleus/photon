# Crash-safe live harness — gpu-test proof, 2026-09-03

The AV1 run in `ncr-07-codecs-gpu-test-2026-09-03.md` died of `SIGSEGV` inside GStreamer's
`libgstapplemedia` and leaked a `running` session on gpu-test: a fatal signal runs no destructors,
so `SessionLease::Drop`, the error unwind and the Ctrl-C handler were all skipped at once. This
records the fix working against the same rig.

Host: MacBook Pro M4 Pro, macOS 26.6, GStreamer 1.28.6. Rig: gpu-test (`192.0.2.5:8443`), app
`Steam`, profile `1080p60` (negotiated **h265**), 20 s runs.

## What changed

The live run is now two processes. The supervisor spawns the same binary with `--worker`, waits,
and DELETEs whatever session the worker recorded — on every ending, including the ones the worker
cannot handle. The worker records the session twice: an ordinary file write when it is created,
and a `write(2)` from inside a fatal-signal handler (`crash_guard`) for the case where no ordinary
code gets to run.

The supervisor never calls `gst_init`, never loads a plugin and never constructs a candidate. It
is the same binary, so on macOS the GStreamer dylibs are mapped in both halves — that is
unavoidable without shipping two binaries — but the supervisor does not execute the code that
kills the worker.

## Run 1 — deliberate abort mid-session (the case that used to leak)

`QUASAR_HARNESS_ABORT_AFTER_S=10`, 20 s run. The abort fires 10 s in, with the session live and
frames decoding.

```
harness-live: session 0f1c9ecd-6c3e-41f7-80e1-b8e5369586e7 created
harness-live: deliberate abort scheduled in 10 s
photon-gstreamer: video branch attached: H265 -> h265parse -> vtdec_hw -> CVPixelBuffer (zero-copy) -> Metal
photon-gstreamer: video stats PeerStats { packets_received: Some(562), packets_lost: Some(0), ... }
harness-worker: QUASAR_HARNESS_ABORT_AFTER_S reached; aborting deliberately to exercise supervised cleanup
harness-supervisor: worker killed by signal 6
harness-supervisor: session recorded by [session-file, crash-file]
harness-supervisor: worker killed by signal 6 while holding session 0f1c9ecd-... ; deleting it
harness-supervisor: DELETE /v1/sessions/0f1c9ecd-6c3e-41f7-80e1-b8e5369586e7 accepted
harness-supervisor: GET /v1/sessions shows no live sessions for this identity
harness exit: 134
```

- The worker really died of a signal (6, `SIGABRT`) — no exit status, no unwind, no lease.
- **Both** records caught the session id: the ordinary write and the signal handler. The handler
  is the one that matters for a crash arriving before the ordinary write, and it demonstrably
  runs on a dying process.
- The session was deleted and `GET /v1/sessions` came back empty.
- Exit code 134 (`128 + SIGABRT`), so a crash cannot be mistaken for a pass or for an ordinary
  failure by whatever runs the harness.

## Run 2 — clean run, same build (no regression)

```
harness-live: session cae8ae84-3f00-4c45-bb85-5d47b7cef0a4 stopped_cleanly=true stop_ms=63 cleanup_succeeded=true
harness-supervisor: worker exited cleanly
harness-supervisor: session recorded by [session-file]
harness-supervisor: confirming session cae8ae84-... is deleted
harness-supervisor: DELETE /v1/sessions/cae8ae84-3f00-4c45-bb85-5d47b7cef0a4 accepted
harness-supervisor: GET /v1/sessions shows no live sessions for this identity
harness exit: 0
```

The crash file is empty on this path, which is the point: it is written only by a dying process.
The supervisor still issues its DELETE — the worker's lease had already deleted the session, and
the second request costs one round trip. Skipping it on a "clean" exit would mean trusting the
exit status of a process whose whole problem is that it sometimes cannot produce one.

## Run 3 — Ctrl-C, with the supervisor deaf to it

A real process-group `SIGINT` 25 s into a 120 s run, which is what a terminal sends on Ctrl-C:

```
--- sending SIGINT to process group 27797 (Ctrl-C)
harness-live: interrupt received; unwinding the run so the session lease deletes it
harness-supervisor: worker exited cleanly
harness-supervisor: DELETE /v1/sessions/1074d42b-27ce-4db7-86ba-51d3a0022c10 accepted
harness-supervisor: GET /v1/sessions shows no live sessions for this identity
```

The interrupt reached the worker, which unwound through its lease; the supervisor ignored it,
outlived the worker, and did the confirming DELETE. Before this, Ctrl-C killed the supervisor
first — it is in the same process group — orphaning the worker and skipping the cleanup the
supervisor exists to perform.

`SIG_IGN` survives `exec`, so the worker resets the disposition itself before installing its
handler. Both directions are unit-tested with a real process-group signal against a child in its
own group: the supervisor survives, the worker still dies, and an unprotected control process dies
too (so the test cannot pass by failing to deliver the signal).

## Run 4 — the supervisor itself is killed, and `recover` redeems the record

The one ending the supervisor cannot cover is its own death. `SIGKILL` to the supervisor 25 s into
a run, leaving an orphaned worker holding a live session:

```
--- record left on disk:
run-21150-6ff4b96b-5877-4380-b0c5-38ce60d33532
harness-live: session 0c6657eb-dfad-4327-b1b5-28c5a6aee8ae created
--- orphaned worker still running?
21153
--- recover
harness-recover: control plane https://192.0.2.5:8443
harness-recover: session 0c6657eb-dfad-4327-b1b5-28c5a6aee8ae was left by pid Some(21150); deleting
harness-recover: DELETE /v1/sessions/0c6657eb-dfad-4327-b1b5-28c5a6aee8ae accepted
harness-recover: GET /v1/sessions shows no live sessions for this identity
harness-recover: deleted 1 abandoned session(s)
```

This is why the records live at `$XDG_STATE_HOME/quasar-harness` (or `~/.local/state/...`) rather
than a random temp directory: a record under a name nobody can predict is a record nobody can
sweep. Each record names the pid that owns it and the control plane it belongs to, so `recover`
leaves live runs alone (`kill(pid, 0)`) and refuses to DELETE an id against a rig it was not
created on. The record is removed only after every id in it has been acted on, so a failed DELETE
stays retryable.

## Also covered by tests, not by a rig

- `harness/tests/crash_recovery.rs` re-executes the test binary with one test selected and an
  environment that turns it into an `abort()`, then asserts the corpse named its session. This is
  the same mechanism run 1 exercises, without needing a rig or a real memory bug.
- `a_worker_that_hangs_is_killed_and_reported_as_timed_out` covers the other ending the worker
  cannot report: a process that never exits. Budget is the run duration plus 240 s, which is a
  stuck-process backstop rather than a performance assertion — session creation alone may wait
  90 s for `running`.
- A truncated record (a crash caught mid-write) is ignored rather than DELETE-ed, so the
  supervisor never issues a request against an id that is not ours.

## Commands

```
eval "$(scripts/dev/rig-dev-login.sh gpu-test --ttl 2h)"
QUASAR_MEDIA_DEBUG=1 QUASAR_APP=Steam QUASAR_HARNESS_ABORT_AFTER_S=10 \
  ./target/release/quasar-harness --adapter gstreamer --profile 1080p60 --duration-s 20 \
  --scenario baseline --topology clean-lan --evidence-dir artifacts/runtime \
  --evidence-name ncr-crash-abort

cargo test -p quasar-harness --test crash_recovery

# after any crash, on the machine that ran it
./target/release/quasar-harness recover --host 192.0.2.5
```

## What is still not covered

- A machine that loses power mid-run leaves both the session and its record untouched until
  someone runs `recover` on that machine — or the server's own lease timeout fires, which is a
  server-side concern (`accreleus/quasar`), not one a client can close.
- `recover` is manual. Nothing runs it automatically at start-up, because a sweep that fires
  without being asked would DELETE sessions a colleague is using on a shared rig if the records
  ever misidentified their owner. Run it after a crash, or before a session-capacity complaint.
- Installing `SIGSEGV`/`SIGBUS` handlers in the worker replaces the ones Rust's runtime uses to
  report a stack overflow, so an overflow there now reads as a plain segfault. A worse message in
  exchange for cleanup that happens; it applies to the worker only.
