# fake-quasar — an offline Quasar control plane for Photon

A small HTTPS server (axum) that answers the `/v1` routes core calls with recorded responses,
serves artwork, and plays scripted launch scenarios. With Photon's `fake-engine` feature (the
media side, `core/src/media_fake.rs`) it lets every library, artwork, launch, loader and failure
screen run on one Mac with no lab and no network.

It is a member of the `shells/photon` workspace, so it shares that `Cargo.lock` (and its `--locked`
pin) with the app that uses it in-process for its end-to-end test. Its fixtures live at the
repository root, `fixtures/fake-quasar/`, beside the other recorded fixtures.

## Run

```sh
cd shells/photon
cargo +1.100.0 run --locked -p fake-quasar
# {"api":"https://127.0.0.1:53124","tls_sha256":"9f3c…","token":"fake-…"}
```

Options: `--port N` (default `0`, an ephemeral port), `--fixtures DIR` (default the checked-in
`fixtures/fake-quasar`), `--token T` (default a random one), `--tls-dir DIR` (keep the leaf and its
key there and reuse them, so the pin survives a restart), and the catalogue mode's
(`--catalogue N`, `--seed S`, `--real`, `--art-cache DIR`, the network knobs: "Catalogue mode",
below). It listens on `127.0.0.1` only and runs
until killed. The one stdout line is `{"api", "tls_sha256", "token"}`; a line on stderr gives the
sign-in.

Sign-in, either way:

- **Dev sign-in** (debug builds of Photon): `PHOTON_DEV_API` = `api`, `PHOTON_DEV_TOKEN` = `token`,
  `PHOTON_DEV_TLS_SHA256` = `tls_sha256`. See `shells/photon/README.md`, "Offline (fake) stack".
- **The form**: add the server by its `api` address, trust the certificate the review offers (its
  fingerprint is `tls_sha256`, upper-cased), and sign in as `player@fake-quasar.example` /
  `fake-password`.

## TLS

Core sends credentials only over `https://` (`CREDENTIAL_PATHS`), so the fake is HTTPS only. Each
start makes a new self-signed leaf (or, with `--tls-dir`, reuses the one kept there) (`rcgen`, names `127.0.0.1` and `localhost`, not a CA) and
serves it at `GET /v1/tls/certificate.pem`, so core's certificate review offers it for pinning.
`tls_sha256` is the lowercase hex SHA-256 of that leaf's DER, the pin.

## Routes

Authenticated routes take `Authorization: Bearer <token>` and answer `401 unauthorized` otherwise.

| Route | Answer |
|---|---|
| `GET`/`HEAD /health` | `200 {"status":"ok"}` (unauthenticated; the review's first probe) |
| `GET /v1/tls/certificate.pem` | the leaf, PEM (unauthenticated) |
| `POST /v1/auth/login` | `login.json` with the token, for the fixture e-mail and password; else `401 invalid_credentials` |
| `POST /v1/auth/logout` | `204` |
| `GET /v1/me` | `me.json` |
| `GET /v1/me/devices` | `devices.json`, kept in memory: "This Mac (made up)" (`d0000000-0000-4000-8000-000000000003`, `current: true`), a device with an `active_session_id`, and one without. `500 internal` under the `devices_fail` account scenario |
| `PATCH /v1/me/devices/{id}` | `name` and/or `trusted`; `200` with the updated `Device`; `404 not_found` for an unknown id, `400 validation_failed` for a wrong type |
| `DELETE /v1/me/devices/{id}` | `204` and the device is gone; `404 not_found` for an unknown id. Revoking the current device expires the token: every later authenticated request is `401 unauthorized` until the next sign-in |
| `GET /v1/me/storage` | `storage.json`: four of the library's apps with different sizes, one never used (`last_used_at: null`) |
| `POST /v1/me/password` `{current_password, new_password}` | `401 invalid_credentials` for a wrong current password, `400 validation_failed` for a new one under 12 characters, else `204`: the stored password becomes the new one and every token is revoked (`401 unauthorized` until the next sign-in, which takes the new password). The body is never logged |
| `POST /v1/me/devices` | `200 {}` (the capability report, not kept) |
| `GET /v1/me/profiles` | `profiles.json`: six launch profiles for the launch options panel, across H.264, HEVC and AV1, 30/60/120 fps and 720p to 4K: Balanced 1080p60 (recommended), Crisp 1440p60 (its H.264 rung ineligible, `bandwidth_too_low`), Smooth 1080p120 (risky, `display_refresh_too_low`), Sharp 4K60 (ineligible, `bandwidth_too_low`), Lite 720p60 and Saver 720p30 (H.264 only) |
| `GET`/`PATCH /v1/me/profile-preferences`, `/v1/me/ui-preferences`, `/v1/me/region-input` | the fixture, merged one level deep with each `PATCH`; each `PATCH` is `500 internal` under the `preferences_fail` account scenario |
| `GET /v1/settings/descriptor` | `settings-descriptor.json` when the fixtures directory has one (the checked-in one does not; copy the fixtures and add it, then pass `--fixtures`); otherwise `404 not_found`, as an older server answers |
| `GET /v1/me/play-history`, `GET /v1/me/highlights` | the fixtures |
| `GET /v1/me/home` | `404` by default (older server); `200` when `POST /__fake/scenario` sets `"home_layout": "custom"` or an explicit layout object |
| `PUT /v1/me/steam-warm` | `204` |
| `PUT`/`DELETE /v1/me/favourites/{app_id}` | `204`; `/v1/apps` reflects it |
| `GET /v1/apps[?cursor=]` | `apps-page-1.json` (8 apps, `next_cursor: "fake-cursor-page-2"`), then `apps-page-2.json` (6 apps, `null`) |
| `GET /v1/apps/{id}` | that app |
| `POST /v1/sessions` | the launch scenario (below) |
| `GET /v1/sessions` | live sessions, newest first, then `sessions.json` (history) |
| `GET /v1/sessions/{id}` | `{"session": …}` on the scenario's timeline |
| `DELETE /v1/sessions/{id}` | `202 {"session": …}`; `stopping` for 0.5 s, then `stopped` |
| `POST /v1/sessions/{id}/signaling-token` | `201 {"signaling": …}`; `409 session_not_reconnectable` once ended. A `rejoin_*` session answers `503 agent_not_connected` (`errors/agent_not_connected.json`, the contract's retryable refusal) for `rejoin_after_ms` from its first mint, then `201` (`rejoin_in_grace`) or `409` and the session is over (`rejoin_grace_expired`); a session added with `grace_expired` answers `409` at once and ends. A mint's URL carries the launch's engine marker without its close |
| `GET /v1/sessions/{id}/verdict` | `verdict.json`, a canned `nominal` verdict (nothing is measured), its window the last five minutes |
| `POST /v1/sessions/{id}/swap` | `202`; `state_detail: swapping` for 1 s, then the new `app_id` |
| `PATCH /v1/sessions/{id}/display` | `202`; the fields are merged into `stream` |
| `POST /v1/sessions/{id}/stats`, `…/trace/clock`, `…/trace/events` | `202`, as the real server answers even a malformed body; each body is checked against the contract and kept (`GET /__fake/telemetry`, below) |
| `GET /v1/artwork/<sha256>.<jpg\|png\|webp>[?w=96\|320\|480\|560]` | the image (unauthenticated) |
| anything else | `404 not_found` |

Signaling coordinates point at `wss://127.0.0.1:<port>/v1/signal`, where nothing listens: the fake
engine never connects, and Photon's real GStreamer engine pointed at the fake fails its attach.

## Artwork

`fixtures/fake-quasar/artwork/` holds small PNGs named by the lowercase hex SHA-256 of their bytes,
as the real server names them: a 2:3 cover, a wide hero, a logo with transparency (a pixel-font wordmark of the app's name, as a real logo crop is a wordmark) and a square
icon per app. **Tidepool** has no cover, **Signal Lost** no hero, **Desktop** and **Midnight
Arcade** no art at all, and **Big Picture** only an icon, so every client fallback has a case.
Responses carry `Cache-Control: public, max-age=31536000, immutable` and
`X-Content-Type-Options: nosniff`. A name not matching `^[0-9a-f]{64}\.(jpg|png|webp)$`, a file
the fake does not have, or a `w` other than exactly one of `96`, `320`, `480`, `560` is `404`.
Every image is smaller than the smallest `w`, so every `w` gets the original (the contract's rule).

They are drawn, not downloaded: `src/artwork.rs` draws them from a seed, and

```sh
cargo +1.100.0 run --locked -p fake-quasar --bin fake-quasar-artwork   # rewrites fixtures/fake-quasar/artwork
```

writes the same bytes again and prints which app gets which file. `tests/fixtures.rs` fails if the
checked-in files are not exactly the generator's output.

## Catalogue mode

The fixtures hold 14 apps; a real library holds hundreds or thousands. `--catalogue N` (1 to 5000;
the presets are 50, 500, 2000 and 5000) serves a generated library of N apps instead, to see how a
client behaves and performs with a large library and a lot of artwork:

```sh
scripts/dev/fake-catalogue.sh --apps 2000      # from the repository root; prints how to connect
# or directly:
shells/photon/target/release/fake-quasar --catalogue 500 [--seed S] [--art-cache DIR]
```

`scripts/dev/fake-catalogue.sh` builds the release binary (drawing art in a debug build is slow),
serves on `https://127.0.0.1:47443` with a leaf kept in `~/Library/Caches/photon-dev/fake-quasar-tls`
(`--tls-dir`: the fingerprint stays the same across restarts, so a Photon that trusted it once keeps
working; the directory is created `0700` and its files `0600`), and prints the address, the fingerprint to trust, the sign-in and the `PHOTON_DEV_*`
exports. Add it in Photon as a server and sign in as `player@fake-quasar.example` / `fake-password`.

What the library holds (`src/catalogue.rs`), all a function of `(apps, seed)` (the `added_at`
times are relative to the start, so "new this week" stays new):

- **Titles**: procedural names from made-up place names and plain words, never a real title.
  Every 37th is in another script or has accents (Cyrillic, Greek, Japanese, Korean, Arabic,
  Hebrew, an emoji), every 41st is over 60 characters, every 400th repeats the previous title's
  name, some start with "The" or a number.
- **Kinds and sources**: games; a launcher per 500 apps (`kind: launcher`, `external_source:
  steam`), whose derived tiles (`parent_app_id`) are most of the games; Steam-tagged manual games;
  untagged ones; and a desktop per 250. The contract's `external_source` is `""` or `steam` only,
  so other stores are not modelled.
- **Store facts**: 0 to 3 genres (none for about 15%), developer, publisher, Valve-format release
  dates from 1998 on (and the odd `Coming soon`), controller support; unknown for about 15%.
  Launch defaults vary (720p to 4K, 30 to 120 fps); about 6% pin a profile (`prefer`/`force`).
- **Your history**: about 15% of games played (sessions and hours skewed, most recent first), up
  to five highlights (most played, resume, recently added), 3% favourites, storage for the played
  titles and a few never used. `GET /v1/sessions`' history names the most-played titles.
- **Artwork**: most games have all four crops; about 5% have no cover, 5% no hero, 4% no logo,
  2% only an icon, 4% none; a title with no Latin letters has no logo; launchers and desktops have
  none (as the real artwork service gives them). `GET /v1/apps` pages are 100 apps
  (`next_cursor: catalogue-<seed>-<offset>`).

`POST /__fake/scenario {"catalogue": {"apps": N, "seed": S?}}` switches at run time (and resets the
favourites); `{"catalogue": null}` goes back to the fixtures. A body with only `catalogue` or
`network` leaves the launch scenario as it is. Every catalogue response is checked against the
pinned contract (`tests/catalogue.rs`, at every preset size).

### Catalogue artwork

Full size, as a provider serves it: a 600×900 cover, a 1920×620 hero, a wordmark logo on
transparency, a 256 px icon; covers and heroes mostly JPEG with some PNG and WebP, logos PNG or
WebP, icons PNG or JPEG. Covers weigh about 100–400 KB, heroes 0.5–1.3 MB. Each picture is a
gradient, discs, bands, a ridge line or stripes, a vignette and grain, from a near-monochrome to a
saturated palette, with the title on the cover (`src/genart.rs`), so accent extraction and the
tiles see what real art gives them. Nothing real is used.

An image is drawn the first time it is asked for, at the size asked for, and kept in `--art-cache`
(default `$TMPDIR/fake-quasar-art`, refused inside the repository), capped at
`--art-cache-max-mb` (default 2048): past the cap the least recently used files go until it is
under nine tenths of it, and a start removes the temporary files a killed run left. `?w=` follows the contract: the original when it is no wider
than `w` or no taller than 1.5·w, else the smallest copy covering w × 1.5w, JPEG when opaque, PNG
with transparency, never larger than the original. The names are the SHA-256 of a descriptor, not
of the bytes (the bytes do not exist until drawn); the client never checks.

### Measuring with it

`photon-e2e run catalogue-perf-500` (and `-2000`) runs Photon against the catalogue in-process
(`e2e/README.md`, `catalogue-perf`). The runner is a debug build, so the fake inside it draws art
slowly; draw it once with the release binary first (any client that fetches every image at every
`w` fills `$TMPDIR/fake-quasar-art`, which the in-process fake then reads), so the numbers are the
app's, as against a server that has its copies already (500 apps: about 1.6 GB, 15 s; 2000 apps:
about 6.5 GB, 75 s).

### Network knobs

For watching the art cache, skeletons and placeholders under slow or flaky art. Flags at start, or
`POST /__fake/scenario {"network": {…}}` at run time (keys as the flags, `_` for `-`; keys not
named keep their value; `GET /__fake/scenario` reports them):

| Flag | Does |
|---|---|
| `--art-latency-ms N` | waits N ms before every artwork response |
| `--art-jitter-ms N` | up to N ms more, uniformly |
| `--art-bandwidth-kbps N` | sends artwork bodies at N kbit/s each (16 KB chunks); 0 unlimited |
| `--art-fail-rate F` | fails that fraction (0 to 1) of artwork requests: half `404` (final: no art), half `500` (core retries after its backoff) |
| `--api-latency-ms N`, `--api-jitter-ms N` | the same delay for every `/v1` route but artwork and the certificate |

Each latency and jitter is at most 60000 ms. A `POST /__fake/scenario` body is all or nothing:
every part is checked (and a catalogue made) before any of it takes effect.

All work with the fixtures' library too.

### Real catalogue (dev only)

For a look at real titles and real artwork on the owner's machine, the catalogue can be the
current top-selling Steam games with their SteamGridDB art, the source Quasar's own artwork service
uses:

```sh
scripts/dev/fetch-sgdb-art.sh --key-file ~/.config/photon-dev/sgdb.key --apps 500   # once; resumable
scripts/dev/fake-catalogue.sh --real --apps 500
```

`fetch-sgdb-art.sh` runs `fake-quasar-sgdb` (`src/sgdb.rs`): the list from Steam's store search
(top sellers, games only, `category1=998`; `ISteamApps/GetAppList/v2` no longer exists and its
replacement needs a Steam key), optionally each title's genres, dates, developer and controller
support (`--details`, slow: the store allows about 200 lookups in five minutes), then for each
appid a 600×900 grid, a hero, a logo and an icon through SteamGridDB API v2, static images only.
One request at a time with `--rate-ms` (default 350) between, `429` honoured, and a title whose
`manifest.json` exists is skipped, so a stopped run continues. A transient failure (the network,
a `5xx`, a `429` that does not clear) is retried with a backoff and, if it persists, the title is
left without a manifest so the next run asks again; only "SteamGridDB has none" is final. A
store error stops `--details` with the work so far kept. Answers are size-capped (JSON 8 MiB,
images 32 MiB) by `Content-Length` and by a bounded read. The cache is
`~/Library/Caches/photon-dev/sgdb` (`--cache DIR`; a directory inside the repository is refused, as are `--art-cache`,
`--sgdb-cache` and `--tls-dir` inside it: the path is resolved through `..` and symlinks and
compared with both the build's repository and `git rev-parse --show-toplevel`):
`catalogue.json` and `<appid>/{manifest.json, cover.*, hero.*, logo.*, icon.*}`.

The SteamGridDB key is read from a file (`--key-file`, or `SGDB_API_KEY_FILE`) that must be mode
`0600`. It is sent as a bearer token to the API host only, and only over https or to this
machine (never to the CDN, and no redirect is followed), and never printed: every line goes through a masker, and `tests/sgdb.rs` checks the key
appears in neither stdout nor stderr, even when a server echoes it back. Without a key only the list
is fetched.

`fake-quasar --real [--sgdb-cache DIR]` (or `{"catalogue": {"apps": N, "real": true}}`) serves the
cached titles in rank order with their real names, appids and store facts, and their art under its
real content hash, resized for `?w=` into `--art-cache`. A crop the cache lacks is drawn, and game
slots past the list's end get made-up titles.

**Copyright: real names and art stay on the dev machine.** They are never committed, never put in
an e2e bundle that gets published, and never in a committed snapshot. Tests, CI and the offline
gates use the generated catalogue and art only, so they stay deterministic and need no network.
`tests/sgdb.rs` runs the fetcher against a mocked store and SteamGridDB on `127.0.0.1`.

## Control API

Under `/__fake`, and not in the request log. Every control request needs the header `X-Fake: 1`
or the bearer token (`Authorization: Bearer <token>`), else `403 forbidden`: a web page open in a
browser cannot set either on a cross-origin request without a preflight the fake never answers, so
it cannot drive the fake. For example:
`curl -sk -H 'X-Fake: 1' -X POST "$API/__fake/scenario" -d '{"launch":"host_lost"}'`.

| Route | Does |
|---|---|
| `POST /__fake/scenario` `{"launch": "<name>", "fail_after_ms": n?, "retry_after_secs": n?, "step_ms": n?, "rejoin_after_ms": n?, "account": "<name>"?}` | sets the launch scenario for every later launch, and resets its attempt count; `400` for an unknown name. `account` (below) is left as it is unless the body has the key, so a plan that posts `{"launch": …}` only does not clear it |
| `POST /__fake/scenario` `{"catalogue": {"apps": n, "seed": n?, "real": bool?} \| null}`, `{"network": {…}}`, `{"home_layout": "custom" \| "none" \| null \| {…}}` | the catalogue mode, network knobs, and optional Home layout (amendment 101); a body with only these keys leaves the launch scenario alone |
| `GET /__fake/scenario` | the scenario in force: the launch fields, `account` (`null` when none), `home_layout` (`null` when none, `"custom"`, or the explicit layout object), `catalogue` (`null` for the fixtures) and `network` |
| `POST /__fake/live` `{"app_id"?: "<uuid>", "running_for_ms"?: n, "grace_expired"?: bool}` | a session of the account left running (default: the first app, started 24 minutes ago), what Photon's Continue playing finds at sign-in (U9); `grace_expired`: its host agent's grace has run out, so a resume's mint is `409` and it ends. Answers `{"ok", "session_id", "app_id"}` |
| `GET /__fake/requests` | `{"requests": [{"method", "path", "status", "t_ms", "body"?}]}`, oldest first; `path` includes the query, `t_ms` counts from the fake's start; `body` is the JSON a launch (`POST /v1/sessions`: `profile_id`, `stream.codec`, …), a default-profile change (`PATCH /v1/me/profile-preferences`), an account change (`PATCH /v1/me/region-input`: `region`, `input`; `PATCH /v1/me/devices/{id}`: `name`, `trusted`), or one of the HUD's changes (`PATCH /v1/me/ui-preferences`: `session_overlay`; `PATCH /v1/sessions/{id}/display`: the render, stream and scale fields; `POST /v1/sessions/{id}/swap`: `app_id`) sent, and nothing else's (a sign-in's and a password change's never: those requests are logged by method, path and status only; `DELETE`s too), keeping only the fields the contract defines for it (a device key or capability report would be dropped) |
| `DELETE /__fake/requests` | clears the log |
| `GET /__fake/telemetry` | the telemetry posted, oldest first, each post checked against the pinned contract (`src/telemetry.rs`): `stats` (`t_ms`, `session_id`, `samples`, `sample_ts_unix_ms`, `client_health` per sample, every metric `keys` seen, `violations`), `events` (`types`, `bench_windows`: the `bench.window` payloads whole), `clock` (`client_offset_ms`, `uncertainty_ms`), and every `violations` entry together. The rules: at most 32 KB and `client: "native"`; 1 to 64 samples or events; a sample's metric keys are `BrowserMetrics` keys with finite numbers, no `wt_*` key (WebTransport only; Photon plays WebRTC), a `client_health` class and no unknown sibling field; an event's `type` is in the client allow-list; a clock's two values are finite, the uncertainty non-negative. The key dictionary, the classes and the allow-list are read from `protocol/openapi.yaml` |
| `DELETE /__fake/telemetry` | clears it |

In-process: `FakeQuasar::set_scenario`, `FakeQuasar::add_live_session` and `FakeQuasar::requests`
do the same.

### Account scenario

The `account` key of `POST /__fake/scenario` makes the Account page's writes fail, for an e2e plan
of the error states: `{"account": "preferences_fail"}` or `{"account": "devices_fail"}`.
`{"account": null}` (or `"none"`) clears it; an unknown name is `400`; a body without the key
leaves it as it is.

| `account` | Answers |
|---|---|
| `preferences_fail` | every `PATCH` of `/v1/me/ui-preferences`, `/v1/me/region-input` and `/v1/me/profile-preferences` is `500` with `{"error": {"code": "internal", …}}` (`errors/internal.json`); nothing is stored |
| `devices_fail` | `GET /v1/me/devices` is `500 internal` |

### Launch scenarios

The default is `ok`. Error bodies are the contract's `{"error": {"code", "message", "reason"?,
"session_id"?}}`, recorded in `fixtures/fake-quasar/errors/`. The "core reads it as" column is what
`tests/server.rs` checks through core's real player.

| Scenario | `POST /v1/sessions` and after | Core reads it as |
|---|---|---|
| `ok` | `201`; `pending`, `assigned` at 0.3 s, `starting` at 0.8 s, `running` at 1.5 s | plays |
| `capacity_exhausted_then_ok` | the first launch after the scenario is set is `503 capacity_exhausted`, `Retry-After: retry_after_secs` (default 2); then `ok` | retried after the `Retry-After`, then plays |
| `capacity_exhausted` | always `503 capacity_exhausted`, `Retry-After: retry_after_secs` (default 2) | retried every `Retry-After` seconds (checked with 3, which core's own backoff never lands on), never plays |
| `no_host_available` | `503 no_host_available` | `NoHost` / `NoHostAvailable`, the user may retry |
| `no_host_available.compat_tool_missing` | `503 no_host_available`, `reason: compat_tool_missing` | `NoHost` / `CompatToolMissing`, the user may retry |
| `no_host_available.home_host_unavailable` | `503 no_host_available`, `reason: home_host_unavailable` | `NoHost` / `HomeHostUnavailable`, not retryable |
| `host_not_ready` | always `503 host_not_ready` | retried on the client's backoff (2, 4, 8 … s) |
| `session_quota_exceeded` | `409 session_quota_exceeded` | `QuotaExceeded` / `SessionQuotaExceeded` |
| `home_in_use` | `409 home_in_use`, `reason: steam_game_running`, `session_id` of a running session of another app (which `GET /v1/sessions/{id}` serves) | `SessionInUse` / `HomeInUse`, holder named, not retried |
| `home_in_use_stopping_then_ok` | the first launch is `409 home_in_use` with no reason, naming a session that is `stopping` (for 3 s); then `ok` | waits ("previous session closing", 2 s poll), then plays |
| `client_too_old` | `426 client_too_old`, `min_client_version: 99.0.0`, `latest_client_version: 99.1.0` | `Compatibility`, with the floor |
| `app_quit_early` | as `ok`, then `fail_after_ms` (default 4000) after `running`: `failed`, `state_detail`/`failure_code: app_exited_early`, an `error_message`, and a ten-line `app_log_tail` | plays, then a `Control` problem with the server's words, its `server_failure` carrying the code and the tail |
| `host_lost` | as `ok`, then `fail_after_ms` after `running`: `failed`, `state_detail: host_lost` (no `failure_code`), an `error_message` (the offline reaper's contract, `protocol/schema.md`) | plays, then a `HostLost` problem with the server's words; phase `Failed`; core's own host-lost recovery is not entered |
| `tolerance.host_lost_while_running` | **not the contract**, a core-tolerance case: as `ok`, then `running` with `state_detail: host_lost` for 3 s, then `failed`, `host_lost` | plays, then `HostLost` (reattach attempts), then `Failed`, the `HostLost` problem kept |
| `start_failed` | `pending`, `assigned`, `starting`, then `failed` at 1.2 s (`start_failed`, an `error_message`) | a `Control` problem with the server's words; phase `Failed`; never plays |
| `stall_in_starting` | stays `starting` | never plays; no problem while core's signaling stage runs, then (after its 90 s boot grace and the stage budget) a launch failure at the `Signaling` stage |
| `slow_steps` | as `ok`; the signaling URL carries `fake_step_ms=<step_ms>` (default 1200) | plays, each of the loader's four signals `step_ms` apart |
| `paced_steps` | as `ok`; the signaling URL carries `fake_signals_ms=1200,1800,2400,3000` (`PACED_SIGNALS_MS`) | plays, the loader's four signals at those times after the attach: each after `running` and more than one 500 ms heartbeat apart, so each step lights on its own |
| `stall_after_signaling` | as `ok`; the signaling URL carries `fake_engine=stall` | the socket opens and no peer ever connects: the loader's transport stall at 12 s |
| `stall_after_pc` | as `ok`; the signaling URL carries `fake_engine=stall_after_pc` | both peers connect and no frame comes: the loader's stream stall at 45 s |
| `app_booting` | as `ok`, then for `fail_after_ms` after `running`: `state_detail: app booting`, `app_launch_state: starting`, `launch_progress: {step: shaders, percent}` rising to 100; then `app presented`, `game_running` | plays; `LaunchProgress::app_booting` and `shader_percent` while it boots (the loader holds its last step) |
| `app_never_presented` | boots as `app_booting`, then `failed` with `failure_code: app_never_presented`, its `error_message` and the ten-line `app_log_tail` | a `Control` problem whose `server_failure` carries the code and the tail: the failure card |
| `taken_over` | as `ok`; the signaling URL carries `fake_close=4410@<fail_after_ms>`: another device takes the session `fail_after_ms` after the first frame. The session keeps running on the server; a mint (Take back) answers `201` | plays, then `TakenOver` (`ProblemKind::TakenOver`); `ReattachTo` plays again |
| `rejoin_in_grace` | as `ok`; `fake_close=1006@<fail_after_ms>`: the socket drops with the media path intact; the mint answers `503 agent_not_connected` for `rejoin_after_ms` (default 4000), then `201` | plays, `Reattaching` (an in-place rejoin), then plays again |
| `rejoin_grace_expired` | as `rejoin_in_grace`, but after `rejoin_after_ms` the mint answers `409 session_not_reconnectable` and the session is over | plays, `Reattaching`, then `Failed` at the `409` |
| `pyrowave` | runs as `ok` over WebTransport (OF2-P): every profile offers Ultra-low latency (PyroWave) as available, and a launch starts a real WebTransport agent on loopback (core's scripted agent, a 13-day self-signed P-256 leaf) and answers `transport: webtransport` with `transport_options` naming it and its certificate hash; a launch that asked for `pyrowave` also gets the session's `pyrowave` object. The agent streams the PyroWave golden fixtures (`core/testdata/pyrowave`) at 60 fps | with core's real engine (the shell's `fake-engine` build attaches it for a WebTransport session): connects, decodes PyroWave on Metal, plays |
| `pyrowave_pin_mismatch` | as `pyrowave` (either one, once set, keeps the profiles offering PyroWave for the rest of the run, as a real host's do), but the launch's `cert_hashes` pin a hash the agent's certificate does not have (each byte inverted), so a pinned client's handshake fails | core's engine falls back to WebRTC (`connect_failed`); the shell's `fake-engine` build plays that on the fake engine and says so over the picture |

`start_failed`, `stall_in_starting` and `stall_after_signaling` hand out a signaling URL with
`?fake_engine=stall` (`media_fake::STALL_MARKER`): the fake engine then reports the socket open and
nothing more, as if the host never offered. `stall_after_pc` carries `fake_engine=stall_after_pc`
(both peers connect, no frame), `slow_steps` `fake_step_ms=<n>` (the loader's steps that far
apart), `taken_over` and the `rejoin_*` scenarios `fake_close=<code>@<ms>` (the socket closed with that
code that long after the first frame; a mint's coordinates never carry it), `paced_steps`
`fake_signals_ms=<a>,<b>,<c>,<d>` (each signal at its own time after the
attach). Those markers are all the fake engine reads from the coordinates; it never opens the URL.
Its loader signals come in the loader's order: the socket, the video peer, the first frame, then the
input channel.

## Fixtures

`fixtures/fake-quasar/*.json` are responses as the contract shapes them (`protocol/openapi.yaml`,
through core's generated types). The fake fills in what has to be live: the token, ids, states and
times of sessions, signaling coordinates, favourites. `tests/fixtures.rs` decodes every file into
its type in `quasar_client_core::api::generated` and fails on any field the type does not know, so
a fixture cannot drift from the pinned contract. Names, addresses and e-mail addresses are made up:
URLs are on `127.0.0.1`, e-mail domains end in `.example`.

## Tests

```sh
cd shells/photon
cargo +1.100.0 test --locked -p fake-quasar
```

`tests/fixtures.rs`: the contract check above and the artwork. `tests/server.rs`: the fake started
in-process and reached through core's HTTPS transport pinned to its leaf: the certificate review,
sign-in, every library page, the account routes, artwork headers and refusals, the control API, and
every launch scenario through core's player with the fake engine, and a played session's telemetry
(stats every 5 s, trace events, the stop's flush, every post contract-shaped). They bind `127.0.0.1` ports.
`tests/catalogue.rs`: every catalogue response at every preset size against the contract types, and
the edge cases present. `tests/catalogue_server.rs`: a 500-app catalogue read through core's client,
artwork at every `w`, the network knobs and a run-time switch. `tests/sgdb.rs`: the real-catalogue
fetcher against a mocked store and SteamGridDB (no network), its resume, its key handling, and the
fake serving what it fetched.

## What it does not cover

- No signaling, WebRTC or media: the fake engine stands in for all of it in Photon.
- No registration, admin, WebTransport or PyroWave routes. One password, one token: a password change or revoking the current device expires the token until the next sign-in, which hands out the same token again.
- One account, no rate limiting, no `?limit=` on lists, no per-device profile evaluation (the same
  `profiles.json` for every query).
- No scaled fixture artwork: every fixture image is already smaller than the smallest `w` (the
  catalogue mode's art is full size and scaled).
