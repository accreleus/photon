#!/usr/bin/env python3
"""scripts/build/link-gstreamer-android.py: links libgstreamer_android.so.

    ANDROID_HOME=<sdk> scripts/build/link-gstreamer-android.py [--changed]

After fetch-android-gstreamer.sh and `build-openssl.sh android-arm64 build/android-deps/openssl`. Links the archives of
docs/licenses/gstreamer-android-libraries.tsv, and no other, into one shared library for arm64, with the NDK
and the API level of scripts/build/photon-build.sh. Everything under the LGPL is in it, and of Photon only the
generated lines that register the plugins, so a person can build it again, changed, and put it in the place of the one in the APK.

Writes build/android-deps/library/libgstreamer_android.so and build-record.json, which says what it was
made of. scripts/release/check-android-apk.py compares an APK with that record and with the lists.

Refused: an archive that is not the listed one, one that the linker took and the list does not name, a listed one of
which nothing was taken, and a finished library that the check of the APK would refuse. With --changed, for a library with
changes of your own, the last is only told, and no record is written: Photon gives out no such build.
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
import gstreamer_android as lists  # noqa: E402

# From the compiler, for arithmetic that the processor has no instruction for. The NDK's, so not in the list.
COMPILER_RUNTIME = "libclang_rt.builtins-aarch64-android.a"

# What Photon calls, and the names of the plugins, by which the check sees which are in a finished library.
# `JNI_OnLoad` is not among them: the app's own library has none, so Android finds GStreamer's through it,
# and that one asks for a Java class that the app does not carry. Exported, it ended a probe app with SIGABRT
# while it loaded (Android 15 emulator, 2026-12-27).
VERSION_SCRIPT = """{
  global: gst_*; _gst_*; GST_*; g_*; glib_*;
  local: *;
};
"""


class Refused(Exception):
    pass


def sha256(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def ndk_problem(home: Path, wanted: str) -> str | None:
    """The folder may be any NDK's (ANDROID_NDK_HOME), and the build record names the wanted one."""
    properties = home / "source.properties"
    have = re.search(r"^Pkg\.Revision\s*=\s*(\S+)", properties.read_text(), re.M) if properties.is_file() else None
    return None if have and have[1] == wanted else f"{home} is NDK {have[1] if have else 'unknown'}, wanted is {wanted}"


def registration(archives: list[lists.Archive], lock: dict) -> str:
    """The C file that registers the plugins. `gst_init` looks up `gst_init_static_plugins` by its name.

    A plugin's own start function registers all it has, and so links all of it. Of the two with many elements that
    nothing here uses, the lock's are registered one by one, as a plugin of our own."""
    names = [lists.plugin(archive.name) for archive in archives if archive.kind == "plugin" and archive.link != "elements"]
    elements = lock["library"]["elements"]
    version = lock["gstreamer"]["version"]
    return "\n".join(
        ["#include <gst/gst.h>", ""]
        + [f"GST_PLUGIN_STATIC_DECLARE({name});" for name in names]
        + [f"GST_ELEMENT_REGISTER_DECLARE({name});" for name in elements]
        + ["", "static gboolean register_elements(GstPlugin *plugin) {", "    gboolean all = TRUE;"]
        + [f"    all &= GST_ELEMENT_REGISTER({name}, plugin);" for name in elements]
        + ["    return all;", "}", "", "void gst_init_static_plugins(void);", "void gst_init_static_plugins(void) {"]
        + [f"    GST_PLUGIN_STATIC_REGISTER({name});" for name in names]
        + ['    gst_plugin_register_static(GST_VERSION_MAJOR, GST_VERSION_MINOR, "photonelements",']
        + [f'        "Elements of the rtp and videoparsersbad plugins", register_elements, "{version}", "LGPL",']
        + ['        "gst-plugins-good, gst-plugins-bad", "GStreamer", "https://gstreamer.freedesktop.org");', "}", ""]
    )


def checked(archives: list[lists.Archive], deps: Path, openssl: dict, lock: dict, api: str, ndk: str) -> dict[str, str]:
    """The SHA-256 of each archive that is going to be linked, after comparing it with the list."""
    if (openssl.get("version"), openssl.get("source_sha256")) != (lock["openssl"]["version"], lock["openssl"]["sha256"]):
        raise Refused("build/android-deps/openssl is not from the locked source; run build-openssl.sh")
    if openssl.get("options") != lock["openssl"]["options"]:
        raise Refused("build/android-deps/openssl has other options than the lock; run build-openssl.sh")
    if (openssl.get("target"), openssl.get("lowest_system")) != (lists.TARGET, api):
        raise Refused(f"build/android-deps/openssl is not for {lists.TARGET} from API {api} on; run build-openssl.sh")
    if openssl.get("toolkit") != f"NDK {ndk}":
        raise Refused(f"build/android-deps/openssl was not made with NDK {ndk}; run build-openssl.sh")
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
    """The archives that the linker took an object from, by its map."""
    return set(re.findall(r"^\s*[0-9a-f]+\s+[0-9a-f]+\s+[0-9a-f]+\s+\d+\s+(/.+\.a)\(", link_map, re.M))


def compare(took: set[str], deps: Path, ndk: Path, archives: list[lists.Archive]) -> None:
    listed = {str(deps / archive.file) for archive in archives}
    extra = took - listed
    extra -= {path for path in extra if path.startswith(f"{ndk}/") and Path(path).name == COMPILER_RUNTIME}
    if extra:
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
        "-Wl,--no-undefined", "-Wl,--gc-sections", "-Wl,-Bsymbolic",
        f"-Wl,-z,max-page-size={lists.PAGE}", f"-Wl,-Map,{work / 'link.map'}",
        # Nothing calls it, and without it the library would not say which OpenSSL it has.
        "-Wl,-u,OpenSSL_version", *inputs, *system,
    ]  # fmt: skip


def main(arguments: list[str]) -> int:
    if arguments not in ([], ["--changed"]):
        raise Refused("usage: link-gstreamer-android.py [--changed]")
    deps = Path(os.environ.get("PHOTON_ANDROID_DEPS", ROOT / "build/android-deps")).resolve()
    lock, archives = lists.lock(), lists.archives()
    ndk, api = lists.setting("ANDROID_NDK"), lists.setting("ANDROID_API")
    home = os.environ.get("ANDROID_NDK_HOME") or f"{os.environ.get('ANDROID_HOME', '')}/ndk/{ndk}"
    tools = next(iter(Path(home).resolve().glob("toolchains/llvm/prebuilt/*/bin")), None)
    if tools is None:
        raise Refused(f"no NDK {ndk} in ANDROID_HOME")
    if problem := ndk_problem(Path(home), ndk):
        raise Refused(problem)
    openssl = deps / "openssl/build.json"
    if not openssl.is_file():
        raise Refused("run fetch-android-gstreamer.sh and build-openssl.sh first")
    sums = checked(archives, deps, json.loads(openssl.read_text()), lock, api, ndk)

    work = deps / "library"
    work.mkdir(parents=True, exist_ok=True)
    (work / "plugins.c").write_text(registration(archives, lock))
    (work / "exports.map").write_text(VERSION_SCRIPT)
    include = deps / "gstreamer"
    subprocess.run(
        [tools / "clang", f"--target=aarch64-linux-android{api}", "-O2", "-fPIC", "-Wall", "-Werror",
         f"-I{include}/include/gstreamer-1.0", f"-I{include}/include/glib-2.0", f"-I{include}/lib/glib-2.0/include",
         "-c", work / "plugins.c", "-o", work / "plugins.o"],
        check=True,
    )  # fmt: skip
    subprocess.run(command(tools / "clang", api, deps, archives, work, lock), check=True)
    compare(taken((work / "link.map").read_text()), deps, Path(home).resolve(), archives)

    library = work / lock["library"]["name"]
    subprocess.run([tools / "llvm-strip", "--strip-unneeded", work / "unstripped.so", "-o", library], check=True)
    problems = lists.library_problems(library.read_bytes(), lock, archives)
    (work / lists.BUILD_RECORD).unlink(missing_ok=True)
    if problems and not arguments:
        raise Refused("the finished library is not as the lists say:\n  " + "\n  ".join(problems))
    if arguments:
        print("\n  ".join([f"==> {library}, without a build record. Not as Photon's lists say:", *(problems or ["nothing"])]))
        return 0
    record = {
        "library": {"name": library.name, "sha256": sha256(library)},
        "gstreamer": {key: lock["gstreamer"][key] for key in ("version", "sha256")},
        "openssl": lists.openssl_made(lock),
        "ndk": ndk,
        "api": int(api),
        "elements": lock["library"]["elements"],
        "archives": sums,
    }
    (work / lists.BUILD_RECORD).write_text(json.dumps(record, indent=2) + "\n")
    print(f"==> {library} ({library.stat().st_size / 1e6:.1f} MB), {len(archives)} archives")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main(sys.argv[1:]))
    except (Refused, ValueError) as reason:
        sys.exit(f"link-gstreamer-android.py: {reason}")
