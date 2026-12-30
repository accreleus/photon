# Version numbers

A Photon version is **`YEAR.MONTH.PATCH`**, with a label while Photon is not solid yet: `2027.1.0-alpha`. Releases up to
`0.6.0-alpha.3` used the old form.

- **Year and month** are those of the tag. The month has no leading zero; cargo refuses `2027.01.0`.
- **Every release takes the next free patch number of its month**, whether it is a fix or not. A fix to `2027.1.0-alpha`
  that is tagged in January is `2027.1.1-alpha`; tagged in February it is the next free number of `2027.2`.
- **The label has no counter**: `-alpha`, later `-beta`, then none. A server never sees the label, so two releases that
  differ only there would look the same to it.
- **No number is used twice**, and a label is not dropped on the same number: `2027.1.0` never follows `2027.1.0-alpha`.
  A release that turns out wrong as a draft gives up its number. A run that only failed can run again for the same tag.
- **The number only goes up.** The app reports `YEAR.MONTH.PATCH` to the server (`CLIENT_VERSION` in
  [`core/src/lib.rs`](../core/src/lib.rs)), and an operator's `QUASAR_MIN_CLIENT_VERSION` is compared with it. Photon cannot
  go back to a small number.
- **Which Quasar a release needs** is said in its notes (`QUASAR_NEEDED` in
  [`alpha-release.yml`](../.github/workflows/alpha-release.yml)), not by the number.

Tests in `core/src/lib.rs` hold the form, and that a version is above every release in the Flatpak's metadata.

`alpha-release.yml` starts on `-alpha` tags only. It needs a second pattern before the first `-beta`.

## Setting a version

1. `version` in `core/Cargo.toml` and `shells/photon/Cargo.toml`, the same in both.
2. The entries `photon` and `quasar-client-core` in `Cargo.lock`, `shells/photon/Cargo.lock` and
   `shells/photon-web/Cargo.lock`.
3. A `<release>` in `packaging/flatpak/com.accreleus.Photon.metainfo.xml`, as the first one, with the day of the tag. Each
   release stays in this list, also one that is for macOS only.
4. `QUASAR_NEEDED` in `alpha-release.yml`.

## A release that only fixes something

It is made from a branch at the tag of the release that it fixes, and has only the fix.

That branch does not know what was published after its tag. Copy the `<release>` entries of everything newer into its
metadata first and look at the tags, so that the fix gets a free number. Afterwards carry the fix's own entry back to the
integration branch.

- **When no bundled library changes**, there is no rehearsal: the draft is the rehearsal, because nothing is public until
  the draft is published. A bad draft gives up its number.
- **When a bundled library changes**, it goes the whole way of a release, with the rehearsal.
- **Always:** a second reader, all tests and both end-to-end plans, a comparison of the draft with the release before it,
  and one start of the draft's own app.
