# Update channels — macOS release/update design (NCR-18/#70)

Design only. Nothing here is implemented in the app yet; `scripts/make-appcast.sh` (this same
change) produces the appcast XML file format described below, but no Sparkle dependency has been
added to `shells/macos/Package.swift` (a separate lane owns that file — see the PR this doc
shipped with). This document is what that lane builds against.

## Why Sparkle 2

Photon already ships outside the Mac App Store (`docs/spec/native-client-architecture-reset.md`;
`scripts/release/package-macos.sh` builds a notarized, Developer-ID-signed `.dmg`). Outside the Store, an
app is responsible for its own update mechanism. [Sparkle](https://sparkle-project.org/) 2 is the
de facto standard for this on macOS: EdDSA-signed appcasts, background download, delta updates,
and a well-understood security model (the appcast itself travels over HTTPS; the payload is
additionally signed so a compromised or MITM'd CDN cannot substitute a malicious build even over
plain HTTP). Building a bespoke updater would mean re-solving problems Sparkle has already solved
and audited.

## Channels

Two appcast feeds, two URLs, one binary:

| Channel | Audience | Cadence |
| --- | --- | --- |
| `stable` | default; every install that has not opted in to `beta` | tagged releases only |
| `beta` | opted-in via Settings → Advanced (not built yet — tracked with the rest of the update UI) | release candidates, ahead of `stable` |

Both channels are separate appcast XML documents (`appcast.xml`, `appcast-beta.xml`) at fixed
paths under the same release host — not one feed with a channel attribute — because Sparkle's
`SUFeedURL` is resolved once per launch from `Info.plist` (or an `SPUUpdaterDelegate` override),
and two static files are simpler to reason about and to serve from a plain object store than one
feed a client has to filter. `beta` is a superset feed: every `stable` release also appears in
`beta` (a beta-channel user always sees the newest of either stream). `make-appcast.sh` itself
only ever knows about the one appcast file it is told to write (`--out`) — the superset property
is enforced by the caller, `scripts/release-macos.sh`, via a separate merge step
(`scripts/merge-appcast-items.sh`, tested by `scripts/test-merge-appcast-items.sh` against
fixtures in `scripts/tests/appcast-merge/`; all four were removed while Sparkle is not wired into
`release.yml`, and remain in git history before the scripts/ reorganisation) run in whichever direction the current release needs:
- `--channel beta`: **before** signing and appending the new beta item, `release-macos.sh` merges
  every item already in the release's stable appcast into the beta appcast (deduplicated by
  `sparkle:version`, re-sorted newest first) — so a beta feed that has never seen a prior stable
  release still ends up carrying all of them, not just the new beta build.
- `--channel stable`: **after** signing and appending the new stable item, `release-macos.sh` runs
  the same merge in the same direction (stable → beta) again, so that release also lands in the
  beta feed and beta never falls a release behind.

Both directions use the identical merge, which is why one script and one test cover both — see
`scripts/release-macos.sh`'s STEP 3 for exactly where each call happens.

## Appcast format

Sparkle 2's native format: an RSS 2.0 document with the `sparkle:` namespace. One `<item>` per
release, newest first:

```xml
<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
  <channel>
    <title>Photon</title>
    <link>https://updates.quasar.example/appcast.xml</link>
    <language>en</language>
    <item>
      <title>Version 0.4.0</title>
      <pubDate>Wed, 03 Sep 2026 00:00:00 +0000</pubDate>
      <sparkle:version>0.4.0</sparkle:version>
      <sparkle:shortVersionString>0.4.0</sparkle:shortVersionString>
      <sparkle:minimumSystemVersion>13.0</sparkle:minimumSystemVersion>
      <description><![CDATA[<h2>0.4.0</h2><ul><li>release notes here</li></ul>]]></description>
      <enclosure
        url="https://updates.quasar.example/Photon-0.4.0-arm64.dmg"
        sparkle:version="0.4.0"
        sparkle:shortVersionString="0.4.0"
        length="123456789"
        type="application/octet-stream"
        sparkle:edSignature="BASE64_ED25519_SIGNATURE" />
    </item>
  </channel>
</rss>
```

`sparkle:version` is `CFBundleVersion` (the build number `package-macos.sh` stamps from
`BUILD_NUM`, falling back to the Cargo version — see that script's STEP 3);
`sparkle:shortVersionString` is `CFBundleShortVersionString` (the Cargo/`CARGO_PKG_VERSION`
release version, P9-08). Sparkle compares `sparkle:version` to decide "is this newer", so it must
be monotonically increasing per channel even across `stable`/`beta` — a beta build that later
becomes the stable release keeps (or exceeds) its beta build number, never resets it.

## EdDSA signing key

Sparkle 2 uses Ed25519 (`sparkle:edSignature`), not the deprecated DSA scheme from Sparkle 1.
**The private key never lives in this repository, in CI, or in any file `scripts/make-appcast.sh`
reads by default.** It is a maintainer-held secret, generated once with Sparkle's own tool:

```sh
# From a Sparkle 2 release's bin/ directory (or `brew install sparkle`, which installs it as
# `generate_keys`):
generate_keys
```

`generate_keys` stores the private key in the **maintainer's own login Keychain** (item name
`Private key for signing Sparkle updates`, service `https://sparkle-project.org`) and prints the
matching public key, which is committed to the app — it goes in `Info.plist` as
`SUPublicEDKey` (base64), which is not secret and is exactly what ships to every user so their
copy of Sparkle can verify a downloaded update before installing it. Re-running `generate_keys`
on a second machine, or exporting the Keychain item, is the maintainer's call and outside this
script's scope; `scripts/make-appcast.sh` only ever reads a Keychain item by name (via
`generate_keys -f` / the equivalent `sign_update` companion tool) or a key file path the caller
supplies explicitly — it never writes, generates, or requests a new key itself. Losing the key
means every existing installation can no longer verify future updates and must be manually
reinstalled from a fresh signed `.dmg`; back it up the way any other release-signing secret is
backed up (this is deliberately the maintainer's decision, not automated here, the same way
`scripts/release/package-macos.sh` requires `PHOTON_SIGN_IDENTITY` from a Keychain the maintainer
controls rather than storing a certificate in the repo).

## `scripts/make-appcast.sh`

```sh
scripts/make-appcast.sh \
  --channel stable \
  --dmg build/macos/Photon-0.4.0-arm64.dmg \
  --version 0.4.0 \
  --build 42 \
  --notes path/to/0.4.0-notes.html \
  --sign-key "Private key for signing Sparkle updates" \
  --url-base https://updates.quasar.example \
  --out build/appcast/appcast.xml
```

- `--dmg` — the already-built, already-signed-and-notarized artifact (`scripts/release/package-macos.sh`'s
  output; this script does not build or sign the app itself).
- `--version` / `--build` — `sparkle:shortVersionString` / `sparkle:version`. Both default to
  reading `CFBundleShortVersionString`/`CFBundleVersion` out of the `.app` inside the given `.dmg`
  (`plutil`/`PlistBuddy`) if not passed explicitly, so a normal release run does not have to repeat
  the version by hand.
- `--notes` — an HTML (or Markdown, converted) fragment for the `<description>` CDATA block.
- `--sign-key` — the `sign_update`/`generate_keys` Keychain item name (or `--sign-key-file <path>`
  for a key file, e.g. in a CI runner with the key injected as a build secret rather than a
  Keychain item — still never committed). Required; the script refuses to emit an unsigned
  `<enclosure>`.
- `--url-base` — where the `.dmg` will actually be hosted; the script only computes the URL
  string and `length` (`stat`) — it does not upload anything.
- `--channel {stable|beta}` — selects only the output feed's filename convention
  (`appcast.xml`/`appcast-beta.xml`) in the `<title>`/version-comparison sense; it does **not**
  merge anything from a sibling feed itself. Keeping `beta` a superset of `stable` is
  `scripts/release-macos.sh`'s job, via `scripts/merge-appcast-items.sh`, run before or after
  this script depending on which channel the release is for — see Channels above.
- `--out` — output path. The script never overwrites an existing appcast file for a version that
  is already present in it (an appcast is an append-only release history); use `--force` to
  intentionally replace an entry (e.g. re-signing after a key rotation).

Internally: `sign_update --ed-key-name "$SIGN_KEY" "$DMG"` (Sparkle's own signer, which shells out
to the Keychain-stored key and prints the `sparkle:edSignature` value) is the only place a
signature is produced; `make-appcast.sh` never re-implements Ed25519 signing itself.

## Client-side update policy

None of this is implemented yet (no Sparkle dependency in `Package.swift`) — this is the contract
the eventual `shells/macos` integration must satisfy:

- **Background download, foreground confirm.** Sparkle's default `SPUStandardUpdaterController`
  behavior: check on a timer, download in the background once a newer item is found, then present
  a "ready to install" prompt. Photon does not auto-restart-and-install without an explicit click
  — `SUAutomaticallyUpdate` stays `false`.
- **Never during a running session.** A game-streaming session holds a live WebRTC connection and
  input capture; forcing an app restart mid-session would drop it. The install-confirmation
  prompt, and any Sparkle-initiated relaunch, is gated on the shared player policy's phase
  (`FfiPlayerState.session?.phase`, `core/src/player.rs`): the shell only allows
  `SPUUpdaterDelegate.updaterShouldRelaunchApplication` (or the equivalent "may I show the install
  prompt now" hook) to proceed when there is no `session`, or the session's phase is a terminal
  one (`stopped`, `failed`, `takenOver`) — never `playing`, `reconnecting`, `reattaching`,
  `failover`, `hostLost`, `swapping`, or any pre-frame launch rung. A check that finds an update
  mid-session queues the prompt and shows it the next time the policy reports a phase outside that
  set (library, post-session), the same "ask when it's safe, not on a timer" shape the shell
  already uses for the token-expiry advisory (`AppState.tokenExpiry`).
- **Confirm before install**, always — no silent/automatic mode, per the background-download
  point above.
- **Rollback via the previous bundle.** Before Sparkle replaces `/Applications/Photon.app` (or
  wherever the current install lives), the *current* `.app` is copied to
  `~/Library/Application Support/Photon/PreviousVersions/Photon-<CFBundleShortVersionString>-<CFBundleVersion>.app`
  (Sparkle 2 exposes this as an `SPUUpdaterDelegate` hook —
  `updater(_:willInstallUpdate:)` / a custom `SPUInstallerDelegate` step — not a built-in feature,
  so this is app-side logic to add). Application Support, not `/tmp` or inside the new bundle
  itself, because it must survive the install it precedes and not be swept by anything that
  clears caches. Retention: the single most recent previous version only (one rollback target,
  not an unbounded archive — Application Support is not a release mirror); a second successful
  update prunes the older of the two kept copies. Rollback itself (relaunching the previous
  bundle, and what if anything un-migrates local state) is **not designed here** — this section
  only commits to *keeping* the previous bundle, which is the prerequisite for whatever rollback
  UX is designed once #70's other sub-items land.
- **Minimum-version hard gate, mapped from the server's `426`.** This is deliberately a *second*,
  independent gate from Sparkle's voluntary channel updates. `core/src/control/error.rs`'s
  `ApiError::ClientTooOld` (`426 client_too_old`, `min_client_version` always present per
  `openapi.yaml`'s `#380` schema — see `core/src/api/generated.rs`'s doc comment on the 426 body)
  is the server, not Sparkle, telling this specific install it is now unsupported. When the
  policy surfaces that as `FfiPlayerProblem { kind: .compatibility, min_client_version: Some(v),
  .. }` (or the equivalent sign-in-time `SignInOutcome.incompatibleVersion`), the shell:
  1. Does **not** wait for Sparkle's periodic check — it triggers an immediate appcast fetch on
     the update channel the install is already subscribed to (`stable` by default), the same
     network request Sparkle would eventually make on its own timer, just not deferred.
  2. Presents a **blocking** card (`LoginView`'s existing `incompatibleVersion` outcome card is
     the precedent for the visual treatment) that states the server's required floor
     (`min_client_version`) and offers only "Update now" (opens the found appcast item's install
     flow) — no "later" affordance, and critically **this gate is not the same code path as the
     session-safety gate above**: an admission-time 426 has, by construction, no running session
     to protect, so it can prompt immediately rather than queuing.
  3. If the appcast's newest item's `sparkle:shortVersionString` is *still* below the server's
     `min_client_version` (the maintainer has not cut a release meeting the new floor yet), the
     card says so plainly rather than offering an update that would not clear the gate, and links
     to the server's advisory `message` for anything more specific the operator configured.

## What is out of scope here

- Actually wiring Sparkle into `shells/macos/Package.swift` and `AppState` (separate lane, per the
  coordinator's explicit "do NOT touch Package.swift" instruction for this change).
- Hosting: where `appcast.xml`/`appcast-beta.xml` and the `.dmg`s physically live (an object store
  URL is assumed above; provisioning it is an infra decision, not a design one).
- `scripts/release-macos.sh` (this same change) treats appcast *generation* as one release step;
  it does not upload anything anywhere — see that script's own dry-run-by-default behavior.
