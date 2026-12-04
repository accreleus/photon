# Design tokens (ACC-51 / P06-023)

Native code takes its colours, spacing, radii and type scale from tokens generated out of the Quasar
web client's `web/src/styles/tokens.css`. Nothing native parses that CSS or hand-copies a value.

| File | Role |
| --- | --- |
| `design/quasar-web.pin` | the Quasar commit (`sha=`) and file (`source=`) to read |
| `scripts/design/gen-tokens` | generator and drift check |
| `design/tokens.json` | generated: every token, aliases resolved, for the dark and light theme |
| `shells/apple-shared/Sources/QuasarPlayerKit/Theme/PhotonTokens.swift` | generated: `PhotonTokens` for macOS, iOS and tvOS (part of the `QuasarPlayerKit` target, no manifest change) |
| `shells/linux/src/photon-tokens.css` | generated: GTK4/libadwaita `@define-color` and `--photon-*` properties |

## Commands

```sh
export QUASAR_SOURCE_ROOT=/path/to/quasar        # a checkout that has the pinned commit
scripts/design/gen-tokens                        # regenerate all three files
scripts/design/gen-tokens --check                # fail if they are stale (exit 78: no Quasar checkout found)
scripts/check/check-design-tokens.sh             # tests + drift check + literal lint (what CI runs)
python3 -B -m unittest scripts/design/test_gen_tokens.py
python3 scripts/design/browser_parity.py         # every colour token vs headless Chrome, prints the max delta
```

The source is read with `git show <sha>:<path>`, never from a working tree. To take a newer Quasar
design: change `sha=`, run `gen-tokens`, review and commit the diff (the pin file and the three
generated files together).

## What the generator does

* Parses `:root` (the dark theme, as on the web), `[data-theme="light"]`, `[data-density="dense"]`,
  `[data-rail="collapsed"]` and the 720px narrow-viewport block. It rejects any other selector or
  at-rule, so a new kind of block in Quasar fails the run rather than being skipped.
* Resolves every `var()` per theme. An unresolved or cyclic reference is an error; the test suite
  covers both and checks that every `var()` in the pinned file resolves in both themes.
* Converts oklch to sRGB using `scripts/dev/oklch-to-srgb.py` (imported, gamut-clipped) and to
  Display P3 through the same OKLab step. Swift gets both (`PhotonColorValue.color` is P3,
  `srgbColor` the fallback); GTK gets sRGB only.
* Override precedence: `Dense` and `Narrow` both set `pagePad` (24 vs 16). Narrow wins: it comes
  later in the source and applies to dense and comfortable alike, so on a viewport under 720px use
  `Narrow.pagePad` regardless of density.
* GTK versions: the generated CSS uses CSS custom properties and `@media (prefers-color-scheme)`.
  Believed (not verified against GTK docs or NEWS; no offline copy was available) to need GTK 4.16
  and a later release (possibly ~4.20) respectively. Only the `@define-color` sets are guaranteed
  to work, so treat them as the stable interface.
* Swift API: `PhotonTokens.Colors.accent.color(for: scheme)`, `.Spacing.s4`, `.Radius.panel`,
  `.FontSize.base`, `.FontFamily.ui`, `.Layout.rowH`, `.Elevation.md`, `.Gradients.brandGrad`, plus
  `Dense`, `RailCollapsed` and `Narrow` override sets. Lengths are CSS px (rem x 16), which map to
  points one to one.

## Drift check

`gen-tokens --check` does two things. It always re-renders the Swift and CSS from the committed
`tokens.json` and requires `tokens.json` to record the pinned SHA, so it needs no Quasar checkout.
When a checkout with the pinned commit is available it also regenerates everything from the source
and diffs. If no Quasar checkout is found it exits 78, a code Python never uses for its own errors, and
`check-design-tokens.sh` prints SKIPPED, the convention `check-wire-fixtures.sh` uses; any other
non-zero code fails. A checkout that exists but lacks the pinned commit is an error (`git fetch`),
not a skip. CI has no access to the Quasar repository, so there only
the first half runs.

## Literal lint

`scripts/check/check-design-literals.py` scans `shells/macos/Sources/QuasarClient/Views/**/*.swift`
(comments excluded) for colour literals (`Color(hex:)`, `Color(red:...)`, `NSColor(`, `"#RRGGBB"`) and
font-size literals (`.system(size:)`, `.custom(..., size:)`).

Existing offenders are recorded in `scripts/check/design-literals-baseline.json` as a count per file
and rule. A file may not exceed its count, and a file not listed may have none. The counts only
ratchet down: when you migrate a view to `PhotonTokens`, run
`scripts/check/check-design-literals.py --update-baseline` and commit the smaller baseline. Never
raise a number to get a change through. A count ratchet cannot see a swap: removing one literal
and adding another of the same rule in the same file passes, so review such diffs by eye. This PR
does not migrate any view. `NSColor(named:)`/`UIColor(named:)` asset lookups are not counted.

## Browser parity

`browser_parity.py` loads the pinned `tokens.css` in headless Chrome/Chromium (local `file://` page),
reads each colour back with `getComputedStyle`, paints it over white on a canvas and compares the
pixel with the token's sRGB composited the same way. The test suite runs it when a browser is found
(`$CHROME`, `/Applications/Google Chrome.app`, or `chromium`/`google-chrome` on `PATH`) and skips it
otherwise. On the machine that produced this PR it covered all 120 (theme, colour token) pairs with
a maximum difference of 1/255, which is the rounding of translucent tokens.
