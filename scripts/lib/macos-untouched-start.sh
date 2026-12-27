#!/usr/bin/env bash
# Sourced, not executed: what a finished Photon.app answers on its command line without touching
# anything. Used by scripts/build/photon-macos-app.sh, for a dev and a release bundle.
#
# Measured, not read from the code: the program runs in a macOS sandbox that kills it as soon as it
# reads below the account's home folder or its own HOME, writes a file, connects, starts another
# process, or asks for the keychain, the window server, the clipboard or the settings service. The rules
# are those of shells/photon/tests/whose_data.rs, which has the debug program's part: keep them the same.

UNTOUCHED_FILES='(deny file-read* (subpath (param "ACCOUNT")) (subpath (param "HOME")) (with send-signal SIGKILL))
(allow file-read* (subpath (param "PROGRAMS")) (literal (param "ENCODING")))
(allow file-read-metadata (path-ancestors (param "PROGRAMS")))
(deny file-write* (subpath "/") (with send-signal SIGKILL))
(allow file-write* (literal "/dev/null") (literal "/dev/dtracehelper"))
(deny network* (with send-signal SIGKILL))
(deny process-fork (with send-signal SIGKILL))'
UNTOUCHED_SERVICES='(deny mach-lookup
  (global-name "com.apple.SecurityServer")
  (global-name-regex #"^com\.apple\.(sec|trustd|windowserver|pasteboard|cfprefsd|coreservices|CoreServices)")
  (with send-signal SIGKILL))'

untouched_account() { (cd "$(/usr/bin/perl -e 'print((getpwuid($<))[7])')" && pwd -P); }

# untouched_start <folder it may read> <empty home folder> <program> [args…]
# What the program says, and its status: 137 when the sandbox killed it. For 30 seconds at most.
untouched_start() {
    local programs="$1" home="$2" account rules
    shift 2
    account="$(untouched_account)"
    rules="(version 1)(allow default)$UNTOUCHED_FILES$UNTOUCHED_SERVICES"
    # In a shell of its own, which keeps its "Killed" to itself.
    (
        cd / || exit 1
        env -i "HOME=$home" PATH=/usr/bin:/bin /usr/bin/perl -e 'alarm shift; exec @ARGV or die' 30 \
            /usr/bin/sandbox-exec -D "ACCOUNT=$account" -D "HOME=$home" -D "PROGRAMS=$programs" \
            -D "ENCODING=$account/.CFUserTextEncoding" -p "$rules" "$@" 2>&1 </dev/null
        exit $?
    ) 2>/dev/null
}

# untouched_answer <app> <scratch folder> <status> <text> [args…]: Photon's answer to these arguments.
untouched_answer() {
    local app="$1" home="$2/untouched" expected="$3" text="$4" said code=0
    shift 4
    said="$(untouched_start "$app" "$home" "$app/Contents/MacOS/Photon" "$@")" || code=$?
    if [[ "$code" != "$expected" || "$said" != "$text" ]]; then
        echo "ERROR: Photon $*: status $code, expected $expected (137: it touched something)" >&2
        echo "    it said:  $said" >&2
        echo "    expected: $text" >&2
        return 1
    fi
    echo "    Photon $*: $said (status $code, nothing touched)"
}

# untouched_kills <program> [args…]: the sandbox of `untouched_answers` ends this one.
untouched_kills() {
    local code=0
    untouched_start "$app" "$scratch/untouched" "$@" >/dev/null || code=$?
    [[ "$code" == 137 ]] && return 0
    echo "ERROR: the sandbox lets this pass (status $code): $*" >&2
    return 1
}

# untouched_answers <Photon.app> <version> <scratch folder>
untouched_answers() {
    local app scratch version="$2" said
    app="$(cd "$1" && pwd -P)" scratch="$(cd "$3" && pwd -P)"
    mkdir "$scratch/untouched"
    # Programs of macOS's own stand in first: without them, an answer in a sandbox that stops nothing
    # would pass too.
    said="$(untouched_start "$app" "$scratch/untouched" /bin/echo ready)" || true
    if [[ "$said" != ready ]]; then
        echo "ERROR: the sandbox did not start a program: $said" >&2
        echo "    macOS puts no sandbox inside another: run this script outside of yours" >&2
        return 1
    fi
    untouched_kills /bin/ls "$scratch/untouched" || return 1
    untouched_kills /bin/ls "$(untouched_account)" || return 1
    untouched_kills /usr/bin/touch "$scratch/written" || return 1
    untouched_kills /usr/bin/nc -z 127.0.0.1 9 || return 1
    untouched_kills /usr/bin/time /bin/echo || return 1
    # The rules about files would end this one before it asks for the keychain, so here without them.
    # The window server, the clipboard and the settings service have no stand-in.
    UNTOUCHED_FILES="" untouched_kills /usr/bin/security find-generic-password -s nobody.has.this || return 1
    untouched_answer "$app" "$scratch" 0 "photon $version" --version || return 1
    untouched_answer "$app" "$scratch" 2 "photon: not started: unknown argument: --no-such-argument;\
 it knows --launch <app-id> [--server <saved-server-id>], --launch-file <path>, and --version alone" \
        --no-such-argument || return 1
}
