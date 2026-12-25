#!/usr/bin/env python3
"""Stop a desktop release whose notices leave out gpui-mobile when its code may be in the binary (#63).

    scripts/release/check_desktop_notice.py <binary with symbols> <THIRD-PARTY-NOTICES.txt>

One file of the vendored gpui-ui-kit, src/mobile/momentum.rs, derives from gpui-mobile, and only the
kit's swipe panel uses it. This passes when the notices name gpui-mobile, or when the binary's symbols
show no sign of the swipe panel or of that file. It fails when they do, and when the symbols cannot
tell: the kit's text input, which every build has, must show up in the same way.

It needs `nm` and a `c++filt` that knows Rust's v0 names (binutils 2.36 or LLVM 13, or newer).
"""
from __future__ import annotations

import re
import subprocess
import sys
from pathlib import Path

NOTICE = "Project: gpui-mobile, https://github.com/itsbalamurali/gpui-mobile"
# GNU's c++filt writes the crate's hash behind its name: gpui_ui_kit[82bf7e594712d1a1]::input.
HASH_RE = re.compile(r"\[[0-9a-f]+\]")
# A function, method, closure or drop code of the module itself. A name that has it only inside another
# type, such as Entity<gpui_ui_kit::swipe_panel::SwipePanelEntity>, is shared code and does not count.
OWN_CODE = r"(?:^|drop_[a-z_]+(?:::)?<)<*gpui_ui_kit::(?:{})::"
CODE_RE = re.compile(OWN_CODE.format("swipe_panel|mobile::momentum"))
CONTROL_RE = re.compile(OWN_CODE.format("input"))
# The thread-locals in which the two widgets keep their entities. They stay when functions are inlined.
STATE = "::SWIPE_PANEL_ENTITIES"
CONTROL_STATE = "::INPUT_ENTITIES"


def problem(names: list[str], notices: str) -> str | None:
    """Why this build may not be published, or None. `names` are its demangled symbols."""
    if NOTICE in notices:
        return None
    names = [HASH_RE.sub("", name) for name in names]
    found = [name for name in names if CODE_RE.search(name) or STATE in name]
    if found:
        return f"the binary has code derived from gpui-mobile ({len(found)} symbols, such as {found[0]})"
    controls = {
        "functions of the text input": any(
            CONTROL_RE.search(name) and CONTROL_STATE not in name for name in names
        ),
        "the text input's state": any(CONTROL_STATE in name for name in names),
    }
    missing = [what for what, there in controls.items() if not there]
    if missing:
        return f"the symbols cannot tell: no {' and no '.join(missing)} among {len(names)} names"
    return None


def plain(name: str) -> str:
    """A Rust v0 name without Mach-O's extra underscore and without a suffix such as `.llvm.55`,
    `.cold` or `$tlv$init`, which older versions of c++filt do not read. Any other name as it is."""
    return re.sub(r"^_?(_R\w+)[.$].*|^_(_R)", r"\1\2", name)


def symbols(binary: Path) -> list[str]:
    listed = subprocess.run(["nm", str(binary)], check=True, capture_output=True, text=True).stdout
    raw = [plain(line.split()[-1]) for line in listed.splitlines() if line.strip()]
    text = "\n".join(raw) + "\n"
    return subprocess.run(
        ["c++filt"], input=text, check=True, capture_output=True, text=True
    ).stdout.splitlines()


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    try:
        why = problem(symbols(Path(argv[0])), Path(argv[1]).read_text(encoding="utf-8"))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        why = f"the symbols could not be read: {error}"
    if why is None:
        print("==> gpui-mobile: named in the notices, or no sign of its code in the symbols")
        return 0
    print(f"ERROR: {why}.\nAdd the notice before publishing: docs/release-checklist.md", file=sys.stderr)
    return 1


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
