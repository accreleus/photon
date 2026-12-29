#!/usr/bin/env python3
"""The licence that each GStreamer plugin in Photon.app gives for itself is one of those that the app may have.

  scripts/release/plugin_licences.py <Photon.app>

The SBOM has one licence for a whole package, and a GStreamer package has plugins under several. Each plugin has
its own in the description that GStreamer reads (GstPluginDesc), which also has the name of the source it is from.
This script loads each library in Contents/PlugIns/gstreamer and asks for it; no plugin is started, and neither is
Photon. A licence that is not in ALLOWED, a library that does not load or has no description, and an app without
plugins end it with 1. check-macos-bundle-licences.sh runs it. Needs macOS on the processor of the app.
"""
from __future__ import annotations

import ctypes
import sys
from pathlib import Path

# As plugins write them. GStreamer takes "GPL", "QPL", "Proprietary" and others too, and "unknown" for the rest.
ALLOWED = ("LGPL", "MPL", "MPL-2.0", "BSD", "MIT/X11", "MIT", "Apache-2.0")


class Description(ctypes.Structure):
    """GstPluginDesc of GStreamer 1.x (gst/gstplugin.h), as far as `source`."""

    _fields_ = [
        ("major", ctypes.c_int),
        ("minor", ctypes.c_int),
        ("name", ctypes.c_char_p),
        ("description", ctypes.c_char_p),
        ("init", ctypes.c_void_p),
        ("version", ctypes.c_char_p),
        ("license", ctypes.c_char_p),
        ("source", ctypes.c_char_p),
    ]


def describe(library: Path) -> tuple[str, str]:
    """The licence and the source package that a plugin names."""
    name = library.stem.removeprefix("libgst")
    try:
        ask = getattr(ctypes.CDLL(str(library)), f"gst_plugin_{name}_get_desc")
    except (OSError, AttributeError) as error:
        raise ValueError(f"has no description that can be read: {error}") from error
    ask.restype = ctypes.POINTER(Description)
    found = ask()
    if not found or found[0].major != 1 or (found[0].name or b"").decode() != name:
        raise ValueError("has a description of another plugin or version of GStreamer")
    return (found[0].license or b"").decode(), (found[0].source or b"").decode()


def main() -> int:
    if len(sys.argv) != 2 or sys.argv[1].startswith("-"):
        print(f"usage: {sys.argv[0]} <Photon.app>", file=sys.stderr)
        return 2
    plugins = sorted(p for p in (Path(sys.argv[1]).resolve() / "Contents/PlugIns/gstreamer").rglob("*") if p.is_file())
    seen: dict[str, int] = {}
    wrong = [] if plugins else ["the app has no plugins"]
    for library in plugins:
        try:
            licence, source = describe(library)
        except ValueError as error:
            wrong.append(f"{library.name} {error}")
            continue
        seen[licence] = seen.get(licence, 0) + 1
        if licence not in ALLOWED:
            wrong.append(f"{library.name} ({source}) gives its licence as {licence or 'nothing'!r}")
    for line in wrong:
        print(f"ERROR: plugin licences: {line}", file=sys.stderr)
    if not wrong:
        print(f"==> {len(plugins)} plugins, by the licence that each gives: " + ", ".join(f"{n} {k}" for k, n in sorted(seen.items())))
    return bool(wrong)


if __name__ == "__main__":
    sys.exit(main())
