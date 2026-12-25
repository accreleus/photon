# gpui_wgpu, vendored for the browser build

Source: `pierreaubert/sotf-3rdparties` at `233ef4e2dccd42e50ed1d5d63c729cbfe8506722` (`233ef4e`,
the commit `shells/photon-web/Cargo.lock` pins for `gpui`), `gpui/crates/gpui_wgpu`. Used only by
`shells/photon-web` through `[patch]`; the native Linux build still uses the fork's own copy.

`VENDORING.md` and `PATCHES.md` in this directory are the upstream fork's (`sotf-3rdparties`) own
records against Zed (`v1.9.0`, with later `v1.25.2` ports in `PATCHES.md`), copied in with the
snapshot (with provenance headers prepended); this file records Photon's delta against
`sotf-3rdparties@233ef4e2dccd42e50ed1d5d63c729cbfe8506722`. Verified by diff against that commit:
every source and config file outside G1–G3 and `LICENSE-APACHE` below is byte-identical to
upstream `gpui/crates/gpui_wgpu`.

Local changes:

| # | File | Change | Why |
|---|---|---|---|
| G1 | `src/shaders.wgsl` (`PHOTON`) | The shadow section is Zed v1.25.2's: the 112-byte `Shadow` struct (`element_bounds`, `element_corner_radii`, `inset`, `pad`), inset shadows, and a blur-0 path | `gpui::scene::Shadow` grew to 112 bytes but the WGSL struct stopped at `color` (72 bytes): every shadow after the first in a batch read garbage (solid cyan blocks). This hits every `gpui_wgpu` target, Linux too |
| G2 | `src/wgpu_renderer.rs` (`PHOTON`) | On wasm, a transparent surface asks for `PreMultiplied` alpha | wgpu's WebGPU backend reports only `Opaque` in the capabilities though every WebGPU canvas accepts premultiplied |
| G3 | `Cargo.toml` | Workspace-inherited keys spelled out; the fork's path dependencies (`cosmic-text`, `wgpu`, `font-kit`) turned into git dependencies; `image`'s features spelled out | No fork workspace to inherit from |
| — | `LICENSE-APACHE` | Full Apache-2.0 text copied from the fork's `gpui/crates/gpui_web/LICENSE-APACHE` | In `sotf-3rdparties@233ef4e`, `gpui/crates/gpui_wgpu/LICENSE-APACHE` is a broken symlink (`../gpui/LICENSE-APACHE`); a vendored crate needs the actual licence text |

G1 should also reach the fork for Linux. Drop each once the fork carries it.
