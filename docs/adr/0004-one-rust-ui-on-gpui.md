---
status: accepted
---

# One Rust UI on GPUI replaces the per-platform native shells

Photon's player shell becomes one Rust application built on GPUI, through the community toolkit
`pierreaubert/gpui-toolkit`, on every phase 1 platform: macOS, Linux, tvOS and iOS/iPadOS. It
replaces the SwiftUI shells (`shells/macos`, `shells/ios`, `shells/tvos`, `shells/apple-shared`)
and the GTK4 shell (`shells/linux`). Owner decision, 2026-11-14. It supersedes owner decision 1
and key decision 2 of `docs/spec/photon-0.6-client-spec.md` ("UI is native per platform").

## Why

A review of `main` at `abc5f5a` found that the platforms behave differently because Quasar
behaviour lives in the shells, not because of their widgets. The runtime around `core::player`
(threading, heartbeat, control transport, TLS trust, token restore, launch and cancel ordering,
input meaning) is written once in Swift, again in Rust for GTK, and a third time for tvOS, and the
copies disagree: cancelling a reattach ends the session on Linux and not on Apple; the mouse is
absolute on Linux and relative on macOS; tvOS skips the certificate-offer comparison. One UI in
the core's own language removes the copies instead of keeping them in step.

## Considered options

- Keep native views per platform and move the policy into `core`. Rejected by the owner: it still
  leaves three UI codebases (four with Android) to keep at parity.
- The hybrid webview the 0.6 spec documents as its fallback. Not chosen.

## Consequences

- The shell links `core` as a Rust crate and drives `player::Player` directly. UniFFI, the
  generated Swift bindings and `ffi_player` retire once the last Swift shell is gone.
- Policy moves into `core` as each screen is ported. The Swift and GTK copies are deleted, not
  repaired; no bug-for-bug parity with a shell that is being replaced.
- On Apple platforms the presentation adapter does not change. The shell keeps `core`'s
  `CAMetalLayer` in a native view below GPUI's view and draws its UI over it
  (`shells/photon/src/video_host.rs`); a live 1080p60 session ran this way on macOS on
  2026-11-14. The toolkit's iOS and tvOS renderer cannot draw video surfaces, so layering is the
  one approach that carries to every Apple platform. Linux needs a new path in place of
  `gtk4paintablesink` when it switches over.
- ADR-0001's seam holds for media and presentation: decoded frames and PCM stay on the media
  side, and the engine stays GStreamer (ADR-0002). Its native-shell premise is replaced here.
- The toolkit is pre-1.0 with one maintainer, and its release policy makes no production-support
  claim for its iOS, tvOS and Android backends. The owner accepts that. Defects we find are fixed
  and contributed upstream. The dependency is pinned by the committed `Cargo.lock`, and every
  build passes `--locked`; `gpui-ui-kit` alone is held by `rev`, because the toolkit names GPUI
  without one and a second `rev` would compile two incompatible copies.
- tvOS focus: the toolkit maps Siri Remote presses to arrow keys for GPUI focus groups; the
  screens still need their focus groups wired. Accessibility is unmeasured.
- The 0.6 spec made other platforms' UI wait for the owner's visual verdict on macOS. The order
  below replaces that gate: the later platforms reuse the macOS screens, so the verdict is given
  once, on macOS.
- Order: the Apple platforms first. macOS video spike, then the macOS shell screen by screen
  (sign-in and trust, library, launch, session), then tvOS, iOS and iPadOS. Linux switches over
  only once those are right; `shells/linux` stays as it is until then. iOS and iPadOS still have
  no media engine, whatever the UI.
- The Quasar web client stays the visual and behavioural reference, and the generated design
  tokens stay the source of values.
- The 0.6 spec's UI sections and its M1 to M3 UI tickets describe SwiftUI and GTK work and are
  superseded; they need reissuing against this decision. Until then, no new SwiftUI or GTK screen
  work starts.
