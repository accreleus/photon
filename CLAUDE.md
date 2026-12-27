# CLAUDE.md — quasar-client agent context

quasar-client is the native client for Quasar (protocol companion — the
control plane and node agent live in the quasar repo). Shared contracts live
in quasar-protocol; changes to them require coordination across both repos.

## Phase 1 scope (Photon 0.6)

The plan of record is `docs/spec/photon-0.6-client-spec.md`; its tickets are in
`docs/spec/photon-0.6/photon-0.6-tickets.json`, mapped to Linear (project Photon) by
`docs/spec/photon-0.6/linear-map.json`.

- Platforms, phase 1: macOS first (the proving ground), then iOS/iPadOS/tvOS and Linux.
  **Android** was deferred, then opened by the owner on 2026-12-25 at parity with iOS/iPadOS,
  emulator only: `docs/adr/0008-android-client-route.md`.
- UI rule (ADR-0004, 2026-11-14): one Rust UI on GPUI (`pierreaubert/gpui-toolkit`) on every
  platform, linking `core` directly. It replaced the SwiftUI and GTK4 shells, which were deleted on
  2026-12-06 (last at `c882d603`; `docs/legacy-shell-parity.md` lists what they did). The Quasar web client is the visual and behavioural reference only, never vendored
  code. Toolkit defects are fixed and contributed upstream.

## Git workflow

Same branching model as `accreleus/quasar` (owner, 2026-11-14):

- `main` is production. A merge into `main` needs the owner's explicit sign-off; it comes only
  from `develop`, as a PR.
- `develop` is the integration branch. All day-to-day work targets it.
- Work happens on a branch off `develop` named `feat/…`, `fix/…`, `docs/…` or `chore/…` (no
  personal or tool prefixes such as `<user>/…` or `claude/…`). Open a PR into `develop`, obtain a
  separate-lane review, address Critical and High findings, then merge and delete the branch.
- Never commit or push directly to `main` or `develop`. Neither is protected server-side, so the
  convention is the gate. After every branch push, verify the remote branch SHA equals the local
  HEAD.
- CI is manual (`workflow_dispatch`) while the repository is private: run the gates locally and
  say in the PR which ones you ran.

`quasar-protocol` contract changes still require their own explicit sign-off and must land there
before Photon bumps its submodule revision.

## Starting the app

**Starting a debug build of the app** (macOS, Linux): it ends at once unless it is told whose data to
use. An agent, a test and a script always give it a new folder and a time limit:

```
PHOTON_DATA="$(mktemp -d)" PHOTON_TIME_LIMIT_S=600 shells/photon/target/debug/photon
```

`PHOTON_DATA=mine` uses the saved servers and the keychain of the person logged in. It is for that
person only, as are `photon-macos-app.sh --run` without `PHOTON_DATA`, `--install`, and the copy in
`~/Applications`. An agent never uses those, also when its shell looks like a terminal. A release
build does not ask, so do not start one on a person's machine.
`scripts/check/check-photon-starts.py` fails on a new place that does any of this;
`shells/photon/README.md`, "Whose data a debug build uses", has the rest.
