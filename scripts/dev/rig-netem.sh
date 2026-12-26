#!/usr/bin/env bash
# Apply, clear, or inspect network impairment on a Quasar rig, for the NCR-17 matrix (#69).
#
#   scripts/dev/rig-netem.sh apply <condition>
#   scripts/dev/rig-netem.sh clear
#   scripts/dev/rig-netem.sh status
#
# ## Why this shapes UDP to one client, not the interface
#
# The node agent runs on host networking. A flat `netem` on the NIC would also shape the control
# plane, Postgres, and the SSH session running these very commands — so a launch would start
# failing for non-network reasons, and the run would be measuring the harness's own network.
#
# The obvious narrowing is a media UDP port range, and this deployment does not have one: the agent
# is `network_mode: host` for ICE hole-punching and libnice picks ephemeral ports, with no
# `ICE_*_PORT_MIN/MAX` configured anywhere in `deploy/`. So the filter is `udp` **to the client's
# address** instead, which is both available and more precise: every media packet for this run
# matches it, and nothing else does. The control plane (HTTPS/WSS), Postgres and this SSH session
# are all TCP and are untouched by construction rather than by choosing the right ports.
#
# ## Why it is idempotent, and why `clear` is unconditional
#
# Leaving netem on a shared rig is the worst outcome this script can produce: the next row inherits
# it, the next person's run is silently wrong, and nothing in their evidence says so. So `clear`
# deletes the qdisc whether or not this script believes it created one, `apply` clears before it
# applies, and a trap on `EXIT INT TERM HUP` clears on any abnormal exit — the signals as well as
# the exit, because a Ctrl-C or a dropped SSH session is exactly when a rig gets left shaped. The
# only way to leave shaping in place is a successful `apply`, which is the one case where it is
# intended.
#
# ## Verification is part of the contract
#
# `apply` and `clear` both re-read `tc qdisc show` afterwards and fail if the state is not what was
# asked for. The matrix records `network_applied` / `network_cleared` from that read-back rather
# than from this script's exit code, because "the command returned 0" and "the kernel is shaping"
# are different claims.

set -euo pipefail

RIG_HOST="${RIG_HOST:-192.0.2.4}"
RIG_USER="${RIG_USER:-root}"
RIG_KEY="${RIG_KEY:-$HOME/.ssh/id_rig}"
# The client whose media is shaped. Discovered from the SSH connection rather than configured:
# the box running this script *is* the client, so asking the rig who connected is the one answer
# that cannot disagree with reality.
CLIENT_IP="${CLIENT_IP:-}"

usage() {
  cat <<'USAGE'
usage: rig-netem.sh <verb> [args]

  apply <condition>   shape the rig's media UDP egress for one matrix condition
  clear               remove all shaping, unconditionally (always safe)
  status              show the current qdisc and filter state
  discover            print the egress interface and the client address that will be shaped

conditions (matching quasar-harness impaired --plan):
  clean loss1 loss3 rtt50 jitter30 loss2-jitter40 combined-floor blackout2s

environment:
  RIG_HOST (default 192.0.2.4)  RIG_USER (default root)  RIG_KEY (default ~/.ssh/id_rig)
  CLIENT_IP                          override the discovered client address (the interface is
                                     then resolved from it)
  DRY_RUN=1                          print the tc commands without running them
USAGE
}

# One ssh invocation shape, so the flags cannot drift between call sites. `BatchMode` and
# `IdentityAgent=none` keep this non-interactive: a prompt here would hang a run rather than fail it.
rig() {
  if [ "${DRY_RUN:-0}" = "1" ]; then
    printf 'DRY_RUN ssh %s@%s -- %s\n' "$RIG_USER" "$RIG_HOST" "$*"
    return 0
  fi
  ssh -o BatchMode=yes -o IdentityAgent=none -o ConnectTimeout=10 \
    -i "$RIG_KEY" "$RIG_USER@$RIG_HOST" -- "$@"
}

# The interface that routes to `$1`, which is the path that client's media takes.
#
# Takes the client rather than reading a `LOCAL_IP` of its own: the interface and the filter must
# describe the same host, and two independent guesses at "who is the client" can disagree — which
# would shape one interface while filtering for an address that does not route over it, and
# quietly produce a matrix of unimpaired rows.
#
# Under DRY_RUN there is no rig to ask, so a placeholder stands in: the point of a dry run is to
# read the `tc` commands, and threading the *printed* ssh invocation through as an interface name
# would make every one of them unreadable.
egress_interface() {
  local client="$1"
  if [ "${DRY_RUN:-0}" = "1" ]; then
    printf '%s\n' "${DRY_RUN_IFACE:-eth0}"
    return 0
  fi
  rig "ip -o route get $client | sed -n 's/.* dev \\([^ ]*\\).*/\\1/p' | head -1"
}

# The client address to shape: whoever is on the other end of this SSH connection.
#
# Refuses rather than guessing. A wrong or empty address here would either shape nothing (and
# produce a whole matrix of unimpaired rows that look measured) or shape the wrong host.
discover_client() {
  if [ -n "$CLIENT_IP" ]; then
    printf '%s\n' "$CLIENT_IP"
    return 0
  fi
  if [ "${DRY_RUN:-0}" = "1" ]; then
    printf '%s\n' "${DRY_RUN_CLIENT:-10.0.0.2}"
    return 0
  fi
  local ip
  # `$SSH_CLIENT` must expand on the *rig*, so the escape is deliberate; the field is split here
  # rather than remotely to keep the quoting one level deep instead of three.
  ip="$(rig "echo \$SSH_CLIENT" | awk '{print $1}' | tr -d '\r')"
  if ! grep -qE '^[0-9]{1,3}(\.[0-9]{1,3}){3}$' <<<"$ip"; then
    echo "rig-netem: could not determine the client address from the rig (got '$ip')." >&2
    echo "rig-netem: set CLIENT_IP explicitly. Shaping with no address would leave every row" >&2
    echo "rig-netem: unimpaired while looking measured, which is worse than failing here." >&2
    return 1
  fi
  printf '%s\n' "$ip"
}

# netem arguments per condition. These mirror `Condition::profile()` in
# `harness/src/impaired.rs`; the two are checked against each other by
# `every_condition_has_a_netem_recipe` there.
netem_args() {
  case "$1" in
    clean)          printf '' ;;
    loss1)          printf 'loss 1%%' ;;
    loss3)          printf 'loss 3%%' ;;
    rtt50)          printf 'delay 50ms' ;;
    jitter30)       printf 'delay 0ms 30ms distribution normal' ;;
    loss2-jitter40) printf 'delay 0ms 40ms distribution normal loss 2%%' ;;
    combined-floor) printf 'delay 80ms 20ms distribution normal loss 2%%' ;;
    blackout2s)     printf 'loss 100%%' ;;
    *) echo "rig-netem: unknown condition '$1'" >&2; return 1 ;;
  esac
}

# The delay figures are the **full** RTT, not half of it.
#
# Halving would be right for a symmetric impairment applied to both directions. This shapes the
# rig's *egress only*, so a packet crosses the shaped path once per round trip and the added delay
# lands once: `delay 50ms` on egress produces a 50 ms RTT increase, not 100 ms. Halving it here
# would have made every latency row measure half the condition it claimed.

clear_shaping() {
  local iface="$1"
  echo "==> clearing shaping on $iface"
  # `|| true` on each: `clear` must succeed on a rig that has no qdisc, so that it is safe to run
  # at any time — including from the trap, on a path where nothing was ever applied.
  rig "tc qdisc del dev $iface clsact 2>/dev/null || true"
  rig "tc qdisc del dev $iface root 2>/dev/null || true"
}

verify_clear() {
  local iface="$1"
  local state
  state="$(rig "tc qdisc show dev $iface")"
  # `prio` is in the list because it is what this script installs as the *root*: a run that died
  # between adding the root and adding the netem child leaves a prio qdisc with no netem under it,
  # which greps clean for "netem" while still being shaping this script put there.
  #
  # Anchored on the `qdisc <kind>` field rather than matched loosely. A bare `prio` also matches
  # the word `priomap`, which appears in the output of the perfectly clean `pfifo_fast` that most
  # NICs carry by default -- so the loose version reported every normal interface as still shaped
  # and failed `clear` on a rig that had nothing wrong with it.
  #
  # `case`, not `grep <<<`: bash 3.2 writes a temporary file for that, and where it cannot, grep
  # never runs and the rig would count as clear. Every interface has a qdisc, so an answer that
  # names none is no answer.
  if [ "${DRY_RUN:-0}" != "1" ]; then
    case "$state" in
      *'qdisc netem '*|*'qdisc htb '*|*'qdisc prio '*)
        echo "rig-netem: FAILED to clear — shaping is still present on $iface:" >&2
        printf '%s\n' "$state" >&2
        return 1
        ;;
      *'qdisc '*) ;;
      *)
        echo "rig-netem: FAILED to verify — the rig names no qdisc on $iface (got '$state')" >&2
        return 1
        ;;
    esac
  fi
  echo "==> verified clear: $(printf '%s' "$state" | head -1)"
}

trap_clear() {
  # Only meaningful once the interface is known; before that there is nothing to clear.
  if [ -n "${IFACE:-}" ] && [ "${APPLIED_OK:-0}" != "1" ]; then
    echo "==> abnormal exit: clearing shaping so the rig is not left impaired" >&2
    clear_shaping "$IFACE" || true
  fi
}

main() {
  local verb="${1:-}"
  case "$verb" in
    -h|--help|help|"") usage; return 0 ;;
  esac

  # Client first, then the interface that routes to it: the filter and the qdisc have to be about
  # the same host, and resolving the interface before knowing the client meant guessing twice.
  CLIENT="$(discover_client)" || return 1
  IFACE="$(egress_interface "$CLIENT")"
  if [ -z "$IFACE" ]; then
    echo "rig-netem: could not determine the egress interface to $CLIENT" >&2
    return 1
  fi
  # INT/TERM/HUP as well as EXIT: a Ctrl-C or a dropped SSH session is exactly when the rig is
  # most likely to be left shaped, and `trap ... EXIT` alone does not fire for all of them.
  trap trap_clear EXIT INT TERM HUP

  case "$verb" in
    discover)
      echo "interface: $IFACE"
      echo "client: $CLIENT"
      echo "filter: ip_proto udp dst_ip $CLIENT (TCP control plane untouched)"
      APPLIED_OK=1
      ;;
    status)
      echo "==> qdisc on $IFACE"
      rig "tc -s qdisc show dev $IFACE"
      echo "==> filters on $IFACE"
      rig "tc filter show dev $IFACE egress 2>/dev/null || true"
      APPLIED_OK=1
      ;;
    clear)
      clear_shaping "$IFACE"
      verify_clear "$IFACE"
      APPLIED_OK=1
      ;;
    apply)
      local condition="${2:-}"
      [ -n "$condition" ] || { echo "rig-netem: apply needs a condition" >&2; usage >&2; return 1; }
      local args
      args="$(netem_args "$condition")"

      echo "==> $condition on $IFACE, udp to $CLIENT"

      # Always start from clean: applying over an existing qdisc is how two conditions end up
      # stacked and the row measures a link nobody described.
      clear_shaping "$IFACE"

      if [ -z "$args" ]; then
        echo "==> clean: no shaping applied (this is the control row)"
        verify_clear "$IFACE"
        APPLIED_OK=1
        return 0
      fi

      # The priomap is the load-bearing part. `prio`'s default map routes by skb priority, and
      # SSH sets IPTOS_LOWDELAY — which maps to band 0, the same band the netem child hangs off.
      # Under `blackout2s` (100% loss) that would drop the SSH session carrying these very
      # commands, so the trap could not run and the rig would stay blacked out until someone
      # walked to it.
      #
      # Every priority is therefore mapped to band 2, which has no netem on it: nothing reaches
      # the shaped band except what the filter below explicitly puts there.
      rig "tc qdisc add dev $IFACE root handle 1: prio bands 3 priomap 2 2 2 2 2 2 2 2 2 2 2 2 2 2 2 2"
      rig "tc qdisc add dev $IFACE parent 1:1 handle 10: netem $args"
      rig "tc filter add dev $IFACE protocol ip parent 1: prio 1 flower ip_proto udp dst_ip $CLIENT flowid 1:1"

      # Read back before anything branches on the condition. The blackout used to skip straight
      # to its `sleep`, so a blackout whose `tc` commands silently did nothing would have slept
      # two seconds over an unshaped link and reported a clean recovery from an outage that never
      # happened -- the one row where a false pass is indistinguishable from a real one.
      echo "==> applied; reading back"
      local state
      state="$(rig "tc -s qdisc show dev $IFACE")"
      printf '%s\n' "$state"
      if [ "${DRY_RUN:-0}" != "1" ] && ! grep -q netem <<<"$state"; then
        echo "rig-netem: FAILED to apply — no netem qdisc after the commands above" >&2
        return 1
      fi

      # `blackout2s` is an *outage*, not a steady state: 2 seconds of total loss, then the link
      # returns and the session's reconnect path is what the row measures. Holding 100% loss for a
      # whole run would measure a permanently dead link instead, and the row would never observe a
      # recovery to judge.
      if [ "$condition" = "blackout2s" ]; then
        echo "==> blackout: holding 100% loss for 2 s"
        sleep 2
        clear_shaping "$IFACE"
        verify_clear "$IFACE"
        APPLIED_OK=1
        echo "==> blackout over; the link is back and the run should now recover"
        return 0
      fi

      APPLIED_OK=1
      echo "==> $condition is live. Run the rung, then: scripts/dev/rig-netem.sh clear"
      ;;
    *)
      echo "rig-netem: unknown verb '$verb'" >&2
      usage >&2
      return 1
      ;;
  esac
}

main "$@"
