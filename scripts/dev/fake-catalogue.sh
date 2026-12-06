#!/usr/bin/env bash
# scripts/dev/fake-catalogue.sh — run fake-quasar's catalogue mode on this Mac, for adding it to a
# real Photon.app as a server and browsing a library of hundreds or thousands of titles.
#
#   scripts/dev/fake-catalogue.sh --apps 2000            # made-up titles and drawn art
#   scripts/dev/fake-catalogue.sh --real --apps 500      # real titles and art from the local
#                                                        # cache scripts/dev/fetch-sgdb-art.sh fills
#   scripts/dev/fake-catalogue.sh --apps 500 --art-latency-ms 400 --art-jitter-ms 600 \
#       --art-bandwidth-kbps 8000 --art-fail-rate 0.05 --api-latency-ms 150
#
# It builds fake-quasar (release: drawing art in a debug build is slow), starts it on
# https://127.0.0.1:<port> (default 47443) and prints the address, the certificate fingerprint to
# trust, and the sign-in. The leaf and its key are kept in ~/Library/Caches/photon-dev/fake-quasar-tls
# so the fingerprint stays the same from one run to the next (delete that directory for a new one).
# Runs in the foreground until Ctrl-C. Dev only, local only: it listens on 127.0.0.1, and the
# sign-in is the fake's fixed test account.
#
# Options: --apps N (1-5000; presets 50, 500, 2000, 5000; default 500), --seed S, --real,
# --port P, --art-cache DIR (default $TMPDIR/fake-quasar-art; outside the repository),
# --art-cache-max-mb N (default 2048), and the network knobs (each at most 60000 ms), passed
# through: --art-latency-ms, --art-jitter-ms, --art-bandwidth-kbps, --art-fail-rate,
# --api-latency-ms, --api-jitter-ms. See shells/photon/fake-quasar/README.md, "Catalogue mode".
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
APPS=500
PORT=47443
TLS_DIR="${HOME}/Library/Caches/photon-dev/fake-quasar-tls"
ARGS=()
# The header above, without its comment marks.
usage() { sed -n '2,22p' "$0" | sed -e 's/^# \{0,1\}//'; }
# The value after option $1, or a clear error when there is none.
value() {
    if [ $# -lt 2 ] || [ -z "$2" ] || [ "${2#--}" != "$2" ]; then
        echo "fake-catalogue.sh: $1 needs a value (see --help)" >&2
        exit 2
    fi
}
while [ $# -gt 0 ]; do
    case "$1" in
        --apps) value "$@"; APPS="$2"; shift 2 ;;
        --port) value "$@"; PORT="$2"; shift 2 ;;
        --real) ARGS+=(--real); shift ;;
        --seed|--art-cache|--art-cache-max-mb|--sgdb-cache|--art-latency-ms|--art-jitter-ms|--art-bandwidth-kbps|--art-fail-rate|--api-latency-ms|--api-jitter-ms)
            value "$@"; ARGS+=("$1" "$2"); shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "fake-catalogue.sh: unknown option $1 (see --help)" >&2; exit 2 ;;
    esac
done

(cd "$ROOT/shells/photon" && cargo +1.100.0 build --locked --release -p fake-quasar --bin fake-quasar >&2)

OUT="$(mktemp -t fake-catalogue)"
trap 'rm -f "$OUT"; kill "${PID:-0}" 2>/dev/null || true' EXIT INT TERM
"$ROOT/shells/photon/target/release/fake-quasar" --port "$PORT" --tls-dir "$TLS_DIR" \
    --catalogue "$APPS" "${ARGS[@]+"${ARGS[@]}"}" >"$OUT" &
PID=$!
# Wait for the whole announcement line (it parses as JSON), for at most 60 s.
for _ in $(seq 1 300); do
    python3 -I -c 'import json, sys; json.load(open(sys.argv[1]))' "$OUT" 2>/dev/null && break
    kill -0 "$PID" 2>/dev/null || { echo "fake-catalogue.sh: fake-quasar did not start (above)" >&2; exit 1; }
    sleep 0.2
done
python3 -I -c 'import json, sys; json.load(open(sys.argv[1]))' "$OUT" 2>/dev/null \
    || { echo "fake-catalogue.sh: no announcement from fake-quasar within 60 s" >&2; exit 1; }

python3 -I - "$OUT" <<'PY'
import json, sys
line = json.load(open(sys.argv[1]))
pin = line["tls_sha256"].upper()
print(f"""
Catalogue server: {line['api']}
TLS fingerprint (SHA-256, trust this one when Photon asks):
  {':'.join(pin[i:i + 2] for i in range(0, len(pin), 2))}
Sign in: player@fake-quasar.example / fake-password   (dev-only test account, local only)

Or skip the form in a dev build:
  export PHOTON_DEV_API={line['api']} PHOTON_DEV_TOKEN={line['token']} PHOTON_DEV_TLS_SHA256={line['tls_sha256']}

Change it while it runs, for example:
  curl -sk -H 'X-Fake: 1' -X POST {line['api']}/__fake/scenario -d '{{"catalogue":{{"apps":5000,"seed":2}}}}'
  curl -sk -H 'X-Fake: 1' -X POST {line['api']}/__fake/scenario -d '{{"network":{{"art_latency_ms":800,"art_fail_rate":0.1}}}}'
Ctrl-C to stop.""")
PY
wait "$PID"
