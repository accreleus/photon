#!/usr/bin/env python3
"""libnice in Photon.app signs its STUN messages whatever OpenSSL configuration the Mac has.

  scripts/release/test_macos_stun_signing.py [--probe] <Photon.app>

libnice signs each connectivity check with OpenSSL, and stops the whole process if OpenSSL cannot. OpenSSL has a
folder of Homebrew's built in and reads openssl.cnf there, which can switch its algorithms off. Photon points it
at a place in the app instead (RUNTIME_PLACES in core/src/media_gstreamer/apple.rs). The app has no file there,
which means OpenSSL's defaults; a player can put their own there.

This test copies the app's libraries and puts a folder with a name of the same length in the place of
/opt/homebrew in the copy of libcrypto. It lays out a configuration without algorithms, and lets libnice sign a
message in a process of its own: once as the libraries are, which has to fail, and once with what Photon sets.
Nothing is written to Homebrew's folder. Needs macOS and codesign.

Photon is started only with --probe: its media probe, without a window, with another value in the variable, in an
empty home folder and for five minutes at most. It has to replace that value, and to replace or remove the others of
RUNTIME_PLACES and RUNTIME_REMOVED (test_macos_runtime_paths.py tries what those do). Together the two show that this
app sets the variable and that its libnice signs with it. They do not show a connection: that takes a session with a host.

Without --probe the place is only what the source of this checkout names, and whether the app sets it is not tried.
The test then says so and ends with 3 where it would end with 0.

Exit code: 0 all is as it should be, 1 something is not, 3 nothing failed and the app itself was not tried.
"""
from __future__ import annotations

import ctypes
import hashlib
import hmac
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SOURCE = ROOT / "core/src/media_gstreamer/apple.rs"
HOMEBREW = b"/opt/homebrew"
VARIABLE = "OPENSSL_CONF"
NOT_TRIED = 3
# Only the provider that reads and writes keys: no SHA-1, no MD5, no random numbers.
NO_ALGORITHMS = "openssl_conf = init\n[init]\nproviders = providers\n[providers]\nbase = base\n[base]\nactivate = 1\n"


def places() -> dict[str, str]:
    """The variables that Photon sets, and the place of each below Photon.app/Contents."""
    table = re.search(r"const RUNTIME_PLACES: .*?= \[(.*?)\];", SOURCE.read_text(encoding="utf-8"), re.S)
    return dict(re.findall(r'\(\s*"([A-Z_]+)",\s*"([^"]+)",?\s*\)', table[1])) if table else {}


def removed() -> list[str]:
    """The variables that Photon removes."""
    table = re.search(r"const RUNTIME_REMOVED: .*?= \[(.*?)\];", SOURCE.read_text(encoding="utf-8"), re.S)
    return re.findall(r'"([A-Z_]+)"', table[1]) if table else []


# ---- in a process of its own ----------------------------------------------------------------


def sign(frameworks: Path) -> dict[str, bool]:
    """Let libnice sign two binding requests and derive a TURN key, and compare with Python's own hashes."""
    system = ctypes.CDLL(None)
    # A failed assertion ends the process with the number of the signal, and without a crash report.
    system.signal(signal.SIGABRT, ctypes.cast(system._exit, ctypes.c_void_p))
    (path,) = [p for p in frameworks.glob("libnice.*dylib") if not p.is_symlink()]
    nice = ctypes.CDLL(str(path))
    nice.stun_agent_finish_message.restype = ctypes.c_size_t
    key = b"a password of 22 bytes"
    requests, signed = [], True
    for _ in range(2):
        # StunAgent and StunMessage are smaller than this.
        agent, message = ctypes.create_string_buffer(1 << 16), ctypes.create_string_buffer(1 << 10)
        known, buffer = (ctypes.c_uint16 * 1)(0), ctypes.create_string_buffer(1500)
        nice.stun_agent_init(agent, known, 1, 1)  # STUN_COMPATIBILITY_RFC5389, short term credentials
        nice.stun_agent_init_request(agent, message, buffer, ctypes.c_size_t(1500), 1)  # STUN_BINDING
        length = nice.stun_agent_finish_message(agent, message, key, ctypes.c_size_t(len(key)))
        request = buffer.raw[:length]
        requests.append(request)
        # RFC 5389, 15.4: the attribute is last, and covers all that is before it.
        signed &= length == 44 and request[20:24] == b"\0\x08\0\x14"
        signed &= request[24:] == hmac.new(key, request[:20], "sha1").digest()
    turn = ctypes.create_string_buffer(16)
    words = [b"realm", b"user", b"password"]
    nice.stun_hash_creds(*[a for w in words for a in (w, ctypes.c_size_t(len(w)))], turn)
    return {
        "signed": signed,
        "turn": turn.raw == hashlib.md5(b"user:realm:password").digest(),
        "random": requests[0][8:20] != requests[1][8:20],
    }


# ---- the test ---------------------------------------------------------------------------------


class Runtime:
    """A copy of the app's libraries whose built-in Homebrew folder is one of this test's."""

    def __init__(self, app: Path, work: Path, homebrew: Path):
        self.homebrew, self.contents = homebrew, work / "Photon.app/Contents"
        self.frameworks = self.contents / "Frameworks"
        shutil.copytree(app / "Contents/Frameworks", self.frameworks, symlinks=True)
        (crypto,) = [p for p in self.frameworks.glob("libcrypto.*dylib") if not p.is_symlink()]
        crypto.chmod(0o755)
        crypto.write_bytes(crypto.read_bytes().replace(HOMEBREW, os.fsencode(homebrew)))
        subprocess.run(["codesign", "--force", "--sign", "-", str(crypto)], check=True, capture_output=True)
        folder = re.search(rb'OPENSSLDIR: "([^"]+)"', crypto.read_bytes())
        self.built_in = Path(os.fsdecode(folder[1])) / "openssl.cnf"
        if homebrew not in self.built_in.parents:
            sys.exit(f"ERROR: OpenSSL looks in {self.built_in.parent}, not below {os.fsdecode(HOMEBREW)}")

    def lay_out(self, *where: Path) -> None:
        """The configuration without algorithms at these places, and at no other."""
        for path in (self.built_in, self.contents / "Resources/openssl.cnf"):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.unlink(missing_ok=True)
        for path in where:
            path.write_text(NO_ALGORITHMS)

    def signs(self, exported: Path | None = None, photon: bool = False) -> bool:
        """Whether libnice signs. With `photon`, after what Photon does to the environment."""
        env = {k: v for k, v in os.environ.items() if not k.startswith(("OPENSSL_", "DYLD_"))}
        if exported:
            env[VARIABLE] = str(exported)
        if photon:
            env |= {k: str(self.contents / v) for k, v in places().items()}
        ran = subprocess.run([sys.executable, "-B", __file__, "--sign", str(self.frameworks)],
                             env=env, capture_output=True, text=True, timeout=120)
        if ran.returncode == signal.SIGABRT and "Assertion failed" in ran.stderr:
            return False
        if ran.returncode:
            sys.exit(f"ERROR: libnice did not run ({ran.returncode}): {ran.stderr[-800:]}")
        told = json.loads(ran.stdout.splitlines()[-1])
        if not all(told.values()):
            sys.exit(f"ERROR: libnice goes on with a wrong result: {told}")
        return True


def probe(app: Path) -> str:
    """What is wrong with the variables after the app's start, by what it logs; empty if nothing is."""
    if not (wanted := places()):
        return "the source names no variable"
    lines = {k: f"{k}={(app / 'Contents').resolve() / v}" for k, v in wanted.items()} | {k: f"{k} removed" for k in removed()}
    program = app / "Contents/MacOS/Photon"
    with tempfile.TemporaryDirectory(prefix="photon-stun-signing-home.") as home:
        env = {k: v for k, v in os.environ.items() if k not in ("PHOTON_DATA", "PHOTON_TIME_LIMIT_S")}
        env |= {"HOME": home, **dict.fromkeys(lines, "/nowhere")}
        # A debug build starts only when it is told whose data to use. A release build does not ask.
        if b"PHOTON_DATA" in program.read_bytes():
            env |= {"PHOTON_DATA": home, "PHOTON_TIME_LIMIT_S": "300"}
        ran = subprocess.run([str(program), "--probe-media-runtime"], capture_output=True, text=True, timeout=300, env=env)
    if ran.returncode:
        return f"it ended with {ran.returncode}: {(ran.stdout + ran.stderr)[-400:]}"
    log = (ran.stdout + ran.stderr).splitlines()
    missing = [k for k, line in lines.items() if not any(said.endswith(f"photon-gstreamer: {line}") for said in log)]
    return f"not {', '.join(missing)}" if missing else ""


def short_folder() -> Path:
    """An empty folder whose name is as long as Homebrew's, so that the paths in libcrypto keep their length."""
    base = os.environ.get("PHOTON_TEST_SHORT_FOLDER", "/tmp/")
    if (left := len(HOMEBREW) - len(base)) < 1:
        sys.exit(f"ERROR: PHOTON_TEST_SHORT_FOLDER has to be shorter than {len(HOMEBREW)} characters")
    for _ in range(100):
        folder = Path(base + "".join("abcdefghijklmnopqrstuvwxyz0123456789"[b % 36] for b in os.urandom(left)))
        try:
            folder.mkdir(mode=0o700)
            return folder
        except FileExistsError:
            continue
    sys.exit(f"ERROR: no free name in {base}")


def main() -> int:
    arguments = sys.argv[1:]
    probed = "--probe" in arguments and not arguments.remove("--probe")
    if len(arguments) != 1 or not (app := Path(arguments[0])).is_dir():
        sys.exit(f"usage: {sys.argv[0]} [--probe] <Photon.app>")
    failed = 0

    def check(ok: bool, text: str) -> None:
        nonlocal failed
        failed += not ok
        print(("ok      " if ok else "FAILED  ") + text)

    homebrew = short_folder()
    try:
        with tempfile.TemporaryDirectory(prefix="photon-stun-signing.") as work:
            runtime = Runtime(app, Path(work).resolve(), homebrew)
            check(VARIABLE in places(), f"the source names a place for {VARIABLE}")
            if probed:
                wrong = probe(app)
                check(not wrong, "this app's media probe runs, and replaces or removes other values" + (f"; {wrong}" if wrong else ""))
            runtime.lay_out()
            check(runtime.signs(), "libnice signs with no configuration at Homebrew's place")
            runtime.lay_out(runtime.built_in)
            check(not runtime.signs(), "control: with one that has no algorithms it ends the process")
            check(runtime.signs(photon=True), "with the variable at the place that the source names, it signs")
            check(runtime.signs(exported=runtime.built_in, photon=True), "also when the variable already names that file")
            if VARIABLE in places():
                runtime.lay_out(runtime.contents / places()[VARIABLE])
                check(not runtime.signs(photon=True), f"what a player puts at {places()[VARIABLE]} is used")
    finally:
        shutil.rmtree(homebrew, ignore_errors=True)
    if failed:
        print(f"==> {failed} failed")
        return 1
    if not probed:
        print("==> NOT TRIED: whether this app sets the variable (--probe starts it). Nothing else failed.")
        return NOT_TRIED
    print("==> this app sets the variable, and its libnice signs whatever OpenSSL configuration the Mac has")
    return 0


if __name__ == "__main__":
    if sys.argv[1:2] == ["--sign"]:
        print(json.dumps(sign(Path(sys.argv[2]))), flush=True)
        os._exit(0)
    sys.exit(main())
