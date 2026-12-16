# gpui_web, vendored for the browser build

Source: `pierreaubert/sotf-3rdparties` at `233ef4e2dccd42e50ed1d5d63c729cbfe8506722` (`233ef4e`,
the commit `shells/photon-web/Cargo.lock` pins for `gpui`), `gpui/crates/gpui_web`. Used only by
`shells/photon-web` (its own workspace), through `[patch]`; the native shell never compiles it.

`VENDORED.md` in this directory is the upstream fork's (`sotf-3rdparties`) own vendoring history
against Zed (`v1.25.2`), copied in with the snapshot (with a provenance header prepended); this
file records Photon's delta against `sotf-3rdparties@233ef4e2dccd42e50ed1d5d63c729cbfe8506722`.
Verified by diff against that commit: every source and config file outside W1–W5 below is
byte-identical to upstream `gpui/crates/gpui_web`.

Local changes (search for `PHOTON`):

| # | File | Change | Why |
|---|---|---|---|
| W1 | `src/events.rs`, `src/window.rs` | The `active_pointer` filters in `pointerup`/`pointermove` and the field are removed (byte-identical to Zed v1.25.2's `events.rs`) | `pointerdown` never set `active_pointer`, so every mouse-up was dropped and no click completed |
| W2 | `src/window.rs` | `set_background_appearance` switches the renderer's transparency; `background_appearance` reports it | It was a no-op, so the canvas was always opaque and the session's `<video>` under it could not show through |
| W3 | `src/platform.rs`, `Cargo.toml` | `gpui:graphics-ready` (detail: the backend) and `gpui:graphics-unavailable` (detail: the error) `CustomEvent`s on `document` | The page falls back to the classic web app when graphics cannot start; before, the only sign was a `<p>` appended to the body |
| W4 | `Cargo.toml` | Workspace-inherited keys spelled out (`gpui`, `scheduler`, `gpui_wgpu`, `http_client` from the fork's git URL, no `rev`); the package metadata keys (description, repository, readme, keywords, categories) and `[dev-dependencies.gpui]` removed; a two-line header comment added | A vendored crate has no fork workspace to inherit from; no `rev` keeps one `gpui` source |
| W5 | `src/platform.rs` | Once graphics start, a half-second watch of the context's `device_lost()`; the first time it is set, a `gpui:device-lost` `CustomEvent` on `document` | A lost device was only logged: the renderer's `recover` needs a blocking adapter request a browser cannot make, so the canvas froze with no sign to the page |

Drop each once the fork carries it; W1 is in Zed upstream already. Moving `gpui` means
re-vendoring at the new commit and re-applying what is still needed.
