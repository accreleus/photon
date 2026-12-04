# AGENTS.md — operating context for Photon

First-party, player-only native client for Quasar. The production direction was reset on
2026-09-02; the existing implementation and `docs/phase9/` are prior experiments, not constraints.
Read `CONTEXT.md`, `docs/adr/`, and `docs/spec/photon-0.6-client-spec.md` (the plan of record) before
native client architecture or implementation work. `docs/spec/native-client-architecture-reset.md`
and GitHub issue #52 are the earlier reset spec, superseded where the 0.6 spec differs.

## Workflow (convention: no server-side branch protection on either branch)

Same branching model as `accreleus/quasar` (owner, 2026-11-14). Neither `main` nor `develop` is
protected server-side, so the discipline is yours to keep:

- **`main` is production.** A merge into `main` needs the owner's explicit sign-off and comes
  only from `develop`, as a PR.
- **`develop` is the integration branch.** All day-to-day work targets it.
- **Never commit or push directly to `main` or `develop`.** Branch off `develop` per ticket,
  named `feat/…`, `fix/…`, `docs/…` or `chore/…` (no personal or tool prefixes such as
  `<user>/…` or `claude/…`), open a **PR into `develop`**, get a **separate-lane review** (a
  reviewer agent or human), address blocking findings, then merge and delete the branch.
- Block a merge only on **Critical/High** review findings.
- After any push, verify `git ls-remote origin <branch>` == local `git rev-parse HEAD`
  (a silent non-fast-forward has bitten this project before).
- Conventional-commit messages (`feat:`/`fix:`/`chore:`/`docs:`); end with the
  `Co-Authored-By:` trailer.

## Target architecture

- Shared Rust policy and deterministic state under one state/action interface.
- GStreamer media engine behind a replaceable seam (ADR-0002; the libwebrtc comparator is retired).
- Hardware-native decode and presentation; decoded frames and PCM never cross UniFFI.
- UI rule (ADR-0004, 2026-11-14): one Rust UI on GPUI (`pierreaubert/gpui-toolkit`) on every
  platform, linking `core` directly. It replaces the SwiftUI and GTK4 shells; start no new SwiftUI
  or GTK screen work. The Quasar web client is the visual and behavioural reference, never vendored
  code. Toolkit defects are fixed and contributed upstream.
- Phase 1 platform scope: macOS on Apple Silicon first (the proving ground), then iOS/iPadOS/tvOS
  and Linux. **Android is deferred**: no Android work in phase 1. Windows comes later.
- Plan of record: `docs/spec/photon-0.6-client-spec.md`, which supersedes the architecture reset
  spec where they differ.

The current `core/`, `harness/`, and `shells/` tree is experimental evidence. Replace it
incrementally after the new spec and tickets approve each change; do not create parallel `legacy/`
and `v2/` implementations.

`protocol/` is the canonical `quasar-protocol` submodule and the only code-generation source.
Contracts change in that repo through its sign-off process, never in a Photon copy. NCR-01
established the canonical baseline: `protocol.pin`, the submodule gitlink, `CONTRACT_VERSION`, and
generated Rust models agree, while CI rejects pin or code-generation drift.

## Build / test

```
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
These commands verify the current experimental tree. New work retains fast deterministic checks,
but the 0.6 spec and its tickets define the replacement verification matrix. GStreamer is the
engine (ADR-0002); the libwebrtc comparator is retired.

**If you touched anything the Apple shells see — `core/`'s UniFFI surface, `shells/macos`,
`shells/apple-shared`, `shells/ios` — also run:**

```
scripts/check/check-apple-shells.sh
```

One command for the macOS typecheck, both UniFFI drift checks, and the iOS app build. Run it with
no flags; the flags exist for CI, which has to split the work across two runner images.

The iOS build is in there because nothing else catches its failure mode. `shells/apple-shared`
holds a **second copy** of fourteen files that also live in `shells/macos` (a deliberate,
documented trade — see that package's README), so a change to one copy silently leaves the other
behind. The drift checks cannot see it: they compare generated bindings, and these are
hand-written. #110 broke the iOS build exactly this way and every check anyone ran stayed green.

## Live test rigs (NCR-02/NCR-04/NCR-17)

The `qses`/`qstack`/`qnv`/`qnetem` rig skills referenced by earlier versions of this doc are
**not present on this machine** (no `.claude/skills/` directory in this checkout) — do not assume
they are available. This section documents the three hosts directly, from the monorepo's
`.claude/skills/_shared/hosts.json` (verified live 2026-09-03), and `scripts/dev/rig-dev-login.sh`
for unattended authentication.

- **gpu-test** — role `gpu-test`, the **NVIDIA validation host**: a Fedora VM on lab-host with an
  RTX 5090 passed through. Control plane `https://192.0.2.5:8443` (self-signed TLS), agent API
  `http://192.0.2.5:8080`. It is also the **only** host the Linux client (`shells/linux`) is built
  and run on. Nothing is installed on the gpu-test host itself: builds go through the derived image
  `photon-linux-dev:latest` (`shells/linux/Dockerfile.dev`, built from Quasar's own
  `quasar-agent-dev`), with the repo bind-mounted under `/home/dev/photon-work/photon` — never
  inside the Quasar checkout. Check `df -h /` before building and `docker builder prune -af`
  first if `/` has under 25 GB free. The NVIDIA decoders (`nvh264dec` and friends) register only
  when the `deploy_quasar-nvidia-driver` volume is mounted at `/opt/quasar/nvidia-driver` with the
  EGL/GBM environment from `quasar/deploy/validate-image.sh`; without it the `nvcodec` plugin
  loads but registers no decoder, and the Linux adapter correctly reports that it found none. See
  `shells/linux/README.md` for the exact `docker run` lines and
  `docs/evidence/ncr-08-linux-2026-09-03.md` for what has and has not been verified there.
- **lab-host** — role: AMD iGPU VA/Vulkan encode host (9950X3D Raphael iGPU). **No longer the
  NVIDIA host** — its own `nvidia-smi` reports "No supported GPUs" because the RTX 5090 is
  passed through to gpu-test instead; lab-host is that VM's hypervisor plus a general home-lab
  appliance box (many unrelated containers run here too). Control plane
  `https://192.0.2.4:18443` (self-signed TLS), agent API `http://192.0.2.4:18080` (**not** the
  control plane — the control plane is the `:18443` port).
- **aux-infra** — role `aux-infra`, **sanctioned infrastructure only**: network-impairment shaping
  and the headless browser peer for tests aimed at gpu-test. Building or quality-testing Quasar
  itself here is banned by standing operator directive. Control plane `https://192.0.2.8:8443`,
  agent API `http://192.0.2.8:8080`.

All three hosts are reachable over SSH non-interactively; see `scripts/dev/rig-dev-login.sh` for the
exact SSH invocations. Do not deploy, restart, or reconfigure any rig from this repo.

### Unattended login: `scripts/dev/rig-dev-login.sh`

For CI-shaped or unattended verification runs that need to authenticate against a rig's control
plane **without an operator credential**, use:

```
scripts/dev/rig-dev-login.sh <lab-host|gpu-test|aux-infra> [--ttl 8h] [--role user] [--fresh] [--json]
```

It SSHes to the rig, reads the control plane's per-boot dev-only key
(`QUASAR_DEV_AGENT_AUTH=1`, `/run/quasar/dev-agent-key`), mints a throwaway auto-reaped identity
via `POST /v1/dev/agent-session`, and prints shell-exportable `QUASAR_API=`, plus either
`EMAIL=`/`PASSWORD=` (password mode) or `QUASAR_TOKEN=`/`QUASAR_TOKEN_EXPIRES_AT=` (token mode)
on stdout. In practice this always resolves to **token mode**: a dev-minted identity's real
password is randomly generated server-side and never returned by the API, so
`POST /v1/me/password` cannot prove a current password and 401s — see the script's own comments
and `quasar/protocol/control-api.md` ("Dev-only agent auth"). Everything but the final
`KEY=value` lines goes to stderr; nothing is ever printed to a log. Requires
`QUASAR_DEV_AGENT_AUTH=1` on the target stack (true for all three hosts as of 2026-09-03).

**Identity reuse.** A rig creates a per-user home on that identity's *first* session, and the
reaper never deletes homes — minting a fresh throwaway identity on every invocation quietly fills
the rig's disk with abandoned homes over time (this is what happened to gpu-test: 67 GB across 31
homes before this existed). So the script now caches the minted token, its expiry, and the
identity's email per `<host>.json` under
`${XDG_STATE_HOME:-~/.local/state}/quasar-harness/dev-login/` (mode `0600`), keyed by rig and
`--role`, and reuses it — printing `reusing identity <email> (expires in Nm)` to stderr and
skipping the SSH/mint/password-attempt steps entirely — whenever the cache exists, its role
matches, and more than 5 minutes remain before expiry. `--ttl` now defaults to `8h` (the server's
own max), so one identity per rig comfortably covers a working day. Pass `--fresh` to force a new
identity anyway (a role switch does this automatically, since the cache is per-role). The cache
file is the one place this script ever writes a token/password to disk; it and its parent
directory (`0700`) are the only things worth cleaning up if you want to force every rig back to a
fresh identity by hand.

This script does not launch or drive a live session — see the (currently absent) `qses` skill in
the monorepo for that, if and when it is added back to this checkout.

### Unattended macOS shell verification: `scripts/dev/dev-app.sh --run` + `PHOTON_DEV_*`

For verifying the macOS shell (`shells/macos`) against a live rig without driving the sign-in UI
by hand, `rig-dev-login.sh`'s output feeds a dev-only auto-login path in the shell itself
(`Sources/QuasarClient/Models/DevTokenLogin.swift`), compiled in only for a DEBUG build or when
`PHOTON_DEV_TOOLS` is defined. `scripts/dev/dev-app.sh` `export`s `PHOTON_DEV_TOOLS=1` unconditionally
before its `swift build` — `swift build -c release` does not auto-define `DEBUG`, so without that
export this path would silently compile to nothing and the one-liner below would fall straight
through to the normal login with no error. `scripts/release/package-macos.sh` (the actual release/
notarized path) never sets it, so a shipped build never contains this code at all — see
`Package.swift`'s `photonDevToolsSwiftSettings`, and verify with
`nm build/macos-dev/Photon.app/Contents/MacOS/Photon | grep -c DevTokenLogin` (nonzero after
`dev-app.sh`) against the same on a `package-macos.sh` output (zero).

```
eval "$(scripts/dev/rig-dev-login.sh lab-host --ttl 2h)" &&   PHOTON_DEV_API=$QUASAR_API PHOTON_DEV_TOKEN=$QUASAR_TOKEN PHOTON_DEV_TLS_SHA256=$QUASAR_TLS_SHA256   scripts/dev/dev-app.sh --run
```

`rig-dev-login.sh` now also prints `QUASAR_TLS_SHA256=<lowercase hex>` — the SHA-256 of the DER
leaf certificate the control plane presents, fetched by a fresh, independent TLS handshake
(`openssl s_client`) straight from the machine running the script, never from anything the app or
the server claims about itself. `scripts/dev/dev-app.sh --run` builds as usual, then `exec`s the built
binary directly (not `open`, which launches through LaunchServices and does not pass through the
invoking shell's environment) so `PHOTON_DEV_API`/`PHOTON_DEV_TOKEN`/`PHOTON_DEV_TLS_SHA256` reach
the app.

On launch, if all three `PHOTON_DEV_*` variables are present, the app fetches the control plane's
presented certificate chain (the same `ServerCertificateFetcher` the add-server "trust this
certificate" UI uses) and pins it **only if** one of the presented certificates' SHA-256
fingerprint exactly matches `PHOTON_DEV_TLS_SHA256`. There is no trust-on-first-contact: if
nothing matches, the dev login aborts with a clear `stderr` message and the app falls through to
the normal sign-in UI. On a match, it signs in with `PHOTON_DEV_TOKEN` via the normal per-server
Keychain token path and lands on the library — no password, no interactive login. The token is
never logged or printed. The dev-injected server entry and its Keychain items (token + the
certificate pin, both through the same `Keychain.SecurityPolicy` storage a real player action
uses) are removed automatically on app termination; a pre-existing, player-created server sharing
the same URL is never touched.

If the app crashes or is force-quit instead of terminating normally, that cleanup never runs and
the dev-injected server + its two Keychain items (service `com.quasar.photon.token` and
`com.quasar.photon.securitypolicy`, both keyed by the entry's UUID) are left behind. This is low-
stakes — the token is short-TTL and rig-scoped (`--ttl`, capped at 8h) and the pin is just the
rig's own already-non-secret certificate — but to clear it: relaunch normally, find the server
named "Dev (rig)" in the server switcher, and remove it (which deletes its Keychain items too), or
delete the Keychain items directly via Keychain Access / `security delete-generic-password`.

## Current work

`docs/spec/photon-0.6-client-spec.md` is the plan of record; its tickets live in Linear (project
Photon) via `docs/spec/photon-0.6/linear-map.json`. GitHub issue #52 (the architecture reset) is
superseded by it. Phase 9 issues
#1–#6 are closed historical work and are not the implementation sequence for the reset.
