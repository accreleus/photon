#!/usr/bin/env python3
"""scripts/build/link-gstreamer-android.py: links libgstreamer_android.so.

    ANDROID_HOME=<sdk> scripts/build/link-gstreamer-android.py

After fetch-android-gstreamer.sh and build-openssl-android.sh. Links the archives of
docs/licenses/gstreamer-android-libraries.tsv, and no other, into one shared library for arm64, with the NDK
and the API level of scripts/build/photon-build.sh. Everything under the LGPL is in it and nothing of Photon is,
so a person can build it again, changed, and put it in the place of the one in the APK.

Writes build/android-deps/library/libgstreamer_android.so and build-record.json, which says what it was
made of. scripts/release/check-android-apk.py compares an APK with that record and with the lists.

Refused: an archive that is not the listed one, one that the linker took and the list does not name, and a listed
one of which nothing was taken.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts" / "lib"))
import elf  # noqa: E402
import gstreamer_android as lists  # noqa: E402

# From the compiler, for arithmetic that the processor has no instruction for. The NDK's, so not in the list.
COMPILER_RUNTIME = "libclang_rt.builtins-aarch64-android.a"

# What Photon calls, and the names of the plugins, by which the check sees which are in a finished library.
# `JNI_OnLoad` is not among them: the app's own library has none, so Android would find GStreamer's
# through it, and that one asks for a Java class the app does not carry.
VERSION_SCRIPT = """{
  global: gst_*; _gst_*; GST_*; g_*; glib_*;
  local: *;
};
"""


class Refused(Exception):
    pass


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def setting(name: str) -> str:
    script = (ROOT / "scripts/build/photon-build.sh").read_text()
    return re.search(rf"^{name}=(.*)$", script, re.M)[1]


def registration(archives: list[lists.Archive]) -> str:
    """The C file that registers the plugins. `gst_init` looks up `gst_init_static_plugins` by its name."""
    names = [lists.plugin(archive.name) for archive in archives if archive.kind == "plugin"]
    return "\n".join(
        ["#include <gst/gst.h>", ""]
        + [f"GST_PLUGIN_STATIC_DECLARE({name});" for name in names]
        + ["", "void gst_init_static_plugins(void);", "void gst_init_static_plugins(void) {"]
        + [f"    GST_PLUGIN_STATIC_REGISTER({name});" for name in names]
        + ["}", ""]
    )


def checked(archives: list[lists.Archive], deps: Path, openssl: dict, lock: dict) -> dict[str, str]:
    """The SHA-256 of each archive that is going to be linked, after comparing it with the list."""
    if openssl["version"] != lock["openssl"]["version"] or openssl["source_sha256"] != lock["openssl"]["sha256"]:
        raise Refused("build/android-deps/openssl is not from the locked source; run build-openssl-android.sh")
    if openssl["options"] != lock["openssl"]["options"]:
        raise Refused("build/android-deps/openssl has other options than the lock; run build-openssl-android.sh")
    found = {}
    for archive in archives:
        path = deps / archive.file
        if not path.is_file():
            raise Refused(f"{path} is missing")
        found[archive.file] = sha256(path)
        want = openssl["archives"][path.name] if archive.sha256 == "built" else archive.sha256
        if found[archive.file] != want:
            raise Refused(f"{path} is not the listed file (SHA-256 {want})")
    return found


def taken(link_map: str) -> set[str]:
    """The file names of the archives that the linker took an object from, by its map."""
    return {Path(path).name for path in re.findall(r"(\S+\.a)\(", link_map)}


def compare(took: set[str], archives: list[lists.Archive]) -> None:
    listed = {Path(archive.file).name for archive in archives}
    if extra := took - listed - {COMPILER_RUNTIME}:
        raise Refused(f"linked, but not listed: {', '.join(sorted(extra))}")
    if idle := listed - took:
        raise Refused(f"listed, but nothing of it was linked: {', '.join(sorted(idle))}")


def command(clang: Path, api: str, deps: Path, archives: list[lists.Archive], work: Path, lock: dict) -> list[str]:
    inputs: list[str] = []
    for archive in archives:
        path = str(deps / archive.file)
        inputs += ["-Wl,--whole-archive", path, "-Wl,--no-whole-archive"] if archive.link == "whole" else [path]
    system = [f"-l{name.removeprefix('lib').removesuffix('.so')}" for name in lock["library"]["needed"]]
    return [
        str(clang), f"--target=aarch64-linux-android{api}", "-shared", "-o", str(work / "unstripped.so"),
        str(work / "plugins.o"),
        f"-Wl,-soname,{lock['library']['name']}", f"-Wl,--version-script,{work / 'exports.map'}",
        "-Wl,--no-undefined", "-Wl,--gc-sections", "-Wl,-Bsymbolic", "-Wl,-z,relro", "-Wl,-z,now",
        "-Wl,-z,max-page-size=16384", "-Wl,--build-id=sha1", f"-Wl,-Map,{work / 'link.map'}",
        "-Wl,--start-group", *inputs, "-Wl,--end-group", *system,
    ]  # fmt: skip


def main() -> int:
    deps = Path(os.environ.get("PHOTON_ANDROID_DEPS", ROOT / "build/android-deps"))
    lock, archives = lists.lock(), lists.archives()
    ndk, api = setting("ANDROID_NDK"), setting("ANDROID_API")
    home = os.environ.get("ANDROID_NDK_HOME") or f"{os.environ.get('ANDROID_HOME', '')}/ndk/{ndk}"
    tools = next(iter(Path(home).glob("toolchains/llvm/prebuilt/*/bin")), None)
    if tools is None:
        raise Refused(f"no NDK {ndk} in ANDROID_HOME")
    openssl = deps / "openssl/build.json"
    if not openssl.is_file():
        raise Refused("run fetch-android-gstreamer.sh and build-openssl-android.sh first")
    sums = checked(archives, deps, json.loads(openssl.read_text()), lock)

    work = deps / "library"
    work.mkdir(parents=True, exist_ok=True)
    (work / "plugins.c").write_text(registration(archives))
    (work / "exports.map").write_text(VERSION_SCRIPT)
    include = deps / "gstreamer"
    subprocess.run(
        [tools / "clang", f"--target=aarch64-linux-android{api}", "-O2", "-fPIC", "-Wall", "-Werror",
         f"-I{include}/include/gstreamer-1.0", f"-I{include}/include/glib-2.0", f"-I{include}/lib/glib-2.0/include",
         "-c", work / "plugins.c", "-o", work / "plugins.o"],
        check=True,
    )  # fmt: skip
    subprocess.run(command(tools / "clang", api, deps, archives, work, lock), check=True)
    compare(taken((work / "link.map").read_text()), archives)

    library = work / lock["library"]["name"]
    subprocess.run([tools / "llvm-strip", "--strip-unneeded", work / "unstripped.so", "-o", library], check=True)
    needed = sorted(elf.read(library.read_bytes()).needed)
    if needed != sorted(lock["library"]["needed"]):
        raise Refused(f"the library needs {needed}, the lock says {lock['library']['needed']}")
    record = {
        "library": {"name": library.name, "sha256": sha256(library)},
        "gstreamer": {key: lock["gstreamer"][key] for key in ("version", "sha256")},
        "openssl": {key: lock["openssl"][key] for key in ("version", "sha256")},
        "ndk": ndk,
        "api": int(api),
        "archives": sums,
    }
    (work / lists.BUILD_RECORD).write_text(json.dumps(record, indent=2) + "\n")
    print(f"==> {library} ({library.stat().st_size / 1e6:.1f} MB), {len(archives)} archives")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (Refused, ValueError) as reason:
        sys.exit(f"link-gstreamer-android.py: {reason}")
