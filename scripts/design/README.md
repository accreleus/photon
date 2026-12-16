# Design tokens (ACC-51 / P06-023)

Native code takes its colours, spacing, radii and type scale from tokens generated out of the Quasar
web client's `web/src/styles/tokens.css`. Nothing native parses that CSS or hand-copies a value.

| File | Role |
| --- | --- |
| `design/quasar-web.pin` | the Quasar commit (`sha=`) and file (`source=`) to read |
| `scripts/design/gen-tokens` | generator and drift check |
| `design/tokens.json` | generated: every token, aliases resolved, for the dark and light theme |

## Commands

```sh
export QUASAR_SOURCE_ROOT=/path/to/quasar        # a checkout that has the pinned commit
scripts/design/gen-tokens                        # regenerate the generated file
scripts/design/gen-tokens --check                # fail if they are stale (exit 78: no Quasar checkout found)
scripts/check/check-design-tokens.sh             # tests + drift check + literal lint (what CI runs)
python3 -B -m unittest scripts/design/test_gen_tokens.py
python3 scripts/design/browser_parity.py         # every colour token vs headless Chrome, prints the max delta
```

The source is read with `git show <sha>:<path>`, never from a working tree. To take a newer Quasar
design: change `sha=`, run `gen-tokens`, review and commit the diff (the pin file and the generated
file together).

## What the generator does

* Parses `:root` (the dark theme, as on the web), `[data-theme="light"]`, `[data-density="dense"]`,
  `[data-rail="collapsed"]` and the 720px narrow-viewport block. It rejects any other selector or
  at-rule, so a new kind of block in Quasar fails the run rather than being skipped.
* Resolves every `var()` per theme. An unresolved or cyclic reference is an error; the test suite
  covers both and checks that every `var()` in the pinned file resolves in both themes.
* Converts oklch to sRGB using `scripts/dev/oklch-to-srgb.py` (imported, gamut-clipped) and to
  Display P3 through the same OKLab step.
* Override precedence: `Dense` and `Narrow` both set `pagePad` (24 vs 16). Narrow wins: it comes
  later in the source and applies to dense and comfortable alike, so on a viewport under 720px use
  `Narrow.pagePad` regardless of density.

## Drift check

`gen-tokens --check` does two things. It always requires the committed
`tokens.json` to record the pinned SHA, so it needs no Quasar checkout.
When a checkout with the pinned commit is available it also regenerates everything from the source
and diffs. If no Quasar checkout is found it exits 78, a code Python never uses for its own errors, and
`check-design-tokens.sh` prints SKIPPED, the convention `check-wire-fixtures.sh` uses; any other
non-zero code fails. A checkout that exists but lacks the pinned commit is an error (`git fetch`),
not a skip. CI has no access to the Quasar repository, so there only
the first half runs.
