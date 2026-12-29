#!/usr/bin/env python3
"""The licence texts of the vendored UI crates in the iOS, tvOS and Android builds.

    scripts/release/mobile_backend_licences.py write <ios|tvos|android> <directory>
    scripts/release/mobile_backend_licences.py check <ios|tvos|android> <Photon.app | .apk>

`write` makes MOBILE-BACKEND-LICENCES.txt in the directory, for the build to put into the app.
`check` fails unless the built app holds exactly that file. The mobile build scripts run both
(shells/photon/apple-mobile/build.sh, scripts/build/photon-build.sh android).

It covers `third_party/gpui_ui_kit` and the platform's backend, `third_party/gpui_ios` or
`third_party/gpui_android`, with the texts beside them. It does not cover the other Rust crates or
GStreamer: those notices are still owed before a mobile build is given to anyone.
"""
from __future__ import annotations

import hashlib
import sys
import zipfile
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
NAME = "MOBILE-BACKEND-LICENCES.txt"
RULE = "=" * 80

APPLE = """\
gpui-ios (third_party/gpui_ios), the iOS and tvOS backend
  From pierreaubert/gpui-toolkit: ISC.
  Part of it derives from itsbalamurali/gpui-mobile by Balamurali Pandranki, used under Apache-2.0
  and changed since. Part of that, and the Keychain code, derive from Zed's gpui: Apache-2.0,
  Copyright 2022 - 2025 Zed Industries, Inc., changed since.
"""
ANDROID = """\
gpui-android (third_party/gpui_android), the Android backend
  From pierreaubert/gpui-toolkit: ISC.
  Part of it derives from itsbalamurali/gpui-mobile by Balamurali Pandranki, used under Apache-2.0
  and changed since.
"""
KIT = """\
gpui-ui-kit (third_party/gpui_ui_kit), the controls
  From pierreaubert/gpui-toolkit: ISC.
  Its momentum scrolling derives from itsbalamurali/gpui-mobile by Balamurali Pandranki, used under
  Apache-2.0 and changed since. Its thinking orb is a port of thinking-orbs: MIT.
"""

ISC = "LICENSE"
APACHE = "LICENSE-APACHE"
GPUI_MOBILE = "LICENSE-APACHE-gpui-mobile"
KIT_TEXTS = [
    f"third_party/gpui_ui_kit/{name}" for name in (ISC, APACHE, GPUI_MOBILE, "src/thinking_orb/LICENSE")
]
APPLE_TEXTS = [f"third_party/gpui_ios/{name}" for name in (ISC, APACHE, GPUI_MOBILE, "LICENSE-APACHE-zed")]
ANDROID_TEXTS = [f"third_party/gpui_android/{name}" for name in (ISC, APACHE, GPUI_MOBILE)]

# SHA-256 of each text, by file name; the Apache ones are also in each PHOTON.md with their sources.
SHA256 = {
    ISC: "acacb8c452576ce69f408c9c00785b90133acb3b9859db7e605d89fb066bb2d9",
    APACHE: "cfc7749b96f63bd31c3c42b5c471bf756814053e847c10f3eb003417bc523d30",
    GPUI_MOBILE: "ab07d6742de2a566c3d54ab9a2944161ab2c1cbe7f3f8b684cb7e8b0302e2b2d",
    "LICENSE-APACHE-zed": "752daf2fb234ca4a1fa372c073fe127f44b7b90fd2529ae44273a64f9d53da7a",
    "src/thinking_orb/LICENSE": "915a283980628a0ca9e7b423ebafc6f3a0fa1e630ff17d34e59034808d92011c",
}

# The backend's paragraph, and where the file is in the built app.
PLATFORMS = {
    "ios": (APPLE, APPLE_TEXTS, NAME),
    "tvos": (APPLE, APPLE_TEXTS, NAME),
    "android": (ANDROID, ANDROID_TEXTS, f"assets/{NAME}"),
}


class Missing(Exception):
    """A licence text is not where it has to be, or not the recorded one."""


def document(platform: str, root: Path = REPO_ROOT) -> bytes:
    """The file for `platform`. A text that several crates have is there once, with all their paths."""
    backend, texts, _ = PLATFORMS[platform]
    paths_by_text: dict[str, list[str]] = {}
    for path in texts + KIT_TEXTS:
        file = root / path
        text = file.read_text(encoding="utf-8").strip("\n") if file.is_file() else ""
        if not text.strip():
            raise Missing(f"no licence text at {path}")
        if hashlib.sha256(file.read_bytes()).hexdigest() != SHA256[path.split("/", 2)[2]]:
            raise Missing(f"{path} is not the recorded text (SHA256 in {Path(__file__).name})")
        paths_by_text.setdefault(text, []).append(path)
    parts = [f"Licence texts of Photon's vendored UI crates\n\n{backend}\n{KIT}"]
    parts += [f"{RULE}\n" + "\n".join(paths) + f"\n\n{text}\n" for text, paths in paths_by_text.items()]
    return "\n".join(parts).encode()


def write(platform: str, directory: Path, root: Path = REPO_ROOT) -> Path:
    content = document(platform, root)
    directory.mkdir(parents=True, exist_ok=True)
    out = directory / NAME
    out.write_bytes(content)
    return out


def check(platform: str, app: Path, root: Path = REPO_ROOT) -> None:
    inside = PLATFORMS[platform][2]
    if platform == "android":
        with zipfile.ZipFile(app) as apk:
            found = apk.read(inside) if inside in apk.namelist() else None
    else:
        file = app / inside
        found = file.read_bytes() if file.is_file() else None
    if found is None:
        raise Missing(f"{app} has no {inside}")
    if found != document(platform, root):
        raise Missing(f"{inside} in {app} is not the text for this source tree")


def main(argv: list[str]) -> int:
    if len(argv) != 3 or argv[0] not in ("write", "check") or argv[1] not in PLATFORMS:
        print(__doc__, file=sys.stderr)
        return 2
    command, platform, path = argv[0], argv[1], Path(argv[2])
    try:
        if command == "write":
            print(f"==> licence texts: {write(platform, path)}")
        else:
            check(platform, path)
            print(f"==> licence texts are in {path}")
    except (Missing, OSError, zipfile.BadZipFile) as error:
        print(f"mobile_backend_licences.py: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
