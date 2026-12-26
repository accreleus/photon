# ADR-0009: Photon's changes to gpui are commits in a fork, pinned by revision

- Status: accepted. Decided by the owner on 2026-12-27: the later steps of #63 start, `/play` moves
  first, then the mirror for screen readers (#274).
- The other options and their cost are in the plan in #63 (2026-12-25).

## Context

gpui comes from `pierreaubert/sotf-3rdparties` (upstream here), at `233ef4e`. `/play` needs changes
in two of its crates, `gpui_web` and `gpui_wgpu`, and Photon carried whole copies of both in
`third_party/`. #274 needs a change in gpui itself. A copy of that would add about 133,000 lines.

## Decision

- **One public fork, `accreleus/sotf-3rdparties`, branch `photon`.** It starts at `233ef4e`, the
  commit in use. Each change is one commit, with its row in the crate's `PHOTON.md`, and a `PHOTON`
  mark where it adds or alters source. A change that only removes lines has no mark.
- **`/play` uses it now, by full revision.** `shells/photon-web/Cargo.toml` replaces three crates of
  upstream's address: `gpui`, `gpui_web` and `gpui_linux`. The fork's crates name each other by
  path, so the rest follows, and there is one `gpui` in the build. If one of the three were left
  out, crates of upstream's newest commit would come in beside the fork's: a second `gpui`, or a second
  `gpui_wgpu`. `scripts/check/check-lock-files.sh` refuses both.
- **The native builds stay on upstream's `233ef4e`** with their own copies in `third_party/`, until
  a later step of #63. Until then a change in the fork reaches `/play` only. The shadow fix in
  `gpui_wgpu` is one: iOS, Android and Linux draw with that crate too, without the fix.

## What a pin needs

- **The commit stays reachable.** The branch `photon` is never force-pushed and never deleted. A
  commit that no branch has can vanish, and then no build of that Photon version works.
- **A reviewer checks that the commit is on that branch.** GitHub serves a commit of any fork in the
  network under every fork's address, so the address and the revision do not show who made it:
  `git branch -r --contains <revision>` in a clone of our fork must name `origin/photon`.
- **The change is reviewed in the fork's own diff**, from the old revision to the new one. Photon's
  pull request shows only the revision.
- `packaging/licenses/embedded-notices.tsv` names the revision that the notices were compared with. A
  build of the notices stops when the lock has another one.

## The GPL directories

The fork is of the whole repository, which makes a merge from upstream an ordinary merge. It has two
directories under GPL-3.0 that Photon does not use, `rdsd2pcm` and `vst3-sys`. cargo checks out the
whole repository, as it already did with upstream's, and compiles only what is in the lock file.
Neither is in one. `scripts/check/check-lock-files.sh` refuses both, and `nih-plug`, the crate that
can use `vst3-sys`, in every lock file here. `packaging/licenses/about.toml` accepts no GPL licence, so
making a release's notices would stop too.

## Consequences

- An update from upstream is a merge in the fork and a new revision here, not a new copy.
- Checks that read the crates' source take it from cargo's checkout, and fail when it is not there
  (`scripts/check/check-photon-web-fork.sh`).
- `/play` cannot be built when GitHub does not serve the fork and cargo has no copy of it. The same
  already held for upstream.
