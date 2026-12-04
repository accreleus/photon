# Accessibility audit — NCR-16 (issue #68) — macOS shell

**Scope reviewed:** `origin/feat/NCR-11-session-ui` (PR #124) at commit `62e1eb6`, a worktree of
`origin/main` at `63aef31` plus that branch's session-HUD consolidation
(`f833a19`, `62e1eb6`). Every file under `shells/macos/Sources/QuasarClient/Views/` (16 files),
`Theme/QuasarTheme.swift`, and `Media/GamepadUINavigator.swift`.

**Method:** static source review only — no XCTest/XCUITest target exists in `Package.swift`
(confirmed: only `GamepadMapperSelfTest`), and this pass did not build or render the app. Color
contrast was computed directly from the sRGB hex constants in `Theme/QuasarTheme.swift`
(WCAG relative-luminance formula, alpha-composited over the ink surface each glass token actually
sits on) rather than eyeballed. Dynamic Type conclusions are reasoned from the font-construction
code path, not observed rendering — flagged explicitly where that matters.

---

## Findings

| File:line | Severity | Criterion | Problem | Fix |
|---|---|---|---|---|
| `Theme/Typography.swift:44-68` | **Critical** | Dynamic Type | `quasarDisplay`/`quasarUI`/`quasarMono` take a `relativeTo:` param, but the **fallback branch** (`.system(size:weight:design:)`, active right now since IBM Plex/Michroma are not bundled — see the file's own doc comment) uses SwiftUI's fixed-size `Font.system(size:)` initializer, which does **not** scale with Dynamic Type. Every `relativeTo:` argument threaded through all 16 view files is currently inert: with the fonts not bundled, essentially all custom-role text in the shipped app ignores the user's text-size setting. | Make the fallback scale too: `Font.custom(".AppleSystemUIFont", size: size, relativeTo: textStyle).weight(weight)` (the standard trick for a scaling *fixed*-size system font on macOS) instead of `.system(size:weight:design:)`. Add a self-test asserting the returned `Font` is not the non-scaling variant, or at minimum a comment warning the next font-availability change must preserve this. |
| `Theme/QuasarTheme.swift:103` (`Accent.base` `#5B6BFF`) | Low (latent) | Color contrast | White text on solid `Accent.base` = **4.21:1**, below the 4.5:1 AA body-text threshold (passes 3:1 large-text only). Not currently used as a solid text background (buttons use the deeper `Accent.action`, 6.34:1 — fine), but nothing stops a future call site from doing so. | Add a doc comment on `Accent.base` warning it fails AA body-text contrast with white and should not back text directly; use `Accent.action` for filled buttons. |
| `Theme/QuasarTheme.swift:95` (`textQuaternary`/`textDisabled`) | Low (latent) | Color contrast | `#6C7583` fails 4.5:1 body-text contrast against every ink/glass surface (3.2–4.4:1 measured). Passes the 3:1 non-text/large-text minimum everywhere. Today's only use (`HomeView.swift:170`, the sign-in-status dot fill) is decorative, so it's compliant in practice — but the token itself is a text-contrast trap. | Doc-comment the token as "non-text/large-text use only, fails AA body contrast," so it isn't reached for next time a label needs a "disabled" tone. |
| `Views/SessionShelf.swift:99-100` | Medium | Keyboard operability / focus trap | `.opacity(shouldShow ? 1 : 0).allowsHitTesting(shouldShow)` hides the collapsed pill after 3s idle, but does not remove it from the keyboard responder chain or mark it `.accessibilityHidden`. A sighted keyboard-only user tabbing through the play screen during idle time can land keyboard focus on an invisible button (no visible focus ring is possible on an opacity-0 view). | When `!shouldShow`, also apply `.focusable(false)` (or wrap the pill in `if shouldShow { pill }` so it's removed from the tree entirely rather than just faded) and `.accessibilityHidden(!shouldShow)`. |
| `Views/SessionShelf.swift:152,168,220-232` | High | Keyboard operability | The 4 dock positions (`Dock.allCases`) are changeable **only** via `.contextMenu`, which macOS/SwiftUI does not expose to Tab order — it needs a right-click, or VoiceOver's rotor "show context menu" gesture, neither of which a keyboard-only sighted user has a discoverable path to. There is no Settings-panel or app-menu alternative (`grep` for `dockRaw`/`Dock.allCases` outside this file returns nothing). | Add a visible, focusable control for dock choice — e.g. a small `Menu("Dock")` button in `shelfHeader` (SwiftUI `Menu` *is* Tab/Return-operable, unlike `contextMenu`), or an app-menu `CommandGroup` alongside the existing "Toggle Session HUD" command. |
| `Views/SessionShelf.swift:176-196` | Low | VoiceOver semantics | Tab buttons are `Button { VStack { Image(systemName:); Text(tab.title) } }` with no explicit `.accessibilityLabel`/`.accessibilityElement(children:)`. SwiftUI merges a Button's children into one element automatically, but the SF Symbol's own implicit AX name (e.g. "game controller") can be concatenated ahead of the title, reading as "game controller, Controller & input" instead of just "Controller & input". | Add `Image(...).accessibilityHidden(true)` and an explicit `.accessibilityLabel(tab.title)` on the button. |
| `Views/SessionShelf.swift` (whole file) / `Media/GamepadCapture.swift:33` | High (scope gap, not a code bug) | Controller navigation reach | `GamepadUINavigator` (server sidebar/library/settings regions, wired in `HomeView.swift`) is only attached while `app.route != .play` (`HomeView.onAppear`/`onDisappear`); `PlayView`/`SessionShelf` mount only when `route == .play` (`QuasarClientApp.swift:234-239`). During an active session every gamepad button — including Menu (`GamepadCapture.swift:33`, explicitly forwarded to the host) — is claimed by wire-forwarding. There is **no gamepad path to the SessionShelf at all**: a controller-only player cannot open the shelf, switch tabs, toggle the mic, or end the session from the pad. Keyboard (⇧⌘H, `QuasarClientApp.swift:212`) *does* reach it. | Out of NCR-16's stated scope to fix here, but should be tracked as its own story: reserve one input (e.g. Menu held ≥0.5s, or the same shoulder-button pattern `GamepadUINavigator` already uses) to summon the shelf locally instead of forwarding it, then drive shelf-tab/button navigation the same way library-grid navigation works today. |
| *(nowhere — this is an absence)* | High | VoiceOver state-change announcements | Zero uses of `AccessibilityNotification.Announcement`/`NSAccessibility.post` anywhere in `Views/` (`grep -rn "AccessibilityNotification\|NSAccessibility.post"` — no matches). `PlayView.stateOverlay` swaps between structurally different views (`QuasarOrbLoader` ↔ `TransientBanner` ↔ `StatusOverlay` ↔ `EmptyView`, `PlayView.swift:156-193`) as the phase/problem changes. A value change on an element VoiceOver's cursor already sits on is announced automatically, but a *new* view appearing while VO focus is elsewhere (e.g. on `SessionShelf`, or nowhere) is not — reconnecting, host-lost, and launch-failure transitions can pass silently for a VoiceOver user who isn't actively exploring the screen at that instant. | Post `AccessibilityNotification.Announcement("<title>: <detail>").post()` at the point each `SessionRungPresentation` case changes to `.transient`/`.blocking`/`.admission`/`.launchFailure` (a good seam: `PlayView.stateOverlay`'s `onChange(of: rung)` — currently there's no such `onChange`, only the `switch` in the view body). |
| `Media/MetalLayerView.swift` (whole file, 118 lines) | Low | VoiceOver semantics | The `NSViewRepresentable` Metal present surface has no accessibility annotation at all — it exposes as an anonymous, unlabeled element in the AX tree that VoiceOver may still stop on while swiping. | Add `accessibilityLabel: "Game stream"` (or hide it: `.accessibilityHidden(true)`, since it's non-interactive pixels and every actionable control lives in the overlays on top of it) to the SwiftUI wrapper in `PlayView.swift:39-45`. |
| `Views/LoginView.swift:165,203,259` | Medium | Dynamic Type / clipping | Password field, submit button, and email field are all hard-`.frame(height: 34/36/34)`. At the largest accessibility text sizes the label/placeholder text can exceed that height and clip inside the field/button — cannot be confirmed by static reading alone (flagged as reasoned, not rendered) but the pattern (fixed height + text content) is the textbook Dynamic-Type-clipping shape. | Replace fixed heights with a `minHeight:` (let the row grow), or verify empirically at accessibility text size 5 in a running build. |
| `Views/LibraryView.swift:241` (`header`) | Medium | Dynamic Type / clipping | Topbar is `.frame(height: 56)` and hosts the "Library" title (`relativeTo: .title2`), the search pill, and icon buttons in one `HStack`. At the largest AX sizes the title alone can exceed 56pt, clipping against the fixed-height row. | Same fix pattern: `minHeight: 56` instead of a hard `height:`, or let the topbar wrap/grow. |
| `Views/LibraryView.swift:734` (`FilterChipButton`, ~line 722) | Low | Dynamic Type / clipping | Filter chips are `.frame(height: 21)` (matches the v3 spec's 21px pill) with uppercase 10pt text and no `lineLimit`/`minHeight` escape valve — will visually clip at large accessibility sizes. | Lowest priority of the three (chips are optional, not blocking any journey), but same `minHeight:` fix applies. |
| `Views/SessionShelf.swift:296-309` (Controller & input tab) | Low | VoiceOver semantics | The connected-controller list (`ForEach(... GamepadCapture.probeControllers() ...)`) renders each `info.kind` as a plain `Text` with no `.accessibilityLabel`; fine as-is (VoiceOver reads the string), but the *section* has no `.accessibilityElement(children: .contain)`/heading the way `LatencyHUD`'s `section(_:)` helper does two files over — inconsistent grouping, not a hard failure. | Wrap in the same `section(_:)`-style grouping `LatencyHUD.swift:156-173` already established, for consistency and so VoiceOver's heading rotor picks it up. |

**What passed with no findings** (verified, not assumed): every `withAnimation`/looping animation
found (`LibraryView.swift:582,765`; `PlayView.swift:138`; `QuasarOrbLoader.swift:114`) is gated
behind `accessibilityReduceMotion` at the call site — reduced motion is fully covered.
`focusEffectDisabled`/`focusable(false)` never appears anywhere, so no view is deliberately
stripping the system focus ring. `⇧⌘H` (`QuasarClientApp.swift:212`, `Command`+`Shift`+`H`) does
force-open the session shelf via `AppState.sessionShelfExpanded`, satisfying the literal
keyboard-reachability ask — though note it doesn't move keyboard *focus* into the shelf afterward,
only visibility (no `@FocusState` is set on the `onChange(of: app.sessionShelfExpanded)` handler
in `SessionShelf.swift:114-123`), so a keyboard user still has to Tab from wherever focus already
was to reach its buttons.

---

## Per-journey coverage matrix

| Journey | Keyboard | VoiceOver semantics | Focus ring | Dynamic Type | Reduced motion | Controller |
|---|---|---|---|---|---|---|
| Server (sidebar, add/configure) | ✅ native List/Form/Button | ✅ labels/hints throughout `HomeView.swift` | ✅ (native controls) | ✅ (Form uses system styles) | n/a (no animation) | ✅ `GamepadUINavigator` sidebar region |
| Auth (Login) | ✅ `@FocusState`, Tab order sensible | ✅ labels on every field/button | ✅ (custom ring drawn, `LoginView.swift:~inside fieldBackground`) | ⚠️ fixed-height fields (see finding) + global Typography fallback bug | n/a | n/a (no gamepad on login form) |
| Library | ✅ roving `@FocusState` + `.focusable()` on tiles | ✅ tiles/chips/toolbar labelled; loading/failure states announced via `accessibilityElement`/`.updatesFrequently` | ✅ | ⚠️ topbar/chip fixed heights + global Typography fallback bug | ✅ skeleton shimmer & live-dot pulse both gated | ✅ `GamepadUINavigator` content region |
| App details | ✅ native `Button`s | ✅ tier rows carry label/value/hint | ✅ | ✅ (no fixed heights found) | n/a | ⚠️ reachable only via the library's roving focus to open the sheet; once open, no gamepad wiring for tier selection (out of NCR-16 scope, same class of gap as the shelf) |
| Profiles (tier picker) | ✅ (inside App details) | ✅ eligibility/reasons read as value | ✅ | ✅ | n/a | ⚠️ same as above |
| Launch (loader/aperture) | n/a (no controls except Cancel) | ✅ combined label/value on the loader; Cancel button hinted | ✅ | ✅ | ✅ aperture gated | n/a |
| Session (HUD shelf, overlays) | ✅ pill/shelf buttons are native `Button`s; ⇧⌘H opens it | ⚠️ **no state-change announcements** for phase/reconnecting/problem transitions (finding above); tab buttons have redundant icon labels | ✅ except the invisible-but-focusable idle pill (finding above) | ✅ (no fixed-height clipping found in the shelf itself) | ✅ pill/shelf morph gated | ❌ **no gamepad path into the shelf at all** (finding above) — biggest gap in the whole audit |
| Settings | ✅ native Form controls | ✅ hints present | ✅ | ✅ | n/a | ✅ `GamepadUINavigator` relinquish/reclaim handshake with HomeView |
| Diagnostics / Audio | ✅ native Picker/Toggle | ✅ hints on device pickers | ✅ | ✅ | n/a | not explicitly wired, but it's a native `Form` inside the Settings sheet, so it inherits Settings' region |
| Update (About / compatibility warning) | ✅ | ✅ combined label on version block | ✅ | ✅ | n/a | n/a |

---

## Prioritised fix list (hours, single engineer, includes a smoke check but not full QA)

1. **Typography Dynamic-Type fallback scaling bug** (Critical) — 2–3h. One function change
   (`Font.system(size:)` → `.custom(".AppleSystemUIFont", size:relativeTo:)` fallback) plus a
   quick manual check at a large text size once fonts are still absent.
2. **SessionShelf gamepad reachability** (High, but explicitly scoped as its own follow-up story
   above) — 6–10h: needs a summon gesture, tab/button navigation wiring reusing
   `GamepadRovingFocus`, and interaction with the in-session wire-forwarding path so summoning the
   shelf doesn't also send a button press to the host game.
3. **SessionShelf dock-position keyboard path** (High) — 1–2h: swap `contextMenu` for a `Menu`
   button, or add an app-menu `CommandGroup`.
4. **VoiceOver announcements for phase/problem/reconnecting transitions** (High) — 3–4h: one
   `onChange(of: rung)` in `PlayView` posting `AccessibilityNotification.Announcement`, careful
   wording per rung case.
5. **Invisible-but-focusable idle pill** (Medium) — 1h: `.focusable(false)` /
   `.accessibilityHidden` when `!shouldShow`.
6. **Fixed-height clipping (Login fields/button, Library topbar)** (Medium) — 2h: swap `height:`
   for `minHeight:` at the three/one call sites, verify in a running build at AX5.
7. **Filter-chip fixed height, controller-list grouping, tab-button redundant labels, `MetalLayerView`
   label** (Low, batchable) — 2h total.
8. **Doc-comment the two contrast-trap tokens** (`Accent.base`, `textQuaternary`) (Low) — 15min.

**Total: ~18–24h** to close every finding above; items 1, 3, 4, 5 are the ones worth doing before
NCR-16 is called done — they're each small and each independently user-visible. Item 2 is a real
scope decision (a new gamepad-summon UX), not a quick patch, and should probably ride as its own
ticket rather than block this PR.

## Automated-check feasibility (no XCTest target exists)

- **Feasible today, cheap**: extend the existing `#if DEBUG` `assert()`-based self-test pattern
  (`Models/LibraryDebugChecks.swift`) with a `TypographyDebugChecks` that constructs every
  `Font.quasar*` call and asserts it isn't the non-scaling fixed-size variant — can't literally
  introspect a `Font`'s internal scaling behavior from Swift, but *can* assert
  `displayAvailable`/`monoAvailable`/`brandAvailable` are all `true` in CI once fonts are actually
  bundled (turning "did we forget to ship the fonts" into a loud, immediate failure instead of a
  silent Dynamic-Type regression) — that's a real, buildable regression guard, if a narrower one
  than the underlying bug.
- **Feasible today, cheap**: a static walk of every `.font(` call site in `Views/` asserting none
  use the literal string `.system(size:` without `relativeTo:` on a `Text`/label (a lint-style
  self-test or a small Python/shell script in `scripts/`, not a Swift unit test) — would have
  caught the fixed-height-clipping-risk views, though it can't tell "decorative icon" from "label
  that should scale" without a manual allowlist.
- **Feasible today, cheap**: the contrast-ratio math this audit did by hand (see the `contrast.py`
  script written alongside this report) could become a committed self-test — pure functions, no
  rendering needed, asserts every `TextTone`/`State` `.text` color against every `Ink`/`Glass`
  surface it's actually used on (a small manual "usage map" would need to be committed alongside
  the color tokens; the two-file drift risk is the same one comment-provenance already manages).
- **NOT feasible without XCTest/XCUITest**: `accessibilityAudit()` (Apple's automated
  a11y-audit API, contrast/hit-target/label checks against a *rendered* view hierarchy) requires
  an `XCUIApplication` and a real window — there's no `testTarget` in `Package.swift` and no
  `.xcodeproj`, only a hand-assembled SwiftPM executable. Getting it would mean either adding a
  `.testTarget` (blocked today by the binary-`.xcframework` dependency, per
  `LibraryDebugChecks.swift`'s own doc comment) or moving to Xcode-project-based builds — a real
  restructuring, not a quick add.
- **NOT feasible statically**: actual on-screen clipping at the largest accessibility text sizes,
  whether VoiceOver's rotor genuinely reads elements in a sensible order, and whether the system
  focus ring is visually present on every custom `.buttonStyle(.plain)` control — all three need a
  running build and a human (or `accessibilityAudit()`) to look at it. This audit reasoned about
  them from the code shape, not from a render.
