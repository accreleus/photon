# Release checklist

What has to be true before a release goes out, and what to do when a check stops one.

## Desktop builds: does the binary contain gpui-mobile code?

One file in the vendored `gpui-ui-kit`, `src/mobile/momentum.rs`, derives from gpui-mobile
(`THIRD_PARTY.md`). Only the kit's swipe panel uses it. **No Flatpak and no macOS app is published before
this check has passed on that build's own binary, with that build's own notices:**

```sh
scripts/release/check_desktop_notice.py <binary with symbols> <THIRD-PARTY-NOTICES.txt>
```

`alpha-release.yml` runs it in both jobs and `package-macos.sh` (`release.yml`) before it signs, so before
anything is uploaded. A build published in another way needs it by hand. flatpak-builder takes the symbols out of the program it packs, so for a Flatpak the
binary is `files/lib/debug/bin/photon.debug` in the build directory.

| Result | What to do |
|---|---|
| Passes | Nothing. The notices name gpui-mobile, or the symbols show no sign of its code. |
| "has code derived from gpui-mobile" | Add the notice (below), build again. |
| "cannot tell" | Find the binary that still has its symbols, or add the notice and build again. |

**To add the notice:**

1. In `packaging/licenses/embedded-notices.tsv`, change the kind of the gpui-mobile row from
   `embedded-web` to `embedded`.
2. In `scripts/release/embedded_notices.py`, move its line from `WEB_LINES` to `EMBEDDED_LINES`.
3. In `scripts/release/test_embedded_notices.py`, remove `test_a_web_row_is_for_play_only`.
4. In `THIRD_PARTY.md`, say that the desktop notices carry it too.

The macOS app and the Flatpak share one generated list. When only one of the two builds needs the notice,
both carry it.
