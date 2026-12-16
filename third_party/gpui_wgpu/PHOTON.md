# gpui_wgpu, vendored for the browser build

Source: `pierreaubert/sotf-3rdparties` at `233ef4e`, `gpui/crates/gpui_wgpu`. Used only by
`shells/photon-web` through `[patch]`; the native Linux build still uses the fork's own copy.

Local changes:

| # | File | Change | Why |
|---|---|---|---|
| G1 | `src/shaders.wgsl` | The shadow section is Zed v1.25.2's: the 112-byte `Shadow` struct (`element_bounds`, `element_corner_radii`, `inset`, `pad`), inset shadows, and a blur-0 path | `gpui::scene::Shadow` grew to 112 bytes but the WGSL struct stopped at `color` (72 bytes): every shadow after the first in a batch read garbage (solid cyan blocks). This hits every `gpui_wgpu` target, Linux too |
| G2 | `src/wgpu_renderer.rs` (`PHOTON`) | On wasm, a transparent surface asks for `PreMultiplied` alpha | wgpu's WebGPU backend reports only `Opaque` in the capabilities though every WebGPU canvas accepts premultiplied |
| G3 | `Cargo.toml` | Workspace-inherited keys spelled out | No fork workspace to inherit from |

G1 should also reach the fork for Linux. Drop each once the fork carries it.
