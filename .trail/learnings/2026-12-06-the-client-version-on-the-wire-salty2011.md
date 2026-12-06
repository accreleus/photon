---
title: The client version on the wire is plain MAJOR.MINOR.PATCH; the full pre-release version is only for people
author: Salty2011
date: 2026-12-06
branch: chore/rust-1.100
id: l-f8b92e0c
scope: repo
status: active
src: agent
touches:
  - core/src/lib.rs
---

## Decided
Quasar's protocol makes the client version strict MAJOR.MINOR.PATCH. A pre-release build (0.6.0-alpha.1) presents its release core (0.6.0) on the wire, and shows the full string only where a person reads it (About, diagnostics, automation output, "this build is …" text).

## Watch out
Quasar's login gate refuses an unparseable version with 426 whenever the server sets a minimum client version, so sending the raw crate version locks a pre-release build out of sign-in. The bearer-header gate instead ignores a malformed value, which silently disables the gate. Any new wire field carrying the client version must use the strict constant. Separately, the macOS bundle's CFBundleShortVersionString still gets the full pre-release string, which the App Store rejects.

In the code: core/src/lib.rs CLIENT_VERSION (wire, built from CARGO_PKG_VERSION_MAJOR/MINOR/PATCH) vs CLIENT_BUILD_VERSION (people); server side quasar control-plane/internal/auth/version.go; protocol control-api.md "X-Quasar-Client-Version". Fixed in PR #2.
