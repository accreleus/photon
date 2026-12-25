# gpui_web, vendored for the browser build

Source: `pierreaubert/sotf-3rdparties` at `233ef4e2dccd42e50ed1d5d63c729cbfe8506722` (`233ef4e`,
the commit `shells/photon-web/Cargo.lock` pins for `gpui`), `gpui/crates/gpui_web`. Used only by
`shells/photon-web` (its own workspace), through `[patch]`; the native shell never compiles it.

`VENDORED.md` in this directory is the upstream fork's (`sotf-3rdparties`) own vendoring history
against Zed (`v1.25.2`), copied in with the snapshot (with a provenance header prepended); this
file records Photon's delta against `sotf-3rdparties@233ef4e2dccd42e50ed1d5d63c729cbfe8506722`.
Verified by diff against that commit: every source and config file outside W1–W6 below is
byte-identical to upstream `gpui/crates/gpui_web`.

Local changes (search for `PHOTON`):

| # | File | Change | Why |
|---|---|---|---|
| W1 | `src/events.rs`, `src/window.rs` | The `active_pointer` filters in `pointerup`/`pointermove` and the field are removed (byte-identical to Zed v1.25.2's `events.rs`) | `pointerdown` never set `active_pointer`, so every mouse-up was dropped and no click completed |
| W2 | `src/window.rs` | `set_background_appearance` switches the renderer's transparency; `background_appearance` reports it | It was a no-op, so the canvas was always opaque and the session's `<video>` under it could not show through |
| W3 | `src/platform.rs`, `Cargo.toml` | `gpui:graphics-ready` (detail: the backend) and `gpui:graphics-unavailable` (detail: the error) `CustomEvent`s on `document` | The page falls back to the classic web app when graphics cannot start; before, the only sign was a `<p>` appended to the body |
| W4 | `Cargo.toml` | Workspace-inherited keys spelled out (`gpui`, `scheduler`, `gpui_wgpu`, `http_client` from the fork's git URL, no `rev`); the package metadata keys (description, repository, readme, keywords, categories) and `[dev-dependencies.gpui]` removed; a two-line header comment added | A vendored crate has no fork workspace to inherit from; no `rev` keeps one `gpui` source |
| W5 | `src/platform.rs` | Once graphics start, a half-second watch of the context's `device_lost()`; the first time it is set, a `gpui:device-lost` `CustomEvent` on `document` | A lost device was only logged: the renderer's `recover` needs a blocking adapter request a browser cannot make, so the canvas froze with no sign to the page |
| W6 | `src/composition.rs` (new), `src/events.rs`, `src/window.rs`, `src/ime_mirror.rs`, `src/gpui_web.rs` | A composition stays with the text input that had focus when it began (the installed input handler's `focus_id`, noted at `compositionstart`). When another text input takes focus, when none has it, or when the text input ends its edit while it keeps focus (the text of the last update is no longer marked in it; looked at after every frame and before every update), the composition is dropped: the hidden element and its mirror are emptied, the element gives up focus and takes it again so that the browser stops composing, and further `compositionupdate`, `compositionend` and composition-typed `beforeinput`/`input` events are ignored until the next `compositionstart`. A sync is scheduled whenever the focused text input changes and after every frame for the one that has focus, which puts the element in step with it, also when its owner replaced its text where it stands. Keys the browser gives to a composition are not dispatched to the app (issue #321), so Enter that takes a candidate submits nothing: a key with the code 229 always, and any other key while the browser composes (`isComposing`) except Tab and shortcuts (Ctrl or Cmd without Alt), which stay the app's; Tab then moves the focus, which drops the composition. A composition inside one text input is as before | The browser composes in one hidden element for every text input and reports the composed text whole with each update, with no `compositionend` when the app's focus moves. The rules are plain `std` in `composition.rs`, tested on the host by `scripts/check/check-photon-web.sh` |

Drop each once the fork carries it; W1 is in Zed upstream already. Moving `gpui` means
re-vendoring at the new commit and re-applying what is still needed.
