# photon-web: the player in a browser (/play)

Photon's GPUI model and screens, compiled to `wasm32-unknown-unknown` and drawn by
`gpui_web` (WebGPU, WebGL2 fallback) from Photon's fork of gpui (below). Quasar's control plane serves it at `/play` beside the React
web app on the same origin (accreleus/quasar#1766). Issue #23 is the first stage; measurements and
decisions are in [`docs/web/README.md`](../../docs/web/README.md).

## Build and serve

```sh
rustup target add wasm32-unknown-unknown --toolchain 1.100.0
rustup component add rust-src llvm-tools --toolchain 1.100.0
scripts/web/build-play.sh              # release → target/play-web/{play.html,play/assets/…}
scripts/web/build-play.sh --fixtures   # plus /play?fixture=NAME, for checks and measurements
```

Also needs `wasm-bindgen-cli` at the lock's `wasm-bindgen` version, binaryen's `wasm-opt`, `brotli`
(CLI or Python's `brotli` module), `node`, and `cargo-about` (`cargo install cargo-about --locked
--features cli`). The script checks for each and says what is missing, writes
`play/THIRD-PARTY-NOTICES.txt` and the four font OFL texts beside `play/assets/`, and enforces a
2.5 MiB (2,621,440 bytes) brotli budget on the `.wasm` module.

The host must serve `play.html` for `/play` and for **every** `/play/*` path that is not a file under
`/play/assets/` (`/play/library`, `/play/game/<id>`, …): the address is the route on screen, so a
reload or a link asks the server for it. A host that answers 404 there breaks both, so
check the Quasar version it is deployed to; `serve-play.py` does it locally.

Deploy: copy `target/play-web/`'s contents (or extract `photon-play-<version>.tar.gz` from
`.github/workflows/play-web.yml`) into the server's web root, beside the React app's
`index.html`. Locally:

```sh
shells/photon/target/debug/fake-quasar --port 8443 --token dev-token   # cargo build -p fake-quasar in shells/photon
scripts/web/serve-play.py --api https://127.0.0.1:8443 --token dev-token
# http://127.0.0.1:8090/login → "Sign in (dev token)" → /play
```

Against a real server: `scripts/web/serve-play.py --api https://SERVER --api-cafile server.pem
--token TOKEN`. `serve-play.py` rewrites `signaling.url` in proxied `/v1` responses through its
local relay with the server's own origin, for a server whose signaling refuses other origins (the
real deployment serves `/play` itself, so none of this applies there).

`serve-play.py` sends the real server's `/play` headers (the CSP, COOP/COEP/CORP, cache control,
precompressed siblings) and proxies `/v1` and `/health`; `/login` and `/app` are stand-ins.

## How it fits together

| Piece | Where |
|---|---|
| The document, no inline script | `web/play.html` |
| Renderer probe, sticky classic flag, `/play` ↔ `/app`, sign-in redirects | `web/bootstrap.js`, `web/routes.js` (`node --test web/routes.test.mjs`) |
| Start-up checks; keys held since before the page opened (`dropHeldKeys`) | `web/startup.js` (`node --test web/startup.test.mjs`) |
| A thread's worker script (a real file: the CSP allows no `blob:` worker) | `web/worker.js` |
| Start-up, panic → classic view | `src/lib.rs`, `src/page.rs` |
| The web app's token → in-memory storage, signed in | `src/seed.rs` |
| Core's `HttpTransport` over synchronous XHR on the player's worker | `src/transport.rs` |
| The app model and photon's screens | `src/live.rs` |
| The strip under the screens for the classic link (none in a session) | `src/foot.rs`, `web/play.html` |
| The media engine: core's `MediaCandidate` proxied to the page's WebRTC | `src/media.rs`, `web/media.js` |
| The picture's placement (`VideoSurface`) | `src/video.rs` |
| Game input through core's router, pointer lock | `src/input.rs`, `web/media.js` |
| Fixed screen states (`--fixtures`) | `src/fixture.rs` |

The module never leaves the document: it writes its own history entries (`src/page.rs`
`write_entry`, from `photon::model::address`, so the address is the route on screen) and emits
`photon:ready`, `photon:fail`, `photon:moved` and `photon:signed-out` on `document`, and `gpui_web` emits `gpui:graphics-ready` / `gpui:graphics-unavailable`; the
bootstrap decides.

Threads: core's player (and the artwork decoders) run on Web Workers over shared memory, through
`core::thread` and the vendored `wasm_thread` (`third_party/wasm_thread/PHOTON.md`). The UI runs on
the page's thread (gpui_web's `multithreaded` is off). The page's thread must never block: a
contended lock there would trap, so nothing on it waits on the player.

## The gpui fork

`Cargo.toml` pins one revision of `accreleus/sotf-3rdparties`, branch `photon`, for gpui and its web
crates. [ADR-0009](../../docs/adr/0009-gpui-fork.md) has the reasons and what a reviewer of a new pin
checks. To change something there:

1. One commit on a branch of the fork that starts at `photon`: the change with a `PHOTON` mark, and
   its row in the crate's `PHOTON.md`.
2. To build Photon with it before it is pushed, let git take the fork from your clone, and give cargo
   a home of its own, so that the unpushed commit stays out of the usual one:

   ```sh
   export CARGO_HOME=<an empty folder> CARGO_NET_GIT_FETCH_WITH_CLI=true GIT_CONFIG_COUNT=1
   export GIT_CONFIG_KEY_0="url.file://<your clone>.insteadOf"
   export GIT_CONFIG_VALUE_0=https://github.com/accreleus/sotf-3rdparties
   ```

3. Here, the new revision in the three `[patch]` lines, in `Cargo.lock` and in the `commit` row of
   `packaging/licenses/embedded-notices.tsv`. In the lock only `source` lines may change: cargo can
   pick other versions of unrelated crates when it writes the file, so look at the difference.

## Gates

`scripts/check/check-photon-web.sh` (fmt, clippy for wasm, the bootstrap's tests) and
`scripts/check/check-core-wasm.sh`. Before a merge that touches this shell, the UI kit or the gpui revision, also
run `scripts/web/check-play-drawing.mjs` by hand on a Mac: it compares what `/play` draws with committed
pictures ([`docs/web/README.md`](../../docs/web/README.md)). `scripts/web/check-play-a11y.mjs` does the same for
what a screen reader finds.
