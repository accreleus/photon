#!/usr/bin/env bash
# scripts/dev/fetch-sgdb-art.sh — fill the local real-catalogue cache for
# `scripts/dev/fake-catalogue.sh --real`: Steam's top-selling games (store search, games only) and
# their SteamGridDB artwork (a 600×900 cover, a hero, a logo and an icon per title), the source
# Quasar's own artwork service uses.
#
#   scripts/dev/fetch-sgdb-art.sh --key-file ~/.config/photon-dev/sgdb.key --apps 500
#   scripts/dev/fetch-sgdb-art.sh --key-file … --apps 2000 --details   # also genres and dates (slow)
#
# The SteamGridDB API key is read from a FILE (--key-file, or $SGDB_API_KEY_FILE), mode 0600. It is
# sent only to www.steamgriddb.com, never printed and never written anywhere else. Without a key
# only the list is fetched (no account needed).
#
# Everything lands OUTSIDE the repository, in ~/Library/Caches/photon-dev/sgdb (--cache DIR to
# move it; a directory inside the repository is refused): catalogue.json and one directory per
# appid with its images and a manifest.json. Real names and art are for local dev only: never
# commit them, bundle them, or put them in a committed snapshot.
#
# Polite and resumable: one request at a time (--rate-ms, default 350, between SteamGridDB calls),
# 429 honoured, and a title with a manifest is skipped, so stopping and re-running continues.
# 500 titles take about 25 minutes. Options: --apps N (1-5000, default 500), --details,
# --refresh (fetch the list again), --cache DIR, --rate-ms N.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
# The header above, without its comment marks.
usage() { sed -n '2,22p' "$0" | sed -e 's/^# \{0,1\}//'; }
# Every option that takes a value must have one (the binary checks the rest).
args=("$@")
for i in "${!args[@]}"; do
    case "${args[$i]}" in
        -h|--help) usage; exit 0 ;;
        --apps|--key-file|--cache|--rate-ms|--store|--store-rate-ms|--sgdb-api|--retry-ms)
            next="${args[$((i + 1))]:-}"
            if [ -z "$next" ] || [ "${next#--}" != "$next" ]; then
                echo "fetch-sgdb-art.sh: ${args[$i]} needs a value (see --help)" >&2
                exit 2
            fi ;;
    esac
done

(cd "$ROOT/shells/photon" && cargo +1.100.0 build --locked --release -p fake-quasar --bin fake-quasar-sgdb >&2)
exec "$ROOT/shells/photon/target/release/fake-quasar-sgdb" "$@"
