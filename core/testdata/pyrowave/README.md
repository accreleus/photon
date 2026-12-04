# PyroWave golden fixtures

Copied unchanged from the Quasar repository's `testdata/pyrowave/` (quasar #1053, MIT; see
`THIRD_PARTY.md`). The pictures are synthetic: drawn by Quasar's fixture generator with integer
maths, no third-party image content. `manifest.json` records each file's size, hash, SOF fields
and the reference decode's PSNR against its source.

Used by `core/src/pyrowave` (layout and upload tests) and `core/src/pyrowave/metal.rs` (the
golden bars and the bench). The bars are in `docs/spec/photon-pyrowave-webtransport.md` §6:
against the `.ref.yuv`, PSNR >= 45 dB and max error <= 1 on every plane; against the `.src.yuv`,
no more than 0.5 dB under the reference decode's own PSNR (capped at 60 dB).

Refresh only together with Quasar's upstream pin bump (`protocol/codec-pyrowave.md`).
