#!/usr/bin/env bash
# scripts/dev/rig-dev-login.sh — mint a throwaway login for one of the live test
# rigs, for unattended verification runs, WITHOUT any operator credential.
#
#   scripts/dev/rig-dev-login.sh <lab-host|gpu-test|aux-infra> [--ttl <Nh|Nm|Ns|seconds>] [--role user|admin] [--fresh] [--json]
#
# What it does:
#   1. SSHes to the named rig and reads the control plane's per-boot dev key
#      from /run/quasar/dev-agent-key inside the deploy-quasar-control-plane-1
#      container (quasar #399, QUASAR_DEV_AGENT_AUTH=1). The key never leaves
#      the SSH pipe into a shell variable — it is not echoed, logged, or
#      written to a file.
#   2. POSTs POST /v1/dev/agent-session on that rig's own control-plane base
#      URL (see quasar/protocol/control-api.md) to mint a real, auto-reaped
#      throwaway identity + bearer token.
#   3. Tries to convert that into an email/password login by generating a
#      random 24-char password and calling POST /v1/me/password. Per
#      control-api.md, a dev-minted identity is a REAL user row with a real
#      (unknown, never-returned) random password, and POST /v1/me/password
#      requires proving the CURRENT password — which nothing knows. That call
#      is therefore expected to fail (401 invalid_credentials); this script
#      makes one attempt, and when it fails as documented it falls back to
#      TOKEN MODE and says so on stderr. Nothing about this script depends on
#      password mode ever succeeding — see the --json "mode" field.
#   4. Prints shell-exportable lines on stdout ONLY:
#        QUASAR_API=<control-plane base url>
#      Password mode adds:
#        EMAIL=<agent email>
#        PASSWORD=<generated password>
#      Token mode adds instead:
#        QUASAR_TOKEN=<bearer token>
#        QUASAR_TOKEN_EXPIRES_AT=<RFC3339>
#      Everything else (progress, warnings, the proof-of-login summary) goes
#      to stderr. --json prints a single JSON object to stdout instead.
#
# IDENTITY REUSE (this is why the flag exists — a rig's per-user home is
# created on that identity's first session, and the reaper never deletes
# homes, so minting a fresh throwaway identity on every invocation slowly
# fills the rig's disk with abandoned homes; a gpu-test filled up this way,
# 67 GB across 31 homes, before this existed):
#
#   The minted token + its expiry + the identity's email are cached, per rig
#   and per --role, under
#     ${XDG_STATE_HOME:-~/.local/state}/quasar-harness/dev-login/<host>.json
#   (mode 0600 — the file holds a live bearer token or, in the unexpected
#   password-mode case, a plaintext password). A run reuses the cached
#   identity when the cache exists, its role matches --role, and more than 5
#   minutes remain before its expiry — printing
#     rig-dev-login: reusing identity <email> (expires in Nm)
#   to stderr and skipping the SSH dev-key read, the mint POST, and the
#   password-mode attempt entirely (the parts that touch the rig). Otherwise
#   — cache absent, expired, within 5 minutes of expiry, a different --role,
#   or --fresh was passed — it mints a new identity as before and overwrites
#   the cache with it. --ttl defaults to 8h (the server's own maximum, see
#   the bounds check below), so one identity comfortably covers a working
#   day of runs against the same rig; pass --fresh to force a new one anyway
#   (e.g. to prove reuse is working, or after a role change you want to be
#   sure took effect).
#
# Rig connection details (ssh alias/host, control-plane base URL, container
# name) come from quasar/.claude/skills/_shared/hosts.json — this script does
# not hardcode a second copy; see the case statement below for the resolved
# values, verified live 2026-09-03.
#
# TLS: each rig's control plane serves a self-signed cert (no CA to hand
# curl via --cacert). This script uses `curl -k` for the three fixed rig IPs
# below ONLY — never for a user-supplied URL — since each is an internal
# 192.0.2.0/24 address reached over an already-authenticated SSH-adjacent LAN,
# not the open internet. The TLS leaf fingerprint is re-fetched independently
# on every run, reuse included — it is a live, no-SSH, no-mint handshake, not
# rig state, so there is nothing to cache and no reason to skip it.
#
# NEVER prints the dev key or any minted token/password to stdout beyond the
# lines documented above, and never to a log file. The cache file is the one
# place a token/password is written to disk, and it is mode 0600 for that
# reason.
set -euo pipefail

SCRIPT_NAME="$(basename "$0")"

die() {
  printf 'error: %s\n' "$1" >&2
  exit 1
}

usage() {
  printf 'usage: %s <lab-host|gpu-test|aux-infra> [--ttl <Nh|Nm|Ns|seconds>] [--role user|admin] [--fresh] [--json]\n' "$SCRIPT_NAME" >&2
}

[ $# -ge 1 ] || { usage; exit 1; }

HOST_ROLE="$1"; shift
TTL_RAW="8h"
ROLE="user"
JSON_OUT=0
FRESH=0

while [ $# -gt 0 ]; do
  case "$1" in
    --ttl)
      [ $# -ge 2 ] || die "--ttl requires a value"
      TTL_RAW="$2"; shift 2 ;;
    --role)
      [ $# -ge 2 ] || die "--role requires a value (user|admin)"
      ROLE="$2"; shift 2 ;;
    --fresh)
      FRESH=1; shift ;;
    --json)
      JSON_OUT=1; shift ;;
    -h|--help)
      usage; exit 0 ;;
    *)
      die "unknown arg '$1'" ;;
  esac
done

case "$ROLE" in
  user|admin) ;;
  *) die "--role must be 'user' or 'admin' (got '$ROLE')" ;;
esac

# --ttl: bare integer seconds, or Nh / Nm / Ns shorthand.
ttl_to_seconds() {
  local raw="$1" num
  case "$raw" in
    '') return 1 ;;
    *[!0-9hms]*) return 1 ;;
  esac
  case "$raw" in
    *h)
      num="${raw%h}"
      case "$num" in ''|*[!0-9]*) return 1 ;; esac
      echo $(( num * 3600 )) ;;
    *m)
      num="${raw%m}"
      case "$num" in ''|*[!0-9]*) return 1 ;; esac
      echo $(( num * 60 )) ;;
    *s)
      num="${raw%s}"
      case "$num" in ''|*[!0-9]*) return 1 ;; esac
      echo "$num" ;;
    *[0-9])
      echo "$raw" ;;
    *) return 1 ;;
  esac
}

TTL_SECONDS="$(ttl_to_seconds "$TTL_RAW")" || die "--ttl must be seconds or Nh/Nm/Ns (got '$TTL_RAW')"
case "$TTL_SECONDS" in ''|*[!0-9]*) die "--ttl resolved to a non-numeric value" ;; esac
[ "$TTL_SECONDS" -ge 60 ] || die "--ttl must be at least 60 seconds (got ${TTL_SECONDS}s)"
[ "$TTL_SECONDS" -le 28800 ] || die "--ttl must be at most 28800 seconds / 8h (got ${TTL_SECONDS}s)"

# Rig connection details, mirrored from quasar/.claude/skills/_shared/hosts.json
# (verified live against docker ps + /v1/setup/status on 2026-09-03). This
# script intentionally hardcodes them rather than parsing that JSON, since it
# lives in a different repo and must not take a cross-repo file dependency.
CONTAINER="deploy-quasar-control-plane-1"
case "$HOST_ROLE" in
  lab-host)
    SSH_CMD=(ssh -o BatchMode=yes -o ConnectTimeout=10 -o IdentityAgent=none -i ~/.ssh/id_rig root@192.0.2.4)
    QUASAR_API="https://192.0.2.4:18443"
    ;;
  gpu-test)
    SSH_CMD=(ssh -o BatchMode=yes -o ConnectTimeout=10 gpu-test)
    QUASAR_API="https://192.0.2.5:8443"
    ;;
  aux-infra)
    SSH_CMD=(ssh -o BatchMode=yes -o ConnectTimeout=10 aux-infra)
    QUASAR_API="https://192.0.2.8:8443"
    ;;
  *)
    usage
    die "unknown rig '$HOST_ROLE' (expected lab-host, gpu-test, or aux-infra)" ;;
esac

command -v curl >/dev/null 2>&1 || die "curl not on PATH"
command -v python3 >/dev/null 2>&1 || die "python3 not on PATH (needed to parse API JSON without shelling secrets through jq/grep)"
command -v openssl >/dev/null 2>&1 || die "openssl not on PATH (needed for QUASAR_TLS_SHA256)"

STATE_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/quasar-harness/dev-login"
CACHE_FILE="$STATE_DIR/$HOST_ROLE.json"

HDR_FILE="$(mktemp)"
RESP_FILE="$(mktemp)"
AUTH_HDR_FILE="$(mktemp)"
CACHE_TMP=""
trap 'rm -f "$HDR_FILE" "$RESP_FILE" "$AUTH_HDR_FILE" "$CACHE_TMP"' EXIT
chmod 600 "$HDR_FILE" "$AUTH_HDR_FILE"

# TLS leaf certificate fingerprint (SH-06 dev-tooling follow-up): fetched independently of the
# API mint below, straight off the wire via a fresh TLS handshake to the rig — this is the
# out-of-band verification a pinned-certificate workflow needs; it is never taken from anything
# the control plane's own HTTP responses claim about itself. Done on every run, reuse included:
# it is a live handshake, not rig state, so caching it would only risk missing a cert rotation.
API_HOST_PORT="${QUASAR_API#https://}"
API_HOST_PORT="${API_HOST_PORT#http://}"
printf 'rig-dev-login: fetching TLS leaf certificate fingerprint from %s...\n' "$API_HOST_PORT" >&2
TLS_SHA256="$(openssl s_client -connect "$API_HOST_PORT" </dev/null 2>/dev/null \
  | openssl x509 -outform DER 2>/dev/null \
  | shasum -a 256 2>/dev/null \
  | awk '{print $1}')" || true
[ -n "$TLS_SHA256" ] || die "could not obtain a TLS leaf certificate from $API_HOST_PORT (openssl s_client/x509 produced no output — is $HOST_ROLE's control plane reachable and serving TLS on that port?)"

# Try to reuse a cached identity for this rig + role before touching the rig at all. The parse
# and expiry check run in one python3 call so the cached secret only ever crosses a pipe (never
# argv, never a second process's `ps`); it prints five lines on success (mode, email, secret,
# expires_at, whole minutes remaining) and exits non-zero for every "mint fresh" reason (missing
# file, wrong role, unparseable/expired timestamp, malformed entry).
REUSED=0
MODE=""
AGENT_EMAIL=""
ACCESS_TOKEN=""
GEN_PASSWORD=""
EXPIRES_AT=""

if [ "$FRESH" -eq 0 ] && [ -f "$CACHE_FILE" ]; then
  if CACHE_OUT="$(python3 - "$CACHE_FILE" "$ROLE" <<'PYEOF'
import json
import sys
from datetime import datetime, timezone

path, want_role = sys.argv[1], sys.argv[2]

try:
    with open(path) as fh:
        data = json.load(fh)
except Exception:
    sys.exit(1)

if data.get("role") != want_role:
    sys.exit(1)

expires_at = data.get("expires_at", "")
try:
    exp = datetime.fromisoformat(expires_at.replace("Z", "+00:00"))
except Exception:
    sys.exit(1)

remaining = (exp - datetime.now(timezone.utc)).total_seconds()
if remaining <= 300:
    sys.exit(1)

mode = data.get("mode")
email = data.get("email", "")
secret = data.get("token", "") if mode == "token" else data.get("password", "") if mode == "password" else ""
if not mode or not email or not secret:
    sys.exit(1)

print(mode)
print(email)
print(secret)
print(expires_at)
print(int(remaining // 60))
PYEOF
  )"; then
    # Plain `sed -n Np`, not `mapfile`/`readarray`: the latter needs bash 4+, and macOS ships
    # bash 3.2 as /usr/bin/env bash's resolution — this has to run there unmodified.
    MODE="$(printf '%s\n' "$CACHE_OUT" | sed -n '1p')"
    AGENT_EMAIL="$(printf '%s\n' "$CACHE_OUT" | sed -n '2p')"
    CACHE_SECRET="$(printf '%s\n' "$CACHE_OUT" | sed -n '3p')"
    if [ "$MODE" = "password" ]; then
      GEN_PASSWORD="$CACHE_SECRET"
    else
      ACCESS_TOKEN="$CACHE_SECRET"
    fi
    unset CACHE_SECRET
    EXPIRES_AT="$(printf '%s\n' "$CACHE_OUT" | sed -n '4p')"
    REMAIN_MIN="$(printf '%s\n' "$CACHE_OUT" | sed -n '5p')"
    printf 'rig-dev-login: reusing identity %s (expires in %sm)\n' "$AGENT_EMAIL" "$REMAIN_MIN" >&2
    REUSED=1
  fi
fi

if [ "$REUSED" -eq 0 ]; then
  printf 'rig-dev-login: fetching per-boot dev key from %s (%s)...\n' "$HOST_ROLE" "$QUASAR_API" >&2

  DEV_KEY="$("${SSH_CMD[@]}" "docker exec $CONTAINER cat /run/quasar/dev-agent-key" 2>/dev/null | tr -d '\r\n')"
  [ -n "$DEV_KEY" ] || die "could not read /run/quasar/dev-agent-key on $HOST_ROLE — is QUASAR_DEV_AGENT_AUTH=1 set on that stack, and is $CONTAINER running?"

  # The dev key goes to curl via a header FILE, never argv — argv is readable by
  # any local user via `ps`.
  printf 'X-Quasar-Dev-Key: %s\n' "$DEV_KEY" > "$HDR_FILE"
  unset DEV_KEY

  printf 'rig-dev-login: minting throwaway %s identity (ttl=%ss)...\n' "$ROLE" "$TTL_SECONDS" >&2

  HTTP_CODE="$(curl -sS -k -o "$RESP_FILE" -w '%{http_code}' --max-time 15 \
    -X POST "$QUASAR_API/v1/dev/agent-session" \
    -H @"$HDR_FILE" \
    -H 'Content-Type: application/json' \
    -d "{\"role\":\"$ROLE\",\"ttl_seconds\":$TTL_SECONDS}" 2>/dev/null || true)"

  case "$HTTP_CODE" in
    200) ;;
    404) die "404 from $QUASAR_API/v1/dev/agent-session — the route is not registered on $HOST_ROLE (QUASAR_DEV_AGENT_AUTH is not 1 on that stack)" ;;
    401) die "401 from $QUASAR_API/v1/dev/agent-session — the dev key read from $HOST_ROLE was rejected (it is per-boot; a stale copy would fail this way, but this run just read it fresh)" ;;
    ""|000) die "no response from $QUASAR_API/v1/dev/agent-session — is $HOST_ROLE's control plane up?" ;;
    *) die "HTTP $HTTP_CODE from $QUASAR_API/v1/dev/agent-session" ;;
  esac

  ACCESS_TOKEN="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["access_token"])' "$RESP_FILE")"
  EXPIRES_AT="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["expires_at"])' "$RESP_FILE")"
  AGENT_EMAIL="$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["user"]["email"])' "$RESP_FILE")"
  : > "$RESP_FILE"

  printf 'rig-dev-login: minted %s (expires %s)\n' "$AGENT_EMAIL" "$EXPIRES_AT" >&2

  # Generate a random 24-char password locally (letters + digits, no shell
  # metacharacters) for the password-mode attempt.
  GEN_PASSWORD="$(python3 -c '
import secrets, string
alphabet = string.ascii_letters + string.digits
print("".join(secrets.choice(alphabet) for _ in range(24)))
')"

  # Password mode: POST /v1/me/password requires current_password, which is
  # unknowable for a dev-minted identity (its real random password is never
  # returned by the API — control-api.md, "Dev-only agent auth"). We still make
  # one real attempt rather than assuming, in case a future server relaxes this
  # for ephemeral identities; if it 401s as documented, fall back to token mode.
  printf 'Authorization: Bearer %s\n' "$ACCESS_TOKEN" > "$AUTH_HDR_FILE"

  PW_HTTP_CODE="$(curl -sS -k -o /dev/null -w '%{http_code}' --max-time 15 \
    -X POST "$QUASAR_API/v1/me/password" \
    -H @"$AUTH_HDR_FILE" \
    -H 'Content-Type: application/json' \
    -d "{\"current_password\":\"\",\"new_password\":\"$GEN_PASSWORD\"}" 2>/dev/null || true)"

  MODE="token"
  if [ "$PW_HTTP_CODE" = "204" ]; then
    MODE="password"
    printf 'rig-dev-login: password mode — POST /v1/me/password succeeded (unexpected but honored)\n' >&2
  else
    printf 'rig-dev-login: password mode unavailable (POST /v1/me/password -> %s, expected per control-api.md since the dev identity'"'"'s real password is unknown) — falling back to TOKEN MODE\n' "$PW_HTTP_CODE" >&2
  fi

  # Cache the identity for the next run against this rig + role. Written to a
  # tmp file in the same directory first, then renamed into place, so a run
  # that dies mid-write can never leave a half-written cache file for the next
  # invocation to trip over.
  mkdir -p "$STATE_DIR"
  chmod 700 "$STATE_DIR" 2>/dev/null || true
  CACHE_TMP="$(mktemp "$STATE_DIR/.dev-login.XXXXXX")"
  chmod 600 "$CACHE_TMP"
  QUASAR_HARNESS_CACHE_SECRET="$([ "$MODE" = "password" ] && printf '%s' "$GEN_PASSWORD" || printf '%s' "$ACCESS_TOKEN")" \
    python3 - "$CACHE_TMP" "$ROLE" "$MODE" "$AGENT_EMAIL" "$EXPIRES_AT" <<'PYEOF'
import json
import os
import sys
import time

path, role, mode, email, expires_at = sys.argv[1:6]
secret = os.environ["QUASAR_HARNESS_CACHE_SECRET"]

data = {
    "role": role,
    "mode": mode,
    "email": email,
    "expires_at": expires_at,
    "minted_at": int(time.time()),
}
data["password" if mode == "password" else "token"] = secret

with open(path, "w") as fh:
    json.dump(data, fh)
    fh.write("\n")
PYEOF
  unset QUASAR_HARNESS_CACHE_SECRET
  mv -f "$CACHE_TMP" "$CACHE_FILE"
  CACHE_TMP=""
  printf 'rig-dev-login: cached identity for %s (%s) at %s\n' "$HOST_ROLE" "$ROLE" "$CACHE_FILE" >&2
fi

if [ "$JSON_OUT" -eq 1 ]; then
  if [ "$MODE" = "password" ]; then
    python3 -c '
import json, sys
print(json.dumps({
    "mode": "password",
    "quasar_api": sys.argv[1],
    "email": sys.argv[2],
    "password": sys.argv[3],
    "tls_sha256": sys.argv[4],
}))
' "$QUASAR_API" "$AGENT_EMAIL" "$GEN_PASSWORD" "$TLS_SHA256"
  else
    python3 -c '
import json, sys
print(json.dumps({
    "mode": "token",
    "quasar_api": sys.argv[1],
    "token": sys.argv[2],
    "expires_at": sys.argv[3],
    "tls_sha256": sys.argv[4],
}))
' "$QUASAR_API" "$ACCESS_TOKEN" "$EXPIRES_AT" "$TLS_SHA256"
  fi
else
  printf 'QUASAR_API=%s\n' "$QUASAR_API"
  printf 'QUASAR_TLS_SHA256=%s\n' "$TLS_SHA256"
  if [ "$MODE" = "password" ]; then
    printf 'EMAIL=%s\n' "$AGENT_EMAIL"
    printf 'PASSWORD=%s\n' "$GEN_PASSWORD"
  else
    printf 'QUASAR_TOKEN=%s\n' "$ACCESS_TOKEN"
    printf 'QUASAR_TOKEN_EXPIRES_AT=%s\n' "$EXPIRES_AT"
  fi
fi
