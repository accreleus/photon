# The browser player (/play): first stage (#23)

Photon's GPUI model and screens in a browser, served by Quasar's control plane at `/play` beside
the React web app (accreleus/quasar#1766). How to build, serve and change it:
[`shells/photon-web/README.md`](../../shells/photon-web/README.md). This page records what was
decided and what was measured. Measured on this repo's Mac (Apple M5 Pro, macOS 27.2), against
`scripts/web/serve-play.py` on `127.0.0.1` (the production `/play` headers) and `fake-quasar`
(recorded fixtures) behind it, 2026-12-09.

## Decisions

| # | Decision | Why |
|---|---|---|
| W1 | **Threaded player, single-threaded UI.** Core's `Player` runs unchanged on a Web Worker over shared memory (`core::thread`); GPUI and the app model run on the page's thread; gpui_web's own `multithreaded` executor stays off. | Core's player is a blocking state machine around `HttpTransport` (10k lines; every launch, poll and sign-in is a sequence of blocking calls), and photon's model hands it closures (`Runtime::with_player`: restore, sign-in, sign-out). A single-threaded build would have to block the page on synchronous requests (a hung server freezes the tab; no timeout is allowed there), or serialise `PlayerState`, `PlayerAction` and those closures across `postMessage` into a second instance. Bundle size and start-up cost the same either way (below). |
| W2 | **No nightly toolchain.** The threaded build rebuilds std with atomics (`-Z build-std`) on the pinned 1.100.0 with `RUSTC_BOOTSTRAP=1`, plus the `rust-src` and `llvm-tools` components. | Same compiler as CI; nothing installed outside rustup's components. Cost: the build relies on an unstable cargo flag on a stable compiler (`scripts/web/build-play.sh` is the one place it is used). |
| W3 | **Threads start under the server's CSP as shipped.** `wasm_thread` is vendored with three patches (no `eval`, no `blob:` worker, a real same-origin `worker-<hash>.js`). | The `/play` policy has `'wasm-unsafe-eval'` but not `'unsafe-eval'`, and `worker-src 'self'`. Stock `wasm_thread` (and so gpui_web's `multithreaded`) `eval`s and starts `blob:` workers: blocked. No server change needed. |
| W4 | **Locks never block the page's thread** (`core::sync`, PR #27). | A contended std lock waits with `memory.atomic.wait32`, which browsers refuse on the page thread: the module trapped on about 1 cold start in 5 (artwork cache). Spinning on `try_lock` there fixed it (0 in 20). |
| W5 | **The bootstrap decides every navigation; the module only reports.** | One place owns fallback, sign-in and the `/play` ↔ `/app` mapping, testable without a browser (`web/routes.test.mjs`). |
| W6 | **Sign-in is the web app's.** The module reads `quasar.auth.token` from `localStorage` or `sessionStorage`, seeds in-memory storage with this origin, and photon restores it as a stored sign-in. Nothing is written back; nothing outlives the page. | Out of scope: login, setup, account. |
| W7 | **Fonts are separate assets** (photon's six faces plus IBM Plex Sans in two weights for the body, which a canvas cannot take from the platform): `play/assets/font-*-<hash>.ttf`, precompressed and immutable, preloaded by `play.html` and fetched by the bootstrap while the module compiles, handed to the module before it starts (`src/fonts.rs`). | `theme::load_fonts` reads the app bundle; a browser has none. Compiled in, they were 1.1 MB of the module (0.32 MB brotli), downloaded again with every build. Separate, a new build leaves them cached, and they download in parallel with the module, never after it. |

## Bundle (release, `wasm-opt -Oz`)

| Build | `.wasm` raw | gzip -9 | brotli -q 11 |
|---|---|---|---|
| **Shipped** (develop `e8560d30`, fonts as separate assets, #54): threaded, live player, no fixtures. Module only: the eight faces are another 1,090,936 raw / 424,383 brotli | 8,862,141 | 3,345,271 | **2,341,142** |
| The same with the fonts compiled in (develop `34888c6d`) | 9,947,134 | 3,848,395 | 2,657,010 |
| Threaded, live player, before the media engine | 9,859,465 | 3,808,680 | 2,629,080 |
| Single-threaded, fixtures only (no live player linked) | 8,059,015 | 3,170,490 | 2,216,797 |
| Threaded, fixtures only (same code as the row above) | 8,135,341 | 3,172,570 | 2,213,524 |

Glue JS 121 KB (17 KB brotli); `media.js` 22 KB (6 KB brotli); bootstrap, routes and worker script
13 KB together (4 KB brotli). The media engine added 88 KB raw, 28 KB brotli to the module.
Threads cost nothing measurable in size (+0.9 % raw, −0.1 % brotli); the live player (core's
player, the XHR transport, the artwork decoders) adds 1.7 MB raw, 0.4 MB brotli.

## Deploy

`scripts/web/build-play.sh` writes a web-root fragment to `target/play-web/` (override with
`--out DIR`):

- `play.html` — the entry document (served with `Cache-Control: no-cache`, no inline scripts). The
  host serves it for `/play` and for every `/play/*` path that is not a file (`/play/library`,
  `/play/game/:id`): the address is the route on screen, and a reload or a link asks for it (#186);
- `play/assets/<name>-<hash>.{wasm,js,ttf}` — content-hashed immutable assets with precompressed
  `.br` and `.gz` siblings;
- `play/THIRD-PARTY-NOTICES.txt` — copyright notices and licence texts for every Rust crate in the
  `shells/photon-web` `wasm32-unknown-unknown` dependency graph, generated by
  `scripts/release/third-party-notices.sh --web` (`cargo-about` against
  `packaging/licenses/about.toml` and `about.hbs`, failing on any unaccepted or missing licence),
  with the notices cargo-about cannot collect (`packaging/licenses/embedded-notices.tsv`);
- `play/{Sora,GeistMono,Michroma,IBMPlexSans}-OFL.txt` — SIL Open Font License 1.1 texts for all
  four bundled font families.

**Size budget.** Every `build-play.sh` run prints the brotli-compressed `.wasm` size and fails
optimised builds when it exceeds **2.5 MiB (2,621,440 bytes)**. Compression uses the `brotli` CLI
when available, falling back to Python's `brotli` module, and fails upfront if neither is
installed.

**Vendored crate gate.** `scripts/check/check-photon-web.sh` first runs
`scripts/check/check-third-party-docs.py` (`check-photon-macos.sh` does too), which fails if any
vendored crate under `third_party/<crate>/` lacks a non-empty `PHOTON.md` or licence file, or if a
file of a crate changes without its `PHOTON.md` changing and naming that file. It compares with the
branch the change merges into; the script's docstring has the rules and how it picks that base.
`gpui`, its web backend and its wgpu renderer are not there: they come from Photon's fork
([ADR-0009](../adr/0009-gpui-fork.md)), and `check-photon-web-fork.sh` reads their source where
cargo has it.

**CI workflow.** `.github/workflows/play-web.yml` runs on every pull request that touches what the
bundle is built from (its `paths` filter: `shells/photon-web`, the `photon` shell it compiles, `design/`, the web
and check scripts, `third_party/`, the licence config, `Cargo.lock`, and core outside its native
media code), and by hand
(`workflow_dispatch`). It has read-only permissions and no secrets. It runs `scripts/check/check-core-wasm.sh`,
`scripts/check/check-photon-web.sh` and `scripts/web/build-play.sh`, verifies `play.html`,
`play/THIRD-PARTY-NOTICES.txt` and the four OFL texts are present, packages `play.html` and
`play/` into `photon-play-<version>.tar.gz` with its `.sha256` checksum, and uploads both as the
`photon-play-web` artifact. Extract the tarball (or copy `target/play-web/`'s contents) into
Quasar's web root beside the React app's `index.html`.

## Cold start (localhost, cache bypassed)

`data-photon-ready-ms`: first GPUI frame; `data-photon-library-ms`: Home or the library has its
titles from the control plane (photon opens on Home). Milliseconds from navigation start.

| Browser | Build | First frame | Library usable | Runs |
|---|---|---|---|---|
| Chrome 158 | threaded, live | median 93 (82–99) | median 217 (127–235) | 20 |
| Chrome 158 | single-threaded, fixture `library-loaded` | 92–105 | n/a | 3 |
| Safari 27.2 | threaded, live | 181–197 | 324–344 | 4 |
| Safari 27.2 | threaded, fixture `library-loaded` | 274 (first load) | n/a | 1 |
| Firefox | not installed on this Mac | | | |

Single-threaded and threaded start at the same speed: the difference is noise. Both browsers chose
WebGPU (`gpui:graphics-ready` → `BrowserWebGpu`) and were cross-origin isolated.

### Against the React app, on a lab server

Both documents served by the same control plane (0.6.8), same origin, same sign-in, Chrome 158 on
this Mac over the lab's LAN, cache bypassed on every load (no service worker registered),
2026-12-09. Medians of 10 runs (React's visible tile: 2 runs; its library request: 6).

| | `/app/library` (React) | `/play` (GPUI) |
|---|---|---|
| Transferred | 321 KB | 2,709 KB |
| `DOMContentLoaded` | 25 ms | 39 ms |
| Library request (`/v1/apps`) answered | 43 ms | not visible to the page (the player's worker makes it) |
| First frame | n/a | 91 ms (79–97) |
| First library tile visible | **47 ms**: a tile showing its initials (the title is its hidden label; artwork later) | **207 ms** (198–217): tiles with their titles (`data-photon-library-ms`) |

The React app shows its first tiles about 160 ms sooner (they show initials, where `/play` draws
titles: not quite the same milestone, the closest both pages offer). The difference is the module: on a LAN
the 2.7 MB download is short, and the cost is compiling and instantiating 9.9 MB of wasm, starting
the worker, and the player's own sign-in and library calls before the first titles draw. Over a
slower link the gap grows with the download: the 2.4 MB difference is about 0.38 s more at
50 Mbit/s. (Transferred: every response's `transferSize`, headers included.) Not yet tried:
streaming compilation measured on its own, splitting the fonts (1.1 MB) out of the module, and
starting the library request before the module is instantiated.

### After the cold-start work (#53–#55)

The same lab server and control plane, the bundle of develop `e8560d30` served by it at `/play`,
2026-12-09. A different harness from the table above: headless Chrome 158 driven over the DevTools
protocol from this Mac, cache disabled, a fresh profile, the web token seeded into
`localStorage`; 20 cold loads of each page. React's milestone here is the first `.lib-tile` laid
out on screen (checked every animation frame), so it is later than the table above's 47 ms;
`/play`'s is `data-photon-library-ms`, as above.

| | `/app/library` (React) | `/play` (GPUI) |
|---|---|---|
| Library visible | **88 ms** (74–132) | **141 ms** (129–154); 1.6× React |
| First frame | n/a | 94 ms (79–101) |
| `DOMContentLoaded` | 42 ms | 46 ms |
| Transferred (every resource's `transferSize`) | 443 KB | 2,887 KB |

What moved it: the same DevTools harness against `serve-play.py` on this Mac, in front of the same
control plane (assets over loopback, so faster than the lab-served row above), 10 cold loads each:
library usable **205 ms → 127 ms** median (range 125–226 → 120–139). The control plane answers
each call in about 3 ms; the time was the client's own:

- **#55: the web model followed the player only at its 100 ms refresh.** The sign-in and then the
  library each reached the screen up to a refresh late, so loads clustered at about 125 ms and
  about 215 ms. The web view now follows the
  player's publishes (`photon::wake::Wake`, looked at every 8 ms: a worker cannot wake gpui_web's
  single-threaded executor).
- **#55: the Steam warm heartbeat went first.** Its first beat was queued at sign-in, ahead of the
  library load, on a player that runs one request at a time; it now waits for the load, in the
  shared model, so on every platform.
- **#54 did not move it: fonts are separate assets** (W7). The module is 8.86 MB raw, 2.34 MB
  brotli (from 9.95 / 2.66); the eight faces are 424 KB brotli beside it, so a cold load now
  downloads 2.77 MB, about 0.1 MB more (each file is compressed alone; inside the module they
  shared brotli's window). They download in parallel with the module and stay cached when a new
  build ships. The data segment cost nothing measurable to compile.
- **Tried and dropped: asking for the player's first reads from the bootstrap** (`/v1/me`,
  `/v1/sessions`, `/v1/apps` fetched as the page loads, handed to the player's transport). It
  worked and saved nothing (138 ms against 127): what is left is the player's worker starting
  after the first frame, two follow-ups and two frames, not the requests.

Not reached: a clearly smaller first transfer (the target was one well under the 2.7 MB before;
it is 2.89 MB now, headers included). The module is most of
it (2.34 MB brotli); the
next cuts are the module itself (core's generated API types, the artwork decoders) and fetching
only the faces the first screen draws.

## Browsers

| Browser | Result |
|---|---|
| Chrome 158 | Passes: fixtures, live Home → Library → app detail, sign-in and fallback redirects, classic link first in tab order. WebGPU. |
| Safari 27.2 | Passes: fixture and live library, WebGPU, cross-origin isolated; rechecked 2026-12-09 on a lab server through the relay (signed in, library usable at 347 ms). Checked through `serve-play.py`'s `/__dev/report` (Safari cannot be automated here without the owner enabling remote automation). A streamed session not yet exercised. |
| Firefox | Not installed on this Mac (no machine-wide installs here): not checked. Expected to pass or fall back: no WebGPU → the bootstrap's probe takes WebGL2 (gpui_web's fallback); no WebGL2, a failed start, a panic or a lost device → classic view, for good. |

## What `/play` draws: the drawing check (#434)

Every other check of `/play` reads code, marks on the document or the accessibility tree. None sees a
letter that is missing on the canvas, a text one pixel off or a wrong colour. This one looks at the picture:
`scripts/web/check-play-drawing.mjs` draws four screens of a built bundle in a headless Chrome at 1000x700,
against `fake-quasar`, and compares them with the pictures in `scripts/web/play-drawing/`: Home, the account
page, a session with its hint "Input captured" over a stand-in video, and the sign-in form.

**When to run it.** By hand, on a Mac, before a merge that touches the UI kit (`third_party/gpui*`, the
gpui-toolkit revision), the web shell (`shells/photon-web`) or the revision of the gpui fork. It takes about 15 seconds.
CI does not run it: on GitHub's Linux runners the same Chrome leaves the canvas blank (two attempts, with
three sets of switches). CI runs the self-test of its rules (`check-photon-web.sh`, step 6), which needs no browser.

**Setup, once.** Chrome for Testing 159.0.8154.112, exactly, because another version may draw differently. It
unpacks to about 200 MB, so keep it outside the repository:

```sh
mkdir -p ~/Library/Caches/photon-dev/chrome-159.0.8154.112 && cd ~/Library/Caches/photon-dev/chrome-159.0.8154.112
curl -fLO https://storage.googleapis.com/chrome-for-testing-public/159.0.8154.112/mac-arm64/chrome-mac-arm64.zip
echo "5e17989f49537c43cc79c976d395f59fdae24d3e5c819922fd7ead662d9ad743  chrome-mac-arm64.zip" | shasum -a 256 -c
unzip -q chrome-mac-arm64.zip
export PHOTON_CHROME="$PWD/chrome-mac-arm64/Google Chrome for Testing.app/Contents/MacOS/Google Chrome for Testing"
```

It also needs Node 22 or later, `fake-quasar` (`cd shells/photon && cargo build --locked -p fake-quasar`), a
bundle in `target/play-web` (`scripts/web/build-play.sh`, or `--bundle DIR` with an unpacked `photon-play-web`
artifact), and port 48434, which the sign-in form shows.

**Compare:** `scripts/web/check-play-drawing.mjs`. It prints the module it draws. A picture fails when a single
pixel differs from the committed one: new browsers on one Mac give the same picture every time. The message names
the box that holds the differences; the drawn pictures are in `target/play-drawing/`. **Another Mac may give other
pictures** (these were made on an Apple M5 Pro, macOS 27.2): if they differ there on an unchanged tree, renew them
there and look at them, or raise it on #434.

**Renew the pictures** only when a change is meant to look different:

1. Run `scripts/web/check-play-drawing.mjs --renew`. It draws everything twice and writes nothing unless both runs
   pass every rule below and are equal.
2. **Look at all four pictures.** The script knows that something was drawn, not that it is right.
3. Commit them with the change that made them different. They may show only `fake-quasar`'s made-up names.

**What always fails**, in a comparison and in a renewal, each with its own message: no browser or another
version, another graphics adapter than the wanted one, a page that does not load or hangs, a blank or one-coloured
canvas, a session without its hint (the video alone shows even when the canvas does not), two equal screens, a
screen that does not come to rest, a browser that listens to the network. A comparison also fails when a
committed picture is missing.

**Two bundles on the GPU:** `--metal OTHER` draws `--bundle` and the bundle `OTHER` with this Mac's GPU and compares
the two. Use it with a bundle of the base branch when a change may touch text smoothing or blending: the committed
pictures are drawn by SwiftShader, Chrome's software renderer, which has no coloured text smoothing, so that shader
never runs there. No picture of a GPU is committed. Here a picture fails when more than 8 pixels differ by more
than 16 levels, or more than 1,000 by more than 2 (the largest difference of the three colour channels): between
ten runs up to 292 pixels of Home's gradient moved by more than 2 levels, while one missing small letter is 37 pixels
over 16. So `--metal` can miss a slight change of something slight, as small grey text whose blue is 6 levels off.

**If macOS asks** whether "Google Chrome for Testing Helper" may accept incoming connections, **"Deny" is right**:
everything the check needs is on 127.0.0.1, which the firewall does not filter. The question should not come. `/play`
asks WebRTC for its codecs when it starts, which makes Chrome listen on UDP port 5353 of every network interface (for
the `.local` names that hide local addresses), and the firewall asks when a packet from the network arrives there. The
check starts Chrome with that turned off, looks at the browser's listening sockets at the start and after every
screen, and stops when one is not on 127.0.0.1 or ::1. The installed Chrome has the same socket, but by default the
firewall lets signed software through without asking, and Chrome for Testing has no developer's signature.

**What it does not catch.** Anything in the bottom 40 rows (the link "Use classic view" has a font of the system), and
every other screen, size, state and browser.

## What a screen reader finds on /play

`scripts/web/check-play-a11y.mjs` turns screen reader support on and reads Chrome's accessibility tree
([`accessibility.md`](accessibility.md), "The check in a browser", says what it looks at). By hand, on a
Mac, before a merge that touches the accessibility of the shared UI, the web shell or the gpui revision.
It takes about 40 seconds and opens no window.

```sh
scripts/web/build-play.sh --fixtures --out target/play-fixtures
scripts/web/check-play-a11y.mjs --chrome "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" \
    --bundle target/play-fixtures
```

It also needs `fake-quasar`, as the check above. It compares names and not pixels, so the installed Chrome
will do. `--only NAME` runs one part, and `--time` also measures frames of the library with and without
a tree. When a change is meant to alter what is read, `--renew` writes the trees anew: read the
difference before you commit it.

## A phone's keyboard

The browser leaves the page its size when the phone's keyboard opens and shrinks only what is
visible of it (`interactive-widget=resizes-visual`, the default, which gpui_web counts on). The
canvas therefore still reaches behind the keyboard. On the setup forms (sign-in, the server's
address) the page's foot grows to what is covered, and the screen begins lower where the browser
has moved the page up (`src/foot.rs`): the form lies in what is visible and scrolls there (#393).
A page zoomed in with two fingers is left as it is: what is visible of it is narrower too, and
moves with the fingers. The other pages do not follow the keyboard yet. Not tried on a phone.

## Fallback and sign-in

- Probe: a real WebGPU adapter, else a WebGL2 context, else classic view.
- The classic view is remembered in `localStorage["quasar.play.classic"]` (`reason`, `kind`,
  `build`, `at`):
  - for good (`kind: "browser"`) when this browser cannot run the player: no renderer,
    `gpui:graphics-unavailable`, a module it cannot compile or link;
  - for this build and at most a day (`kind: "build"`) when the player failed here: a panic (on
    any thread: a worker's is reported by the page's half-second watch), a wasm trap, a lost WebGL
    context, a lost WebGPU device (`gpui:device-lost`: gpui_web's half-second watch of the
    device-lost flag; the device is not recovered). A new build, or a day, clears it, so a fixed
    deploy or a one-off GPU reset does not keep the player away;
  - for this visit only on a download that fails with a network error.

  `?classic=0` clears the flag, `?classic=1` sets it. `?stay` keeps a failing page in place for
  diagnosis.
- `/play` → `/app`, `/play/library` → `/app/library`, `/play/game/:id` → `/app/game/:id`,
  `/play/session/:id` → `/app/session/:id`, anything else → `/app`.
- The address follows the route on screen (#186): `/play` Home, `/play/library`, `/play/search`,
  `/play/account`, `/play/game/:id`. A link or a reload opens the page its address names and never
  launches anything (a reload in a session still rejoins it); a link to a game's page has the
  library behind it for Back. The browser's Back and Forward are the page's own: Back first closes
  what is over the page, and during a launch or a session it changes nothing. A game this account
  does not have opens the library.
- No token, or the server answers 401 to one (the token is then dropped from both stores, so a
  sign-in page that returns to `next` at once cannot loop) → `/login?next=<this /play address>`;
  no usable token left after another tab's change (`storage` event) → the same.
- Checked in Chrome 158: `gpui:device-lost` on a live page sends it to `/app` with the flag set
  (`graphics device lost: …`); `/play` then goes straight to `/app`; `?classic=0` brings the player
  back. A real GPU process loss could not be caused from the automation browser (`chrome://`
  pages are refused), so gpui_web's watch itself is exercised only by review.

## Session screens with the fake engine (`build-play.sh --fake-engine`)

Core's fake media engine (loader steps, then synthetic frame metrics; no network, no video) runs the
session screens against fake-quasar, so everything up to the media path is checked in a browser
(Chrome 158, subagent walk, 2026-12-09):

| Step | Result |
|---|---|
| Home → Details → app detail → Play | Pass |
| Loader ("Starting …", Connecting, four steps, Cancel) | Pass; the session followed within a few seconds |
| In-session HUD (collapsed pill: codec, fps, latency, bitrate, End session in red; expands to the title and controls) | Pass; `<html data-photon-session>` is set, the canvas is transparent |
| Switch game: one row of covers, current one ringed, art fills in | Opens: pass. Closing it again (its icon, Escape, a click outside) did not work with synthetic input: open |
| Switch to another cover | "Switching to …" loader, then "Couldn't switch": fake-quasar does not script a switch; open (needs the lab server) |
| End session (one press) | Pass: back to the app detail with the "Session complete" card; the card names the game switched to although the switch failed: open |
| Errors | None (no console errors, no wasm traps) |

## The browser media engine (WebRTC)

`shells/photon-web/src/media.rs` is core's `MediaCandidate` for the browser. Core's player, and so
its candidate, runs on a worker; `RTCPeerConnection` and the signaling `WebSocket` exist only on
the page's thread, so the candidate is a proxy: commands go through a shared queue that
`web/media.js` pumps every 4 ms (input sent from the page's thread is performed at once), and what
happened comes back as core's `CandidateEvent`s (socket open, SDP signatures through core's
`normalize_sdp`, trickle, peer connected/interrupted/recovered, tracks, first frame through
`requestVideoFrameCallback`, the input channel, close codes, host `error` frames). Every rule stays
core's (ICE restarts, close codes, reveal). The engine performs `signaling.md` (host offers, client
answers, `pc` video/audio, trickle both ways, `restart_ice` on a reattach) and feeds core's stream
health from `getStats` every 500 ms (frames decoded, frame interval, bitrate, decode time, packets
lost) and the input channel's ping/pong (input round trip).

- Picture: the stream in `<video id="play-video">` under the transparent canvas, placed where the
  session view lays its video region out (`src/video.rs`, the `VideoSurface` the macOS host fills
  with its `CAMetalLayer` view). The player attaches headless; the browser decodes and presents.
- Sound: an `<audio>` element on the audio peer connection; held silent on core's
  `HoldStreamAudio`; started again on the next gesture if autoplay refused it.
- Input: core's router (photon's `game_input`) fed from the page's keyboard, mouse and wheel,
  reported as Linux's (`KeyboardEvent.code` → evdev, `BTN_*`); what the router keeps for the game
  is stopped in the capture phase, so GPUI never sees it. The browser's pointer lock; a press while
  captured asks again when the first request came outside a gesture. Leaving full screen by a route
  the page did not ask for (the window's button, the browser's own shortcut) releases the capture
  through core's policy, as Escape does (#197); the HUD's own full-screen button does not.
- Controllers (the Gamepad API): core's router has them in a session; outside one they move focus,
  press and go back, as in the native shells, while the page has the focus (#186). Their Home
  button does not turn Couch mode on here; Account does.
- Not yet: the microphone (reported as unavailable), WebTransport
  (`MediaSession.webtransport` is not taken: the session plays WebRTC).

Measured against a lab server (the 0.6.8 control plane), Chrome 158,
through `serve-play.py` with `?devsignal` (the lab's signaling refuses other origins until `/play`
is served by the lab itself): launch to moving picture about 3 s; 2560×1440 AV1 at 90 fps
decoded by the browser; sound plays; HUD figures from the engine's metrics; End session returns to
the library with the session summary (90/90 fps p50/p95). No console errors.

Served by the lab server itself at `/play` (the same bundle, from its web root, under its CSP and
isolation headers), Chrome 158, one run on 2026-12-09 against the same 0.6.8 control plane. The
stream profile differs from the run above (the host chose 1080p H.264 this time); single values
except where a row says otherwise:

| | |
|---|---|
| First frame / library usable (`data-photon-ready-ms`, `-library-ms`) | 91 ms / 207 ms from navigation start: medians of 10 runs on develop `34888c6d` (above) |
| Launch to moving picture | about 1.5–3 s |
| Stream | 1920×1080 H.264 at 60 fps, 7–9 Mbps; sound plays |
| Latency (HUD, summary) | 1 ms p50/p95 on the lab's LAN (input ping, or the ICE pair's round trip when the host sends no pong) |
| Pointer lock | engages on a click on the picture |
| App switch | the "Switching to" screen clears and the new app plays; a switch to an app that fails rolls back with its toast |
| End session | the summary (played, fps p50/p95, latency p50/p95, end reason) |

ICE restarts: one `restart_ice` per peer connection at a time, per signaling socket. A request
waits for its offer to be answered, refused (a host `error`), or 8 s (core's ICE restart timeout);
requests in that window ride on it, and go as one more only if the wait runs out
(accreleus/quasar#1774: a burst of three left a rejoined session unrecoverable). An offer from
before the request does not end its wait; a replacement socket starts with none waiting; a request
while the socket is still opening goes when it opens. Of offers that cross, only the newest is
answered. `web/media.test.mjs` checks these without a browser.

An app swap ends when the engine proves the stream carried on (MED-24): the page watches the frames
after `SourceSwapped` and answers `SwapContinuous`, or an "app swap" diagnostic when frames stop or an
offer crosses the window. Without that answer core stays in its swap.

A reload in a session rejoins it at once (the server holds it about 11 s: `signaling.md`
amendment 92). Still open: the microphone, WebTransport, Firefox, a streamed session
in Safari.

## The WebTransport media path (developer switch)

`/play?transport=webtransport` (kept for the tab; `?transport=webrtc` drops it) plays a session
over WebTransport (`protocol/transport-webtransport.md`) when the server plans it there. Off by
default: without the switch nothing changes.

- **Claim.** The bootstrap probes `WebTransport` (with datagrams) and WebCodecs (H.264, Opus); the
  module then claims WebTransport through core (`capability::claim_browser_webtransport`): the
  browser sends a capability report (H.264 only, with the `webtransport`/`webcodecs`/`webgpu`
  keys) and its launches ask for `transport: "webtransport"`, so a launch profile whose transport
  is `webtransport_opt_in` (or `webtransport`) plans it there. Each page load reports a new device
  (the web build's device key lives in memory).
- **Rules: core's.** `core::webtransport::machine` is the native session's connection rules without
  the connection (handshake, `config_id` holding, reassembly with NACK and FEC, feedback every
  50 ms, ping every second, audio de-duplication, 5 s silence). It runs on the page's thread
  (`src/wt.rs`), fed by `web/wt.js`, which owns the `WebTransport` object: certificate hashes,
  the control stream, the datagram reader, a 4 ms tick, the `session_not_ready` retry.
- **Picture and sound.** `web/wt-media.js`: WebCodecs `VideoDecoder` (codec string from the
  `hello_ack` record, keyframe gating, decode errors reported to the machine as `decoded` resets
  and keyframe requests, the decode backlog rule), the newest frame drawn once per animation frame
  on `<canvas id="play-wt">` under the GPUI canvas, placed like the `<video>`; `AudioDecoder` Opus
  into an `AudioContext` with a 40 ms lead. Both load only when a session is planned onto
  WebTransport.
- **Input.** core's router as for WebRTC; presses and releases on the control stream, motion as
  datagrams; the input channel's own ping stays off this transport (the control stream's pings
  carry the round trip).
- **Fallback.** Connect failure or timeout, a refused `hello`, a decoder that cannot configure, a
  lost stream: the page closes WebTransport, reports `transport.fallback` (core's
  `TransportFallback`) and attaches the session's WebRTC signaling at once, or waits for fresh
  signaling when the launch's token is older than 45 s. A takeover or an ended session stops
  instead (4410 / 4404, as on signaling).
- **Measured** on a lab server (0.6.8 control plane, the agent of accreleus/quasar#1774), Chrome
  158 on this Mac, `serve-play.py` in front, 2026-12-09: the session planned onto WebTransport
  (`transport_reason` null, no fallback); click to first picture 2.7–3.2 s; 1280×720 H.264 at
  59/60 fps p50/p95, about 5 Mbps; 1,044 frames presented of 1,050 decoded over 19 s, 6 dropped,
  no keyframe waits after the first; Opus playing (1,751 packets, none concealed); input over the
  control stream; round trip 3–16 ms; End session returns the summary card. The agent logged its
  feedback loop closing at the first estimate and no NACKs or losses. A 75 s run hands-off: 60 fps
  throughout, round trip 1 ms once settled, the page's timer never more than 20 ms late. A run
  during another test's network cut on this Mac: the picture stopped 43 s in, the agent ended the
  WebTransport media, the page called the stream lost and fell back to WebRTC
  (`transport.fallback` `stream_lost`), and the picture came back on the `<video>`.
- **Known limits.** The machine ticks on a page timer, which a hidden tab slows to about once a
  second: feedback and pings stall there and the stream may be called lost and fall back to
  WebRTC (a worker clock, as the web client's, is the fix). A pad sample that carries buttons
  rides the control stream whether or not a button changed. No microphone, no PyroWave.

## What stage 1 does not reach yet (before the media engine)

Before the media engine, a release build had none: the library said "Streams cannot be played here yet" and offers
no Launch (the fake-engine build above reaches every screen). What is missing is a `MediaCandidate` for the browser: core's `SignalingDriver` (sans-IO, already
compiled in) driving an `RTCPeerConnection` and the signaling WebSocket on the page's thread (WebRTC
is not available in workers), with the player's worker-side candidate proxying `CandidateCommand`s
to it and draining its events; the `<video id="play-video">` under a transparent canvas (gpui_web
fixes W2 and G2 already make the canvas transparent); input over the data channel; and a
`Decoders` answer for the capability report. See #23 for the tracked list.
