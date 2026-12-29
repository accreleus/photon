#!/usr/bin/env python3
"""The LGPL interface descriptions that code in Photon for Linux is made from, for the release's source archive.

  scripts/release/gather_interface_files.py <folder>           copies them into <folder>/interface-files
  scripts/release/gather_interface_files.py --check <folder>   compares what is there with the crates' own files

Two crates have Rust code made from descriptions of other projects that are under the LGPL-2.1-or-later: the Wayland
protocols of KDE's Plasma and the AT-SPI interfaces of GNOME. The files are taken whole, folder by folder, so a file
that a new version adds comes along. Their notices are in THIRD-PARTY-NOTICES.txt (packaging/licenses/embedded-notices.tsv).

The crates are those of shells/photon/Cargo.lock, whose checksums cargo compares when it downloads them.
Needs cargo, and the network if the crates are not there yet.
"""
from __future__ import annotations

import json
import shutil
import subprocess
import sys
from pathlib import Path

MANIFEST = Path(__file__).resolve().parents[2] / "shells/photon/Cargo.toml"
# Each crate, its folders, and a file that has to be among them.
CRATES = {
    "wayland-protocols-plasma": (
        ("plasma-wayland-protocols/src/protocols", "plasma-wayland-protocols/LICENSES"),
        "plasma-wayland-protocols/src/protocols/blur.xml",
    ),
    "atspi-common": (("xml",), "xml/Accessible.xml"),
}


def wanted() -> dict[Path, Path]:
    """Each file of the archive, below its folder, and where the crate has it."""
    command = ["cargo", "metadata", "--locked", "--format-version", "1", "--manifest-path", str(MANIFEST)]
    packages = json.loads(subprocess.run(command, check=True, stdout=subprocess.PIPE).stdout)["packages"]
    files: dict[Path, Path] = {}
    for name, (folders, known) in CRATES.items():
        found = [p for p in packages if p["name"] == name]
        if not found:
            sys.exit(f"ERROR: {name} is not in shells/photon/Cargo.lock")
        for package in found:
            crate = Path(package["manifest_path"]).parent
            if not (crate / known).is_file():
                sys.exit(f"ERROR: {name} {package['version']} has no {known}")
            for path in (p for folder in folders for p in sorted((crate / folder).rglob("*")) if p.is_file()):
                files[Path(f"{name}-{package['version']}") / path.relative_to(crate)] = path
    return files


def main() -> int:
    arguments = sys.argv[1:]
    check = "--check" in arguments and not arguments.remove("--check")
    if len(arguments) != 1 or not Path(arguments[0]).is_dir():
        sys.exit(f"usage: {sys.argv[0]} [--check] <folder>")
    there, files = Path(arguments[0]) / "interface-files", wanted()
    if not check:
        for name, path in files.items():
            (there / name).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, there / name)
    wrong = [f"{n} is missing" for n in files if not (there / n).is_file()]
    wrong += [f"{n} is not the crate's" for n, p in files.items() if (there / n).is_file() and (there / n).read_bytes() != p.read_bytes()]
    for line in wrong:
        print(f"ERROR: {there.name}/{line}", file=sys.stderr)
    if not wrong:
        print(f"==> {there.name}: {len(files)} files of {len(CRATES)} crates, each as the crate has it")
    return bool(wrong)


if __name__ == "__main__":
    sys.exit(main())
