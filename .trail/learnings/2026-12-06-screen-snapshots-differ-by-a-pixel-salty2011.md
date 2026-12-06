---
title: "Screen snapshots differ by a pixel between Macs, so every screen gets the ±1 tolerance instead of being regenerated"
author: Salty2011
date: 2026-12-06
branch: fix/stale-library-snapshots
id: l-c0f99022
scope: repo
status: active
src: agent
touches:
  - scripts/check/check-photon-macos.sh
  - scripts/dev/photon-snapshots-regen.sh
  - shells/photon/README.md
  - shells/photon/src/bin/snapshots.rs
  - shells/photon/src/snapshot.rs
---

## Decided
The committed screen snapshots are compared within ±1 per channel for every screen, not only the blurred-glass ones. Plain screens' antialiasing also rounds differently between GPUs.

## Tried and ruled out
Regenerating the snapshots to clear a gate failure. Rendering on a different Mac rewrote 43 of 178 PNGs (41 glass screens, plus 2 plain library screens with a single pixel off by one). Committing those renders would only move the failure to the Mac that drew the committed set.

## Watch out
When the snapshot gate reports a plain screen as changed, decode both PNGs and check the size of the difference before regenerating. Say which Mac drew the set when you commit it. Pass the private repo's develop branch as the regen base: in a checkout whose origin is the public mirror, the script's default base ref points at the wrong history.

In the code: scripts/check/check-photon-macos.sh check_committed_snapshots, scripts/dev/photon-snapshots-regen.sh (PHOTON_SNAPSHOT_BASE=private/develop), shells/photon/src/snapshot.rs GLASS_TOLERANCE, `photon-snapshots --near-pixels A B`.
