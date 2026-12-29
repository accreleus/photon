#!/usr/bin/env python3
"""The libraries in Photon.app look for modules and configuration in the app, not where Homebrew built them.

  scripts/release/test_macos_runtime_paths.py <Photon.app>

libgio has a folder for modules built in, and OpenSSL one with its configuration, both of Homebrew's. Photon points
each at a place in the app instead, with the variables of RUNTIME_PLACES in core/src/media_gstreamer/apple.rs, and
removes those of RUNTIME_REMOVED, which add a folder. The app has nothing there, which means each library's defaults;
a player can put their own there.

This test copies the libraries and puts a folder with a name of the same length in the place of /opt/homebrew in the
copies. There it lays out what must not be used, and then uses the libraries in processes of its own, once as they are
and once with Photon's variables. The first shows that the test would notice; the second is the test. Nothing is
written to Homebrew's folder. Needs macOS and codesign.

Photon is not started. That the app sets the variables is tried by test_macos_stun_signing.py --probe.
"""
from __future__ import annotations

import ctypes
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from test_macos_stun_signing import HOMEBREW, places, removed, short_folder


# ---- in a process of its own ----------------------------------------------------------------


def use(case: str, frameworks: Path) -> dict:
    """What a library does, and every library that is loaded meanwhile."""
    loaded: list[str] = []
    system = ctypes.CDLL(None)

    class Info(ctypes.Structure):
        _fields_ = [("name", ctypes.c_char_p), ("base", ctypes.c_void_p), ("symbol", ctypes.c_char_p), ("address", ctypes.c_void_p)]

    @ctypes.CFUNCTYPE(None, ctypes.c_void_p, ctypes.c_ssize_t)
    def added(header, _slide):
        info = Info()
        if system.dladdr(ctypes.c_void_p(header), ctypes.byref(info)) and info.name:
            loaded.append(os.path.realpath(info.name.decode()))

    system._dyld_register_func_for_add_image(added)

    def library(name: str) -> ctypes.CDLL:
        (path,) = [p for p in frameworks.glob(f"{name}.*dylib") if not p.is_symlink()]
        return ctypes.CDLL(str(path))

    answer: object = None
    library_of = case.split(",")[0]
    if library_of == "gio":
        gio = library("libgio-2.0")
        gio.g_resolver_get_default.restype = ctypes.c_void_p
        gio.g_resolver_lookup_by_name.restype = ctypes.c_void_p
        # A name that no server has: only the way there matters.
        for name in (b"photon.invalid", b"localhost"):
            answer = bool(gio.g_resolver_lookup_by_name(ctypes.c_void_p(gio.g_resolver_get_default()), name, None, None))
    elif library_of == "openssl":
        ssl = library("libssl")
        ssl.DTLS_method.restype = ssl.SSL_CTX_new.restype = ctypes.c_void_p
        answer = bool(ssl.SSL_CTX_new(ctypes.c_void_p(ssl.DTLS_method())))
    return {"answer": answer, "loaded": loaded}


# ---- the test ---------------------------------------------------------------------------------


class Runtime:
    """A copy of the app's libraries whose built-in Homebrew folder is one of this test's."""

    def __init__(self, app: Path, work: Path, homebrew: Path):
        self.homebrew, self.contents = homebrew, work / "Photon.app/Contents"
        self.frameworks = self.contents / "Frameworks"
        shutil.copytree(app / "Contents/Frameworks", self.frameworks, symlinks=True)
        self.module = work / "module.dylib"  # any library will do: that it is loaded is what counts
        shutil.copy(next(self.frameworks.glob("libXau.*dylib")), self.module)
        name, self.changed = os.fsencode(homebrew), []
        for path in sorted(self.frameworks.iterdir()):
            if path.is_symlink() or HOMEBREW not in (data := path.read_bytes()):
                continue
            path.chmod(0o755)
            path.write_bytes(data.replace(HOMEBREW, name))
            subprocess.run(["codesign", "--force", "--sign", "-", str(path)], check=True, capture_output=True)
            self.changed.append(path.name)
        self.openssl = next(re.finditer(rb'OPENSSLDIR: "([^"]+)"', next(self.frameworks.glob("libcrypto.*dylib")).read_bytes()))[1]

    def clear(self) -> None:
        for folder in (self.homebrew, self.contents / "PlugIns", self.contents / "Resources"):
            shutil.rmtree(folder, ignore_errors=True)
        self.homebrew.mkdir()

    def lay_out(self, case: str, where: Path) -> None:
        """The file or folder that a library must not find at a place of Homebrew's."""
        what = CASES[case]
        where.parent.mkdir(parents=True, exist_ok=True)
        if what.startswith("GIO_"):
            where.mkdir()
            shutil.copy(self.module, where / "libother.so")
        else:
            # Homebrew's own file has config_diagnostics = 1 too: then an error in it is an error of OpenSSL.
            where.write_text(f"config_diagnostics = {int(case == 'openssl, broken file')}\nopenssl_conf = init\n[init]\nproviders = providers\n"
                             f"[providers]\nother = other\n[other]\nmodule = {self.module}\nactivate = 1\n")

    def built_in(self, variable: str) -> Path:
        return {"GIO_MODULE_DIR": self.homebrew / "lib/gio/modules",
                "GIO_EXTRA_MODULES": self.homebrew / "elsewhere",
                "OPENSSL_CONF": Path(os.fsdecode(self.openssl)) / "openssl.cnf"}[variable]

    def run(self, case: str, photon: bool) -> dict:
        """What `use` tells. With `photon`, after what Photon does."""
        env = {k: v for k, v in os.environ.items() if not k.startswith(("GIO_", "OPENSSL_", "DYLD_"))}
        if CASES[case] == "GIO_EXTRA_MODULES":
            env["GIO_EXTRA_MODULES"] = str(self.built_in("GIO_EXTRA_MODULES"))
        if photon:
            env = {k: v for k, v in env.items() if k not in removed()} | {k: str(self.contents / v) for k, v in places().items()}
        ran = subprocess.run([sys.executable, "-B", __file__, "--use", case, str(self.frameworks)],
                             env=env, capture_output=True, text=True, timeout=120)
        lines = [line for line in ran.stdout.splitlines() if line.startswith("{")]
        if ran.returncode == 0 and lines:
            return json.loads(lines[-1])
        sys.exit(f"ERROR: {case} did not run ({ran.returncode}): {ran.stderr[-800:]}")

    def found(self, told: dict) -> bool:
        """Whether something was read from, or loaded because of, what `lay_out` put there."""
        if told["answer"] is False:
            return True
        return any(name.endswith("/libother.so") or name == str(self.module.resolve()) for name in told["loaded"])


CASES = {"gio": "GIO_MODULE_DIR", "gio, second folder": "GIO_EXTRA_MODULES", "openssl, module": "OPENSSL_CONF",
         "openssl, broken file": "OPENSSL_CONF"}
DONE = {
    "gio": "looking up a host name uses Homebrew's folder",
    "gio, second folder": "looking up a host name uses the folder in GIO_EXTRA_MODULES",
    "openssl, module": "making a DTLS context uses what Homebrew's openssl.cnf names",
    "openssl, broken file": "with an error in Homebrew's openssl.cnf there is no DTLS context",
}


def main() -> int:
    if len(sys.argv) != 2 or not (app := Path(sys.argv[1])).is_dir():
        sys.exit(f"usage: {sys.argv[0]} <Photon.app>")
    failed = 0

    def check(ok: bool, text: str) -> None:
        nonlocal failed
        failed += not ok
        print(("ok      " if ok else "FAILED  ") + text)

    photons = places()
    homebrew = short_folder()
    try:
        with tempfile.TemporaryDirectory(prefix="photon-runtime-paths.") as work:
            runtime = Runtime(app, Path(work).resolve(), homebrew)
            print(f"==> {len(runtime.changed)} libraries have a folder of Homebrew's built in")
            known = sorted(set(CASES.values()))
            check(sorted([*photons, *removed()]) == known, f"Photon sets or removes {', '.join(known)}")
            for case, variable in CASES.items():
                runtime.clear()
                told = runtime.run(case, photon=False)
                check(told["answer"] and not runtime.found(told),
                      f"{case}: works with nothing at Homebrew's place")
                runtime.lay_out(case, runtime.built_in(variable))
                check(runtime.found(runtime.run(case, photon=False)), f"{case}: control: {DONE[case]}")
                told = runtime.run(case, photon=True)
                check(told["answer"] and not runtime.found(told),
                      f"{case}: after what Photon sets, it does not, and the library works without a file in the app")
                if variable in photons:
                    runtime.clear()
                    runtime.lay_out(case, runtime.contents / photons[variable])
                    check(runtime.found(runtime.run(case, photon=True)), f"{case}: what a player puts at {photons[variable]} is used")
    finally:
        shutil.rmtree(homebrew, ignore_errors=True)
    print(f"==> {failed} failed" if failed else "==> the runtime reads its modules and configuration in the app only")
    return bool(failed)


if __name__ == "__main__":
    if sys.argv[1:2] == ["--use"]:
        print(json.dumps(use(sys.argv[2], Path(sys.argv[3]))), flush=True)
        os._exit(0)
    sys.exit(main())
