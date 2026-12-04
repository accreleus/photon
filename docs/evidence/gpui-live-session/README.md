# GPUI live-session shell: macOS evidence (2026-11-14)

Branch `feat/photon-gpui-live-session`, owner's MacBook Pro (Apple Silicon, macOS 27.3, rustc
1.96.0 for the gates, Homebrew GStreamer 1.28.7). No Quasar server was used: the runs below are
against `stand-in-server.py`, a local stand-in on 127.0.0.1.

## Screenshots: not captured

The screen was locked for the whole run (`ioreg`: `IOConsoleLocked = true`,
`CGSSessionScreenIsLocked = true`). `screencapture -x` produced an all-black image and
`screencapture -l <window>` failed with `could not create image from window`, from the agent's
shell and from an Orca terminal alike. Orca computer use could not read any app's accessibility
tree either (`permission_denied` for Finder too), so the fields could not be typed into
automatically. The add-server, certificate-review, LAN-warning, sign-in, library and session
screens have therefore **not been seen**. To capture them, with the screen unlocked:

```sh
# 1. A self-signed stand-in on 127.0.0.1:18443 (https) and :18080 (http)
d=$(mktemp -d)
openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes \
  -keyout "$d/key.pem" -out "$d/cert.pem" -days 30 -subj "/CN=photon-evidence.local" \
  -addext "subjectAltName=DNS:photon-evidence.local,IP:127.0.0.1" -addext "basicConstraints=critical,CA:FALSE"
python3 -I docs/evidence/gpui-live-session/stand-in-server.py "$d" 18443 18080 &

# 2. The app; note the "photon: window number N" line
(cd shells/photon && cargo build && ./target/debug/photon)

# 3. For each state, then: screencapture -x -o -l N docs/evidence/gpui-live-session/<name>.png
#    unreachable.png     type https://127.0.0.1:1, Enter
#    review.png          Cmd-Backspace, type https://127.0.0.1:18443, Enter
#    sign-in.png         click "Trust this certificate"
#    sign-in-401.png     any email and password, Enter (the stand-in answers 401)
#    lan-warning.png     "Change server", type http://127.0.0.1:18080, Enter
```

## Dev sign-in runs (stderr and the stand-in's request log)

Each run started `target/debug/photon` with `PHOTON_DEV_API`, a dummy `PHOTON_DEV_TOKEN` and
`PHOTON_DEV_TLS_SHA256`, waited 12 s and stopped it. The stand-in's certificate fingerprint was
`BA:22:4A:6A:1F:6E:3B:CA:BF:0E:47:F9:FD:96:9B:E0:8A:53:BB:E9:76:B3:79:B5:7F:2D:3D:45:17:B8:44:AF`.
GStreamer's plugin inventory lines are dropped from the logs. The dummy token appears in none of
them (`grep -c` = 0 for each).

| Run | Input | Result (log) | Requests the stand-in saw |
| --- | --- | --- | --- |
| match | matching SHA-256, `PHOTON_DEV_APP_ID` = the stand-in's app | `restoring a token against https://127.0.0.1:18443` (`dev-login-match.log`) | `GET /v1/tls/certificate.pem`, `GET /v1/me`, `GET /v1/apps`, `HEAD /health` ×4, `POST /v1/me/devices` ×2, `POST /v1/sessions` |
| wrongpin | SHA-256 of zeros | `aborted: … presented BA:22:…:44:AF, not PHOTON_DEV_TLS_SHA256 (00:…:00); refusing to trust it` | `GET /v1/tls/certificate.pem` only |
| unreachable | `https://127.0.0.1:1` | `aborted: could not review …: Connection refused` | none |
| plainhttp | `http://127.0.0.1:18080` | `aborted: … a certificate is reviewed only for an https:// server address` | none |

What the match run shows, in order: the public-roots check refused the self-signed certificate at
the handshake (no request reached the stand-in), the offer was fetched and matched, the pinned
transport restored the token (`/v1/me`), the library loaded, the capability report measured RTT
(one warm-up `HEAD /health` and three timed) and was posted, and the dev app was launched
(`POST /v1/sessions`, which the stand-in refuses with 503, so no video). The second
`POST /v1/me/devices` comes from core's launch path re-posting the report; inferred from
`Player::post_capabilities`, not traced.
