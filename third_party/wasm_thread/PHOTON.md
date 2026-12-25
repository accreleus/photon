# wasm_thread, vendored for the browser build

Source: crates.io `wasm_thread` 0.3.3 (`chemicstry/wasm_thread`), Apache-2.0 OR MIT. Used only by
`shells/photon-web` through `[patch.crates-io]` (core's `web-threads` feature: `core::thread`).
Examples, tests and CI files are left out.

Local changes (search for `PHOTON`), all so threads start under the `/play` document's
Content-Security-Policy, which has `'wasm-unsafe-eval'` but not `'unsafe-eval'`, and
`worker-src 'self'` (no `blob:` workers):

| # | File | Change |
|---|---|---|
| T1 | `src/wasm32/mod.rs`, `src/wasm32/utils.rs` | `js_sys::global()` instead of `js_sys::eval("self")` (three places) |
| T2 | `src/wasm32/mod.rs` | The module-workers polyfill is not `eval`'d: every browser the player targets has module workers |
| T3 | `src/wasm32/mod.rs` | `worker_script_url.unwrap_or_else(…)`: with `unwrap_or` the default script (an `eval` and a `blob:` URL) was built even when a URL was given |

The browser build gives every thread a real same-origin worker script
(`/play/assets/worker-<hash>.js`, `Builder::worker_script_url` through `Builder::set_default`),
so the `blob:` path is never taken. T1 and T3 are worth sending upstream.

`LICENSE-MIT` has no copyright line, in the published crate and upstream alike. The one record of the
author is the `authors` line of upstream's `Cargo.toml`, so it is carried here and must stay; the
notices shipped with `/play` name the author from it (`packaging/licenses/no-upstream-copyright.tsv`).
