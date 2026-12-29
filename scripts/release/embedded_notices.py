#!/usr/bin/env python3
"""Add and check the notices that cargo-about cannot collect (#63).

Usage:
  scripts/release/embedded_notices.py --apply <embedded-notices.tsv> \\
      [--also <name>=<version>]... [--lock <Cargo.lock>] [--root <crate>]
      <notices-file>
  scripts/release/embedded_notices.py [--root <crate>] <notices-file>

cargo-about reads one licence file per crate of the lock file. That misses three things: a crate from
git whose licence file is broken upstream is listed under a bare Apache-2.0 text without its copyright
line; code of another project inside a crate is not listed at all; and neither is linked code that is
no crate, the Rust standard library. `--also` names such code and the version that is linked.

`--apply` rewrites <notices-file> with the verbatim texts in `packaging/licenses/embedded-notices.tsv`
(format there), then checks it. Without it the file is only checked. The check fails when
- the file's crate list cannot be read in full, or does not have the crate the build is made of
  (`--root`, quasar-client-core by default);
- a crate copied from Zed is listed without Zed's copyright line;
- any other gpui crate is listed under an Apache-2.0 text without a copyright line;
- a crate that contains code of another project (`EMBEDDED_LINES`) is listed and that project's notice
  is not there for the listed version (`WEB_LINES`: only in the notices of /play);
- the notices of the standard library are not there for the version `--also` gives;
- with `--lock`, a crate from git is locked at another commit than the one the rows were compared with.

The check does not read the TSV, so a deleted or outdated row fails too. No network access.
"""
from __future__ import annotations

import argparse
import hashlib
import re
import sys
from dataclasses import dataclass
from pathlib import Path

SECTION_SEP = "\n" + ("=" * 80) + "\n"
USED_BY_RE = re.compile(r"^  - (?P<crate>\S+)\s+(?P<version>\S+)(?:\s+<(?P<url>[^>]+)>)?\s*$")
# "  * ", not "  - ": these lines are not crate entries, and other tools count and parse those.
CONTAINED_RE = re.compile(r"^  \* (?P<crate>\S+) (?P<version>[^\s:]+): ")
HOLDER_RE = re.compile(r"^  \* (?P<crate>\S+) (?P<version>\S+) \([^)]*\): [^:]+: (?P<line>.+)$")
EMBEDDED_TITLE = "code of another project inside a crate"
HOLDER_GROUP = ("", "", "", "")
OVERVIEW = "In code of other projects inside these crates, which has sections of its own at the end:"
HOLDER_TITLE = "Holders named only in the source files of a crate"
HOLDER_INTRO = "The licence texts are those in the sections above, under the crate's own name."

ZED_LINE = "Copyright 2022 - 2025 Zed Industries, Inc."
# The crates of the fork's gpui/crates directory, each of them copied from Zed (its README's table).
ZED_CRATES = frozenset(
    {
        "sotf-collections",
        "sotf-derive_refineable",
        "sotf-gpui-toolkit-bench-metrics",
        "sotf-gpui-toolkit-gpui",
        "sotf-gpui-toolkit-gpui-apple",
        "sotf-gpui-toolkit-gpui-linux",
        "sotf-gpui-toolkit-gpui-macos",
        "sotf-gpui-toolkit-gpui-macros",
        "sotf-gpui-toolkit-gpui-web",
        "sotf-gpui-toolkit-gpui-wgpu",
        "sotf-gpui-toolkit-gpui-windows",
        "sotf-gpui-toolkit-http-client",
        "sotf-gpui-toolkit-path",
        "sotf-gpui-toolkit-perf",
        "sotf-gpui-toolkit-scheduler",
        "sotf-gpui-toolkit-sum-tree",
        "sotf-gpui-toolkit-util",
        "sotf-gpui-toolkit-util-macros",
        "sotf-gpui_shared_string",
        "sotf-gpui_util",
        "sotf-refineable",
    }
)

MICROSOFT_LINE = "Copyright (c) Microsoft Corporation. All rights reserved."
ORBS_LINE = "Copyright (c) 2026 Jakub Antalik"
CHROMIUM_LINE = "// Copyright 2015 The Chromium Authors. All rights reserved."
RUST_LINE = "Copyright (c) The Rust Project Contributors"
UNICODE_LINE = "Copyright © 1991-2024 Unicode, Inc."
OBSERVABLE_LINE = "Copyright 2018-2021 Observable, Inc."
SUN_LINE = "Copyright (C) 1993 by Sun Microsystems, Inc. All rights reserved."
ATSPI_LINES = (
    "Copyright 2010, 2011 Novell, Inc.",
    "Copyright (c) 2012 SUSE LINUX Products GmbH, Nuernberg, Germany.",
    "Copyright 2001, 2002 Sun Microsystems Inc.",
    "Copyright 2001, 2002 Ximian, Inc.",
    "Copyright 2007 IBM Corp.",
)
HARFBUZZ_LINE = "Copyright © 2010-2022  Google, Inc."
# For a crate that follows FreeType, Adobe's code in it too.
FREETYPE_LINES = (
    "The FreeType Project LICENSE",
    "This software is based in part of the work of the FreeType Team.",
    "David Turner, Robert Wilhelm, Werner Lemberg, and George Williams.",
    "Copyright 2007-2014 Adobe Systems Incorporated.",
)
# Crate -> how a line begins in each notice it needs, for code of other projects inside it. Not every
# version of a crate has such code: a new version needs a look at its source, not only a new row.
# Any version not in WITHOUT_LINES needs them; see LINES_OF_VERSION too. A line may also be how a row's <covers> begins: several
# crates of the standard library have the same notice, so its own words do not tell one from another.
EMBEDDED_LINES: dict[str, tuple[str, ...]] = {
    "accesskit": (CHROMIUM_LINE, "Copyright 2018 The kurbo Authors."),
    "accesskit_atspi_common": (CHROMIUM_LINE,),
    "accesskit_consumer": (CHROMIUM_LINE,),
    "accesskit_macos": (CHROMIUM_LINE,),
    "accesskit_unix": ("Copyright 2024 Zeeshan Ali Khan.",),
    "arrayvec": ("Copyright 2012-2016 The Rust Project Developers.",),
    "ash": ("Copyright 2015-2024 The Khronos Group Inc.",),
    "ashpd": ("Copyright (C) 2024-2025 GNOME Foundation",),
    "atspi-common": ("GNU LESSER GENERAL PUBLIC LICENSE", "xml/Accessible.xml", *ATSPI_LINES),
    "atspi-proxies": ("GNU LESSER GENERAL PUBLIC LICENSE", "Copyright 2011-2018 Red Hat, Inc.", *ATSPI_LINES),
    "bumpalo": (
        "Copyright 2015 The Rust Project Developers.",
        "Copyright 2014 The Rust Project Developers.",
        "Copyright 2012-2014 The Rust Project Developers.",
        "Copyright 2012-2017 The Rust Project Developers.",
        "Copyright 2018 The Rust Project Developers.",
    ),
    "chrono": (
        "Portions copyright (c) 2015, John Nagle.",
        "Copyright 2012-2014 The Rust Project Developers.",
    ),
    "cocoa": (
        "Copyright 2013 The Servo Project Developers.",
        "Copyright 2018 The Servo Project Developers.",
    ),
    "cocoa-foundation": ("Copyright 2013 The Servo Project Developers.",),
    "color_quant": (
        "Copyright (c) 1994 Anthony Dekker",
        "Copyright (c) 2014 The Piston Developers",
    ),
    "core-foundation": (
        "Copyright 2013 The Servo Project Developers.",
        "Copyright 2016 The Servo Project Developers.",
        "Copyright 2019 The Servo Project Developers.",
    ),
    "core-foundation-sys": (
        "Copyright 2013-2015 The Servo Project Developers.",
        "Copyright 2013 The Servo Project Developers.",
        "Copyright 2016 The Servo Project Developers.",
        "Copyright 2019 The Servo Project Developers.",
        "Copyright 2023 The Servo Project Developers.",
    ),
    "core-graphics": (
        "Copyright 2013 The Servo Project Developers.",
        "Copyright 2015 The Servo Project Developers.",
        "Copyright 2017 The Servo Project Developers.",
        "Copyright 2018 The Servo Project Developers.",
    ),
    "core-graphics-types": ("Copyright 2013 The Servo Project Developers.",),
    "core-text": ("Copyright 2013 The Servo Project Developers.",),
    "cpubits": ("Copyright (c) 2014 Alex Crichton.",),
    "data-url": ("Copyright (c) 2014 Sean McArthur",),
    "document-features": ("Copyright © SixtyFPS GmbH <info@sixtyfps.io>",),
    "errno": ("Copyright 2015 The Rust Project Developers.",),
    "euclid": (
        "Copyright 2013 The Servo Project Developers.",
        "Copyright 2014 The Servo Project Developers.",
        "Copyright 2018 The Servo Project Developers.",
    ),
    "flate2": ("Copyright 2013 The Rust Project Developers.",),
    "exr": (
        "Copyright (c) 2004, Pixar Animation Studios",
        "Copyright (c) 2002, Industrial Light & Magic, a division of Lucas",
        "Copyright (c) 2009-2014 DreamWorks Animation LLC.",
    ),
    "fontdue": (
        SUN_LINE,
        "Copyright (c) 2018 Jorge Aparicio",
        "Copyright line, from src/unicode/mod.rs: Copyright 2016 The xi-editor Authors",
        "Copyright 2015 The Rust Project Developers.",
    ),
    "fontdb": ("Copyright © 2018 The Pathfinder Project Developers.",),
    "freetype-sys": (
        "The FreeType Project LICENSE",
        "This software is based in part of the work of the FreeType Team.",
        "Copyright 2000 Computing Research Labs, New Mexico State University",
        "Copyright 1990, 1994, 1998  The Open Group",
        "Copyright © 2009, 2023  Red Hat, Inc.",
        "Copyright 2013-2014 Adobe Systems Incorporated.",
        "Copyright (C) 1995-2022 Jean-loup Gailly and Mark Adler",
        "Copyright 2003 Huw D M Davies for Codeweavers",
        "Copyright 2007 Dmitry Timoshkov for Codeweavers",
    ),
    "futures-channel": ("Copyright (c) 2010-2011 Dmitry Vyukov. All rights reserved.",),
    "gethostname": ("Copyright Sebastian Wiesner <sebastian@swsnr.de>",),
    "gilrs": ("Copyright (C) 1997-2025 Sam Lantinga <slouken@libsdl.org>",),
    "gimli": ("Copyright 2016 The rust-dwarf Developers",),
    "glib": ("Copyright (c) 2020 Igor Aleksanov",),
    "glow": ("Copyright 2013-2020 The Khronos Group Inc.",),
    "gpui-d3rs": (
        "Copyright 2010-2023 Mike Bostock",
        "Copyright 2008-2012 Charles Karney",
        "Copyright 2013-2021 Mike Bostock",
        OBSERVABLE_LINE,
        "Copyright 2001 Robert Penner",
        "Copyright Mike Bostock, 2012-2016",
        "Copyright 2015, Mike Bostock",
        "Copyright 2002 Cynthia Brewer",
        "Copyright (c) 2003 by Bitstream, Inc. All Rights Reserved.",
        "Copyright (c) 2006 by Tavmjong Bah. All Rights Reserved.",
    ),
    "gpui-pretext": (
        "Copyright (c) 2026 Pretext contributors",
        "Copyright 2012 Mozilla Foundation",
    ),
    "gpui-ui-kit": (ORBS_LINE,),
    # Its licence file names no holder. Its source files do.
    "gst-plugin-rtp": (
        "Copyright (C) 2022 Vivienne Watermeier",
        "Copyright (C) 2022-24 Sebastian Dröge",
        "Copyright (C) 2023 François Laignel",
        "Copyright (C) 2023 Sebastian Dröge",
        "Copyright (C) 2023 Tim-Philipp Müller",
        "Copyright (C) 2023-2024 François Laignel",
        "Copyright (C) 2023-2024 Tim-Philipp Müller",
        "Copyright (C) 2025 Sebastian Dröge",
        "Copyright (C) 2026 Edward Hervey",
    ),
    "gstreamer-video": (
        "Copyright (C) <1999> Erik Walthinsen",
        "Copyright (C) 2007 David A. Schleef",
        "GNU LIBRARY GENERAL PUBLIC LICENSE",
    ),
    "half": ("Copyright: 2021 Kathryn Long <squeeself@gmail.com>",),
    "harfrust": ("© 2025 Unicode®, Inc.", HARFBUZZ_LINE, "Copyright (c) Microsoft Corporation."),
    "icu_provider": ("Copyright 2015 The Rust Project Developers.",),
    "image": ("This software is based in part on the work of the Independent JPEG Group.",),
    "image-webp": ("Copyright (c) 2010, Google Inc. All rights reserved.",),
    "is-wsl": ("Copyright (c) 2015 Siyu Wang",),
    "kurbo": (
        "Copyright 2018 the Kurbo Authors",
        "Copyright (c) 2013 Nicolas Silva",
        "Copyright 2015 Google Inc. All Rights Reserved.",
    ),
    "lazy_static": ("Copyright 2016 lazy-static.rs Developers",),
    "libm": (
        "Copyright (c) 2005 David Schultz",
        "Copyright (C) 2004 by Sun Microsystems, Inc.",
        "Developed at SunPro, a Sun Microsystems, Inc. business.",
        "Developed at SunSoft, a Sun Microsystems, Inc. business.",
        "Copyright (c) 2021-2022 Alexei Sibidanov.",
        "Copyright 2004 Sun Microsystems, Inc.  All Rights Reserved.",
    ),
    "libudev-sys": ("GNU LESSER GENERAL PUBLIC LICENSE", "Copyright 2008-2012 Kay Sievers <kay@vrfy.org>"),
    "lock_api": ("Copyright 2018 Amanieu d'Antras", "Copyright 2016 Amanieu d'Antras"),
    "lyon_geom": ("Copyright (c) 2011 - 2016, Juerg Lehni & Jonathan Puckey",),
    "math-delaunay": (OBSERVABLE_LINE,),
    "metal": ("Copyright 2016 GFX developers",),
    "num-bigint-dig": (
        "Copyright (c) 2009 The Go Authors. All rights reserved.",
        "Copyright 2018 Stichting Organism",
        "Copyright 2018 Friedel Ziegelmayer",
    ),
    "parking_lot": ("Copyright 2016 Amanieu d'Antras",),
    "parking_lot_core": ("Copyright 2016 Amanieu d'Antras",),
    "pathfinder_geometry": ("Copyright © 2019 The Pathfinder Project Developers.",),
    "pathfinder_simd": ("Copyright © 2019 The Pathfinder Project Developers.",),
    "polycool": ("Copyright 2025 the Kurbo Authors",),
    "pulldown-cmark": (
        "Copyright 2018 Google LLC",
        "Copyright 2017 Google Inc. All rights reserved.",
    ),
    "quasar-client-core": ("Copyright (c) 2025 Hans-Kristian Arntzen",),
    "rand_chacha": ("Copyright 2019 The CryptoCorrosion Contributors",),
    "rand_pcg": ("Copyright 2017 Paul Dicker.",),
    "read-fonts": ("Copyright 2002-2019 Adobe (http://www.adobe.com/).", *FREETYPE_LINES),
    "regex-automata": (UNICODE_LINE,),
    "regex-lite": ("Copyright (c) 2008-2009 Bjoern Hoehrmann",),
    "regex-syntax": ("Copyright © 1991-2018 Unicode, Inc. All rights reserved.",),
    "regress": (UNICODE_LINE,),
    "renderdoc-sys": ("Copyright (c) 2019-2024 Baldur Karlsson",),
    "resvg": ("Copyright (c) 2011-2013, Pascal Getreuer", "Notice from: https://github.com/fschutt/fastblur@"),
    "ring": (
        "Copyright 2015-2020 the fiat-crypto authors",
        "Copyright 2016 Simon Sapin.",
        "Copyright 2018 Trent Clarke.",
        "Copyright 2016 David Judd.",
        "Portions Copyright (c) 2016, Google Inc.",
        "Copyright 1995-2016 The OpenSSL Project Authors. All Rights Reserved.",
        "Copyright 2020 The BoringSSL Authors",
        "Copyright (c) 2002, Oracle and/or its affiliates. All rights reserved.",
        "Copyright (c) 2015, Intel Inc.",
        "Copyright (c) 2020, CloudFlare Ltd.",
        "Copyright (c) 2015, CloudFlare Ltd.",
        "Copyright (c) 2015 CloudFlare, Inc.",
        "Copyright (c) 2022, ARM Inc.",
        "Copyright (c) 2014, Intel Corporation. All Rights Reserved.",
    ),
    "rust-std": (
        RUST_LINE,
        UNICODE_LINE,
        "The compiler-builtins crate is available for use under both the MIT license",
        "Copyright © 2005-2020 Rich Felker, et al.",
        "library/compiler-builtins/libm/src/math/cbrtf.rs, ",
        "library/backtrace/, ",
        "the crate addr2line ",
        "the crate adler2 ",
        "the crate cfg-if ",
        "the crate gimli ",
        "the crate hashbrown ",
        "the crate libc ",
        "the crate memchr ",
        "the crate miniz_oxide ",
        "the crate object ",
        "the crate rustc-demangle ",
        "Copyright 2015 Andrew Gallant, bluss and Nicolas Koch",
        "Copyright (c) 2019 The Crossbeam Project Developers",
        "Copyright (c) 2017 The Rust Project Developers",
        "Copyright (c) 2020 The Rust Project Developers",
        "Copyright (c) 2021-2022 Alexei Sibidanov.",
        "Copyright 2016 The rust-dwarf Developers",
    ),
    # wasm32-unknown-unknown has no libm of the system, so all of compiler_builtins' one is built.
    "rust-std-wasm32": (
        "the crate dlmalloc ",
        "Copyright (c) 2005 David Schultz",
        "Copyright (C) 2004 by Sun Microsystems, Inc.",
        "Developed at SunPro, a Sun Microsystems, Inc. business.",
        "Developed at SunSoft, a Sun Microsystems, Inc. business.",
        "Copyright 2004 Sun Microsystems, Inc.  All Rights Reserved.",
        "Copyright (c) 2022 Alexei Sibidanov.",
    ),
    "rustc-hash": ("Copyright 2015 The Rust Project Developers.",),
    "rustls-webpki": (
        "Copyright 2023 Daniel McCarney.",
        "Copyright 2022 Rafael Fernández López.",
        "Copyright 2015-2016 Brian Smith.",
        "Copyright 2015-2020 Brian Smith.",
        "Copyright 2015-2021 Brian Smith.",
    ),
    "ryu": ("Copyright 2018 Ulf Adams",),
    "scoped-tls": ("Copyright 2014-2015 The Rust Project Developers.",),
    "security-framework": ("Copyright (c) 2015 Data Theorem, Inc.",),
    "serde_json": ("copyright Alexander Huszagh.",),
    "sha2": ("Copyright The Mbed TLS Contributors",),
    "simdutf8": ("Copyright 2018-2019 The simdjson authors",),
    "simplecss": ("Copyright 2016 the SimpleCSS Authors",),
    "skrifa": (
        *FREETYPE_LINES,
        "Copyright 2013 Google Inc.",
        "Copyright © 2025 Behdad Esfahbod",
    ),
    "socket2": ("Copyright 2015 The Rust Project Developers.",),
    "sotf-gpui-toolkit-gpui": (MICROSOFT_LINE, "Copyright 2026 Longbridge."),
    "sotf-gpui-toolkit-gpui-apple": (
        CHROMIUM_LINE,
        "Copyright (c) 2012 The Chromium Authors. All rights reserved.",
    ),
    "sotf-gpui-toolkit-gpui-linux": ("Copyright (c) 2022 The Arboard contributors",),
    # display-link's licence file has no copyright line.
    "sotf-gpui-toolkit-gpui-macos": ("Notice from: https://github.com/BrainiumLLC/display-link@",),
    "sotf-gpui-toolkit-gpui-wgpu": (MICROSOFT_LINE,),
    "sotf-gpui-toolkit-gpui-windows": (MICROSOFT_LINE,),
    "sotf-gpui-toolkit-http-client": ("Copyright (c) 2019 Stephen M. Coakley",),
    "sotf-oo7": ("Copyright (c) 2015 Paul Lietar",),
    "sotf-wgpu-types": (RUST_LINE,),
    "sotf-zed-font-kit": (
        "Copyright © 2018 The Pathfinder Project Developers.",
        "Copyright © 2020 The Pathfinder Project Developers.",
    ),
    "spirv": (
        "Copyright (c) 2015-2024 The Khronos Group Inc.",
        "SPDX-FileCopyrightText: 2022-2025 Arm Ltd.",
    ),
    "subtle": ("Copyright (c) 2016-2018 isis lovecruft, Henry de Valence",),
    "svgtypes": ("Copyright 2018 the SVG Types Authors",),
    "sync_wrapper": ("Copyright 2020 Actyx AG",),
    "tempfile": ("Copyright 2015 The Rust Project Developers.",),
    "tiny-skia": ("Copyright 2006 The Android Open Source Project",),
    "tiny-skia-path": ("Copyright 2008 The Android Open Source Project",),
    "toml": ("Copyright 2017 Serde Developers",),
    "tower": ("Copyright 2017, Twitter Inc.",),
    "ttf-parser": (HARFBUZZ_LINE,),
    "unicode-bidi": (
        UNICODE_LINE,
        "Copyright 2023 The Mozilla Foundation.",
        "Copyright 2015 The Servo Project Developers.",
        "Copyright 2017 The Servo Project Developers.",
    ),
    "unicode-script": ("Copyright 2012-2018 The Rust Project Developers.", UNICODE_LINE),
    "unicode-segmentation": (UNICODE_LINE,),
    "unicode-vo": (UNICODE_LINE,),
    "untrusted": ("Copyright 2015-2021 Brian Smith.",),
    "uuid": (
        "Copyright 2018 The Uuid Project Developers.",
        "Copyright (c) 2018-2024 The rust-random Project Developers",
    ),
    "wasm_thread": (RUST_LINE,),
    # notice_sweep.py also compares every protocol file in these four with the notices.
    "wayland-client": (
        "Copyright © 2008-2011 Kristian Høgsberg",
        "Copyright © 2008-2012 Kristian Høgsberg",
        "Copyright © 2010-2012 Intel Corporation",
        "Copyright © 2011 Benjamin Franzke",
        "Copyright © 2012 Collabora, Ltd.",
    ),
    "wayland-protocols": (
        "Copyright © 2008-2013 Kristian Høgsberg",
        "Copyright © 2015, 2016 Jan Arne Petersen",
        "Copyright 2018 Mike Blumenkrantz",
        "Copyright 2018 Samsung Electronics Co., Ltd",
        "Copyright 2018 Red Hat Inc.",
        "Copyright © 2014      Jason Ekstrand",
        "Copyright © 2014-2015 Collabora, Ltd.",
    ),
    "wayland-protocols-plasma": (
        "GNU LESSER GENERAL PUBLIC LICENSE",
        "SPDX-FileCopyrightText: 2015 Marco Martin",
        "SPDX-FileCopyrightText: 2015 Sebastian Kügler <sebas@kde.org>",
        "SPDX-FileCopyrightText: 2012 Digia Plc and/or its subsidiary(-ies).",
        "SPDX-FileCopyrightText: 2017-2018, NVIDIA CORPORATION. All rights reserved.",
    ),
    "wayland-protocols-wlr": ("Copyright © 2017 Drew DeVault", "Copyright © 2018 Rostislav Pehlivanov"),
    "x11rb-protocol": (
        "Copyright (C) 2001-2004 Bart Massey, Jamey Sharp, and Josh Triplett.",
        "Copyright (C) 2006 Peter Hutterer",
        "Copyright © 2013 Keith Packard",
    ),
    "x11rb": ("Copyright © 2013 Michael Stapelberg", "Copyright © 2002 Keith Packard"),
    "xcursor": ("Copyright © 2002 Keith Packard",),
    "xkbcommon": ("Copyright 1987, 1994, 1998  The Open Group", "Copyright © 2012 Ran Benita"),
    "xkeysym": ("Copyright 1987, 1994, 1998  The Open Group", "Copyright © 2009 Dan Nicholson"),
    "yazi": ("Copyright 2016 Eric Biggers",),
    "zmij": ("Copyright (c) 2025 Victor Zverovich",),
}

# Either name marks the notices of /play: the crate that only that build lists, and the standard library
# that `--also` names for it.
WEB_CRATE = "sotf-gpui-toolkit-gpui-web"
WEB_NAMES = (WEB_CRATE, "rust-std-wasm32")
# The lines that are needed there only: `embedded-web` rows. gpui-mobile's file has no copyright line.
WEB_LINES: dict[str, tuple[str, ...]] = {
    "gpui-ui-kit": ("Project: gpui-mobile, https://github.com/itsbalamurali/gpui-mobile",),
}

# Versions of those crates whose source was read and has only these of the lines.
LINES_OF_VERSION = {("read-fonts", "0.37.0"): FREETYPE_LINES}  # no Adobe Glyph List

# Versions of those crates whose source was read and has none of the lines. The lock files have these
# beside, or instead of, a version that has them.
WITHOUT_LINES = frozenset(
    {
        ("lock_api", "0.5.0"),
        ("parking_lot", "0.13.0"),
        ("parking_lot_core", "0.10.0"),
        ("rustc-hash", "2.1.3"),
    }
)

# The crate that every build of Photon links. A list without it is not the list of such a build.
ROOT_CRATE = "quasar-client-core"

# A real copyright line, "Copyright (c) Name", "Copyright 2024 Name" or "Copyright Name, 2024", also in a
# comment. Not the Apache-2.0 appendix's "Copyright [yyyy] [name of copyright owner]", SPDX's
# placeholders, or a line of licence prose that starts with the word.
COPYRIGHT_RE = re.compile(
    r"^[\s/*#]*(?:Copyright|COPYRIGHT)\s+(?:\((?:c|C)\)\s*|©\s*)?"
    r"(?!(?i:licen[sc]e|notices?|holders?|owners?|law|statement|permission|and|or)\b)[^\s<\[{(]"
)

# The same anywhere in a text, such as "Portions of this software are copyright © 2023 ...".
ANY_COPYRIGHT_RE = re.compile(r"\bcopyright\s*(?:\(c\)|©|\d{4})", re.IGNORECASE)


@dataclass(frozen=True)
class Row:
    kind: str  # "licence", "embedded" or "holder"
    crate: str
    version: str
    spdx_id: str
    text: str
    covers: str
    source: str
    preface: str = ""  # stands above the text instead of the "Notice from" line
    lineno: int = 0
    web_only: bool = False  # an "embedded-web" row


@dataclass
class Section:
    header: str
    used_by: list[str]  # the "  - crate version <url>" lines
    body: str

    @property
    def spdx_id(self) -> str:
        m = re.search(r"\(([^()]+)\)\s*$", self.header)
        return m.group(1) if m else ""

    def crates(self) -> list[tuple[str, str, str]]:
        """`(crate, version, url)` of each "Used by" line; raises when one is not understood."""
        out = []
        for line in self.used_by:
            m = USED_BY_RE.match(line)
            if m is None:
                raise ValueError(f"section {self.header!r}: 'Used by' line not understood: {line!r}")
            out.append((m.group("crate"), m.group("version"), m.group("url") or ""))
        return out

    def render(self) -> str:
        return f"{self.header}\n\nUsed by:\n" + "\n".join(self.used_by) + "\n\n" + self.body


def parse_section(text: str) -> Section | None:
    """Parse one of cargo-about's sections; None for any other (it has no "Used by" list)."""
    header, sep, rest = text.partition("\n\nUsed by:\n")
    if not sep or "\n" in header:
        return None
    used, sep, body = rest.partition("\n\n")
    return Section(header, used.splitlines(), body) if sep else None


def check_crate_list(text: str, root: str = ROOT_CRATE) -> list[str]:
    """Return an error when the crates of `text` cannot all be read, or `root` is not among them.

    Every other check walks that list, so an empty one would pass them all.
    """
    crates: set[str] = set()
    errors: list[str] = []
    for part in text.split(SECTION_SEP)[1:]:
        section = parse_section(part)
        if section is not None:
            try:
                crates.update(crate for crate, _, _ in section.crates())
            except ValueError as exc:
                errors.append(str(exc))
            if "\n\nUsed by:\n" in section.body:
                errors.append(f"section {section.header!r} has a second list of crates in its text")
            continue
        title = part.partition("\n")[0]
        if title != HOLDER_TITLE and EMBEDDED_TITLE not in title and not title.startswith("Photon ("):
            errors.append(f"section {title!r} has no list of crates that could be read")
    if not crates:
        errors.append("no crate could be read from the notices")
    elif root not in crates:
        errors.append(f"{root} is not among the {len(crates)} crates of the notices")
    if errors:
        errors.append("compare the output of cargo about with packaging/licenses/about.hbs")
    return errors


def _read_vendored(tsv: Path, lineno: int, rel_path: str, expected_sha: str) -> str:
    vendor_file = tsv.parent / rel_path
    if not vendor_file.is_file():
        raise ValueError(f"{tsv}:{lineno}: missing vendored licence file {vendor_file}")
    data = vendor_file.read_bytes()
    actual_sha = hashlib.sha256(data).hexdigest()
    if actual_sha != expected_sha:
        raise ValueError(
            f"{tsv}:{lineno}: SHA-256 mismatch for {rel_path}: "
            f"expected {expected_sha}, got {actual_sha}"
        )
    text = data.decode("utf-8").replace("\r\n", "\n").strip("\n") + "\n"
    if SECTION_SEP.strip("\n") in text.split("\n"):
        raise ValueError(f"{tsv}:{lineno}: {rel_path} contains the line that separates sections")
    return text


def load_rows(path: Path) -> list[Row]:
    """Load the TSV and verify the SHA-256 of every file it names."""
    rows: list[Row] = []
    seen: set[tuple[str, ...]] = set()
    for lineno, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if not raw.strip() or raw.startswith(("#", "commit\t")):  # load_commits reads those
            continue
        parts = [p.strip() for p in raw.split("\t")]
        if len(parts) not in (8, 10) or not all(parts):
            raise ValueError(f"{path}:{lineno}: expected 8 or 10 non-empty tab-separated columns")
        kind, crate, version, spdx_id, rel_path, expected_sha, covers, source = parts[:8]
        if kind not in ("licence", "embedded", "embedded-web", "holder"):
            raise ValueError(
                f"{path}:{lineno}: kind {kind!r} is not 'licence', 'embedded', 'embedded-web', "
                "'holder' or 'commit'"
            )
        web_only = kind == "embedded-web"
        kind = kind.removesuffix("-web")
        key = (kind, crate, version, rel_path if kind != "holder" else covers)
        if key in seen:
            raise ValueError(f"{path}:{lineno}: duplicate entry for {key}")
        seen.add(key)
        if kind == "holder":  # <covers> is the line itself; there is no file
            rows.append(Row(kind, crate, version, spdx_id, "", covers, source, "", lineno))
            continue
        text = _read_vendored(path, lineno, rel_path, expected_sha)
        preface = _read_vendored(path, lineno, *parts[8:]) if len(parts) == 10 else ""
        rows.append(
            Row(kind, crate, version, spdx_id, text, covers, source, preface, lineno, web_only)
        )
    return rows


def load_commits(path: Path) -> dict[tuple[str, str], str]:
    """The TSV's `commit` rows: `(crate or "*", repository)` -> the commit the rows were compared with."""
    commits: dict[tuple[str, str], str] = {}
    for lineno, raw in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
        if raw.split("\t")[0].strip() != "commit":
            continue
        parts = [p.strip() for p in raw.split("\t")]
        if len(parts) != 4 or not all(parts) or not re.fullmatch(r"[0-9a-f]{40}", parts[3]):
            raise ValueError(f"{path}:{lineno}: expected commit, crate, repository and a full SHA-1")
        if (parts[1], parts[2]) in commits:
            raise ValueError(f"{path}:{lineno}: duplicate commit row for {parts[1]} of {parts[2]}")
        commits[parts[1], parts[2]] = parts[3]
    return commits


def check_commits(lock: str, commits: dict[tuple[str, str], str]) -> list[str]:
    """Return one error for each git commit in a Cargo.lock that is not the one in `commits`."""
    crates: dict[tuple[str, str, str], list[str]] = {}
    for package in lock.split("[[package]]")[1:]:
        source = re.search(r'^source = "git\+([^?#"]+)[^#"]*#([0-9a-f]+)"$', package, re.MULTILINE)
        name = re.search(r'^name = "([^"]+)"$', package, re.MULTILINE)
        if source is None or name is None:
            continue
        repository, locked = source[1].removesuffix(".git"), source[2]
        known = commits.get((name[1], repository)) or commits.get(("*", repository), "")
        if locked != known:
            crates.setdefault((repository, locked, known), []).append(name[1])
    return [
        f"{', '.join(sorted(names))}: locked at {locked} of {repository}, "
        + (
            f"but the rows were compared with {known}. Compare the two commits ({repository}/compare/"
            f"{known}...{locked}): code of other projects that came or went, licence files, sources of "
            "the rows. Then set the commit row."
            if known
            else "which has no commit row. Look for code of other projects in it, then add one."
        )
        for (repository, locked, known), names in crates.items()
    ]


def _same_text(a: str, b: str) -> bool:
    return a.strip("\n") == b.strip("\n")


def _apply_licence_rows(parts: list[str], rows: list[Row]) -> list[str]:
    """Move each crate with a `licence` row out of its section into the one with the row's text."""
    by_key = {(r.crate, r.version, r.spdx_id): r for r in rows if r.kind == "licence"}
    out: list[str | Section] = []
    moved: list[tuple[str, Row, str, int]] = []  # (header, row, "Used by" line, index in `out`)
    for text in parts:
        section = parse_section(text)
        if section is None:
            out.append(text)
            continue
        keep: list[str] = []
        here: list[tuple[str, Row, str, int]] = []
        for line, (crate, version, _) in zip(section.used_by, section.crates()):
            row = by_key.get((crate, version, section.spdx_id))
            if row is None or _same_text(section.body, row.text):
                keep.append(line)
            else:
                here.append((section.header, row, line, len(out)))
        if not here:
            out.append(section)
            continue
        section.used_by = keep
        out.append(section)
        moved.extend(here)

    inserted: dict[int, list[Section]] = {}
    for header, row, line, index in moved:
        candidates = [s for s in out if isinstance(s, Section)]
        candidates += [s for group in inserted.values() for s in group]
        target = next(
            (s for s in candidates if s.header == header and _same_text(s.body, row.text)), None
        )
        if target is None:
            target = Section(header, [], row.text)
            inserted.setdefault(index, []).append(target)
        target.used_by.append(line)

    result: list[str] = []
    for index, item in enumerate(out):
        if isinstance(item, str):
            result.append(item)
        elif item.used_by:
            result.append(item.render())
        result.extend(s.render() for s in inserted.get(index, []))
    return result


def _embedded_sections(rows: list[Row], present: set[tuple[str, str]]) -> list[str]:
    """One section per notice text, naming each listed crate that contains such code."""
    grouped: dict[tuple[str, str, str, str], list[tuple[Row, str]]] = {}
    for row in rows:
        if row.kind == "licence":
            continue
        # "*" is for Photon's own crates, whose version moves with every release.
        for crate, version in sorted(present):
            if crate == row.crate and row.version in (version, "*"):
                grouped.setdefault(
                    (row.spdx_id, row.text, row.source, row.preface)
                    if row.kind == "embedded"
                    else HOLDER_GROUP,
                    [],
                ).append((row, version))
    sections = []
    for key, group in grouped.items():
        if key == HOLDER_GROUP:
            lines = "\n".join(f"  * {r.crate} {v} ({r.spdx_id}): {r.covers}" for r, v in group)
            sections.append(f"{HOLDER_TITLE}\n\n{HOLDER_INTRO}\n\n{lines}\n")
            continue
        spdx_id, text, source, preface = key
        lines = "\n".join(f"  * {r.crate} {version}: {r.covers}" for r, version in group)
        above = preface or f"Notice from: {source}\n"
        named = ANY_COPYRIGHT_RE.search(text) or any(map(COPYRIGHT_RE.match, text.splitlines()))
        if not preface and not named:
            above += "Copyright line: none in this file.\n"
        sections.append(
            f"{spdx_id}: {EMBEDDED_TITLE}\n\nContained in:\n{lines}\n\n{above}\n{text}"
        )
    return sections


def _overview(head: str, parts: list[str]) -> str:
    """`head`, cargo-about's count of crates by licence, with a count of the sections that these rows add."""
    counts: dict[str, int] = {}
    for part in parts:
        spdx_id, found, _ = part.partition("\n")[0].partition(f": {EMBEDDED_TITLE}")
        if found:
            spdx_id = spdx_id.replace(" and ", " AND ")
            counts[spdx_id] = counts.get(spdx_id, 0) + 1
    if not counts:
        return head
    lines = "\n".join(f"{k}: {n} section(s)" for k, n in sorted(counts.items(), key=lambda c: (-c[1], c[0])))
    return head.partition(f"\n{OVERVIEW}\n")[0].rstrip("\n") + f"\n\n{OVERVIEW}\n{lines}\n"


def apply_rows(text: str, rows: list[Row], also: frozenset[tuple[str, str]] = frozenset()) -> str:
    """Apply every row whose exact `(crate, version)` is listed in `text` or in `also`."""
    head, *parts = text.split(SECTION_SEP)
    present = {
        (crate, version)
        for section in map(parse_section, parts)
        if section is not None
        for crate, version, _ in section.crates()
    } | also
    if not any(crate in WEB_NAMES for crate, _ in present):
        rows = [r for r in rows if not r.web_only]
    parts = _apply_licence_rows(parts, rows)
    # Photon's own licence stays the last section. A second run finds its own sections and adds none.
    at = len(parts) - 1 if parts and parts[-1].startswith("Photon (") else len(parts)
    new = [s for s in _embedded_sections(rows, present) if s not in parts]
    parts[at:at] = new
    return SECTION_SEP.join([_overview(head, parts), *parts])


def _what_to_do(crate: str, version: str, line: str, rows: list[Row]) -> str:
    """Name the row of another version that has `line`, and the source file to look at."""
    has = [
        r
        for r in rows
        if r.crate == crate
        and r.kind != "licence"
        and any(
            have.strip().startswith(line)
            for have in [
                r.covers,
                r.covers.partition(": ")[2],
                f"Notice from: {r.source}",
                *r.text.splitlines(),
                *r.preface.splitlines(),
            ]
        )
    ]
    if not has:
        return "\n    No row has it. See EMBEDDED_LINES and WEB_LINES in embedded_notices.py and add a row."
    row = has[-1]
    if row.version in (version, "*"):
        return f"\n    Line {row.lineno} of embedded-notices.tsv has it: apply the rows again."
    where = row.covers.partition(": ")[0] if row.kind == "holder" else row.covers
    return (
        f"\n    Line {row.lineno} of embedded-notices.tsv has it for {crate} {row.version}: {where}"
        f"\n    Look at that code in {crate} {version}. Still there: compare the notice with its source "
        f"({row.source}) and set the row's version to {version}. Gone: remove the row and the line in "
        f"EMBEDDED_LINES or WEB_LINES, or, if the lock file keeps {row.version} too, add {version} to "
        "WITHOUT_LINES."
    )


def find_missing(
    text: str,
    also: frozenset[tuple[str, str]] = frozenset(),
    rows: list[Row] | None = None,
) -> list[str]:
    """Return one error for each crate in `text`, and each name in `also`, whose notice is missing.

    `rows` only makes the errors say which row and which source file to look at.
    """
    errors: list[str] = []
    listed: list[tuple[str, str]] = sorted(also)
    # Lines of the embedded sections, and what each covers, per `(crate, version)` they name.
    contained: dict[tuple[str, str], set[str]] = {}

    for part in text.split(SECTION_SEP)[1:]:
        lines = [line.strip() for line in part.splitlines()]
        section = parse_section(part)
        if section is None:
            title = part.partition("\n")[0]
            if title == HOLDER_TITLE:
                for m in filter(None, map(HOLDER_RE.match, part.splitlines())):
                    contained.setdefault((m["crate"], m["version"]), set()).add(m["line"])
            if EMBEDDED_TITLE in title:
                for raw in part.splitlines():
                    m = CONTAINED_RE.match(raw)
                    if m:
                        contained.setdefault((m["crate"], m["version"]), set()).update([*lines, raw[m.end() :]])
            continue
        body = section.body.splitlines()
        has_zed = any(line.strip() == ZED_LINE for line in body)
        has_any = any(COPYRIGHT_RE.match(line) for line in body)
        for crate, version, url in section.crates():
            listed.append((crate, version))
            if crate in ZED_CRATES:
                if not has_zed:
                    errors.append(
                        f"{crate} {version} is listed without '{ZED_LINE}' "
                        f"(the text is {section.spdx_id})"
                    )
            elif section.spdx_id == "Apache-2.0" and not has_any:
                if "gpui" in crate or crate.startswith("sotf-") or "sotf-3rdparties" in url:
                    errors.append(
                        f"{crate} {version} is listed under an Apache-2.0 text without a "
                        "copyright line"
                    )

    web = any(crate in WEB_NAMES for crate, _ in listed)
    for crate, version in dict.fromkeys(listed):
        if (crate, version) in WITHOUT_LINES:
            continue
        for line in LINES_OF_VERSION.get((crate, version), EMBEDDED_LINES.get(crate, ())) + (WEB_LINES.get(crate, ()) if web else ()):
            if not any(have.startswith(line) for have in contained.get((crate, version), ())):
                errors.append(
                    f"{crate} {version} contains code of another project, and its notice "
                    f"('{line}') is missing"
                    + (_what_to_do(crate, version, line, rows) if rows is not None else "")
                )
    return errors


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Add and check notices cargo-about cannot collect.")
    parser.add_argument("--apply", type=Path, metavar="TSV", help="add the notices this TSV lists")
    parser.add_argument(
        "--also",
        action="append",
        default=[],
        metavar="NAME=VERSION",
        help="linked code that is no crate of the lock file, such as rust-std=1.100.0",
    )
    parser.add_argument(
        "--lock", type=Path, metavar="CARGO_LOCK", help="with --apply: check the commits of git crates"
    )
    parser.add_argument(
        "--root", default=ROOT_CRATE, metavar="CRATE", help="a crate the list must have (%(default)s)"
    )
    parser.add_argument("notices_file", type=Path)
    args = parser.parse_args(argv)
    also = frozenset((name, version) for name, _, version in (a.partition("=") for a in args.also))
    if not all(name and version for name, version in also):
        parser.error("--also takes NAME=VERSION")
    if args.lock is not None and args.apply is None:
        parser.error("--lock needs --apply")

    rows: list[Row] | None = None
    try:
        # Bytes, not text mode: some upstream texts have CRLF line endings, which stay as they are.
        text = args.notices_file.read_bytes().decode("utf-8")
        unreadable = check_crate_list(text, args.root)
        if unreadable:
            raise ValueError("\n       ".join(unreadable))
        if args.apply is not None:
            rows = load_rows(args.apply)
            text = apply_rows(text, rows, also)
            args.notices_file.write_bytes(text.encode("utf-8"))
        errors = find_missing(text, also, rows)
        if args.lock is not None:
            errors += check_commits(args.lock.read_text(encoding="utf-8"), load_commits(args.apply))
    except (OSError, ValueError) as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 1
    for err in errors:
        print(f"ERROR: {err}", file=sys.stderr)
    if errors:
        print(
            "       The rows are in packaging/licenses/embedded-notices.tsv, which describes them. If the "
            "lock file has the old version too, keep its row and add one.",
            file=sys.stderr,
        )
    return 1 if errors else 0


if __name__ == "__main__":
    raise SystemExit(main())
