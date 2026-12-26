#!/usr/bin/env python3
"""Fail when the app can draw a character on /play that no font of the browser build has.

A canvas has only the faces that scripts/web/build-play.sh ships (shells/photon-web/src/fonts.rs): one
that lacks a character falls back to another of them, never to the system's. What none of them has is an
empty box, or for an emoji whatever the browser itself draws (#187, #212). Draw such a mark as a vector
icon (`glyphs.rs`, `theme::text_glyph`) instead.

This reads every string and character literal, comments and tests aside, of the app
(shells/photon/src), its browser shell (shells/photon-web/src), the core's words (core/src) and those
files of the toolkit (third_party/gpui_ui_kit/src) that the app's imports reach, and looks each
character up in the character tables of the shipped fonts. Text from a server is not known here. Nothing
is built and no browser is needed.

A character that is in the source and never drawn on /play stands in NOT_DRAWN with its reason, a fault
that is known and still open in KNOWN_GAPS. An entry that no longer applies fails too, and so does a
folder or a file of the toolkit that is not where this check looks for it.

Usage:
    scripts/check/check-web-glyphs.py [<repository root>]

Self-test: scripts/check/test_check_web_glyphs.py.
"""
from __future__ import annotations

import bisect
import re
import struct
import sys
import unicodedata
from pathlib import Path

APP = "shells/photon/src"
SOURCES = (APP, "shells/photon-web/src", "core/src")
KIT = "third_party/gpui_ui_kit/src"
BUILD = "scripts/web/build-play.sh"

# (file, characters, why they are never drawn on /play)
NOT_DRAWN: list[tuple[str, str, str]] = [
    (
        f"{APP}/platform/keys.rs",
        "\u2303\u2325\u2318",  # ⌃⌥⌘
        "an Apple system's modifier signs; a browser build is Os::Linux (asserted there) and says Ctrl+Alt",
    ),
    (
        f"{APP}/launcher_files.rs",
        "\u034f\u061c\u115f\u1160\u17b4\u17b5\u180b\u180f\u200f\u202a\u202e\u2060\u206f\u3164"
        "\ufe00\ufe0f\uffa0\ufff0\ufff8\U0001bca0\U0001bca3\U0001d173\U0001d17a\U000e0000"
        "\U000e0fff",
        "the invisible characters that are taken out of a name",
    ),
    (f"{APP}/model/library.rs", "\u036f", "the end of the range of combining marks that a search ignores"),
]
# As NOT_DRAWN, for what /play does draw and cannot: a known fault that is still open.
KNOWN_GAPS: list[tuple[str, str, str]] = [
    (
        f"{APP}/model/account.rs",
        "日本語한국어简体中文",
        "names of languages in Account > Region; the browser build has no CJK font (#370)",
    ),
]

# The toolkit's files behind each name that the app takes from it (globs; none: nothing is drawn).
KIT_FILES: dict[str, tuple[str, ...]] = {
    "Button": ("button.rs", "button/*.rs"),
    "Card": ("card.rs",),
    "Checkbox": ("checkbox.rs",),
    "EmptyState": ("empty_state.rs",),
    "Input": ("input.rs", "input/*.rs"),
    "KeyboardShortcutLabel": ("keyboard_shortcut_label.rs",),
    **dict.fromkeys(
        (
            "AccessibilityExt AccessibilityNode AccessibilityTree AriaLive AriaProps AriaRole AriaState "
            "DesignSystem DesignSystemState FocusTrap InputKind Theme ThemeState ThemeVariant accessibility "
            "apply_native_accessibility clear_all_input_states close_input_edit cycle_index focus_handle_for "
            "input new_password_input secure_text_input"
        ).split(),
        (),
    ),
}

TEST_FILE = re.compile(r"(?:/|_)tests?\.rs$|/tests/")


def fonts(root: Path) -> list[Path]:
    """The faces that build-play.sh copies: the words of its `for face in … ; do`."""
    loop = re.search(r"for face in (.*?); do", (root / BUILD).read_text(), re.S)
    if not loop:
        raise SystemExit(f"ERROR: {BUILD} has no list of faces that this check can read")
    paths = []
    for word in loop[1].replace("\\\n", " ").replace('"', "").split():
        word = word.replace("$REPO_ROOT/", "").replace("$CRATE/", "shells/photon-web/")
        braces = re.fullmatch(r"([^{}]*)\{([^{}]*)\}([^{}]*)", word)
        names = [braces[1] + name + braces[3] for name in braces[2].split(",")] if braces else [word]
        paths += [root / name for name in names]
    return paths


def characters(font: bytes) -> set[int]:
    """The code points a TrueType font has a glyph for (its `cmap`, formats 4 and 12)."""
    u16 = lambda at: struct.unpack_from(">H", font, at)[0]
    u32 = lambda at: struct.unpack_from(">I", font, at)[0]
    tables = {font[12 + 16 * i : 16 + 16 * i]: u32(20 + 16 * i) for i in range(u16(4))}
    cmap, found = tables[b"cmap"], set()
    for i in range(u16(cmap + 2)):
        at = cmap + u32(cmap + 8 + 8 * i)
        if u16(at) == 4:
            size = u16(at + 6)
            for segment in range(at + 14, at + 14 + size, 2):
                end, start = u16(segment), u16(segment + size + 2)
                delta, offset_at = u16(segment + 2 * size + 2), segment + 3 * size + 2
                offset = u16(offset_at)
                for code in range(start, min(end, 0xFFFE) + 1):
                    glyph = u16(offset_at + offset + 2 * (code - start)) if offset else code + delta
                    if glyph & 0xFFFF:
                        found.add(code)
        elif u16(at) == 12:
            for group in range(u32(at + 12)):
                start, end, _ = struct.unpack_from(">III", font, at + 16 + 12 * group)
                found.update(range(start, end + 1))
    return found


TOKEN = re.compile(
    r"""(?P<comment>//[^\n]*|/\*.*?\*/|\#!?\[doc\s*=\s*"(?:\\.|[^"\\])*"\])
    |b?r(?P<hashes>\#*)"(?P<raw>.*?)"(?P=hashes)
    |b?"(?P<string>(?:\\.|[^"\\])*)"
    |b?'(?P<char>\\u\{[^}]*\}|\\.[0-9a-fA-F]?|[^\\'\n])'
    |(?P<test>\#\[cfg\((?:all\()?test\b[^\]]*\])
    |(?P<open>\{)|(?P<close>\})|(?P<end>;)""",
    re.S | re.X,
)


def literals(source: str):
    """(line, text) of every string and character literal outside comments and `#[cfg(test)]` items."""
    lines = [at.start() for at in re.finditer("\n", source)]
    depth, skip = 0, None  # skip: None, "item" (the test item's start), or the depth its body closes to
    for token in TOKEN.finditer(source):
        kind = token.lastgroup
        if kind == "test" and skip is None:
            skip = "item"
        elif kind == "open":
            skip = depth if skip == "item" else skip
            depth += 1
        elif kind == "close":
            depth -= 1
            # An item can end with what holds it: a struct's last field.
            skip = None if skip in ("item", depth) else skip
        elif kind == "end":
            skip = None if skip == "item" else skip
        elif kind in ("raw", "string", "char") and skip is None:
            text = token[kind]
            if kind != "raw":
                text = re.sub(r"\\u\{([0-9a-fA-F_]+)\}", lambda m: chr(int(m[1].replace("_", ""), 16)), text)
            yield bisect.bisect_left(lines, token.start()) + 1, text


def kit_files(root: Path) -> tuple[list[Path], list[str]]:
    """The toolkit's files behind the names that the app takes from it, and a problem for each name that
    KIT_FILES does not know."""
    names: dict[str, str] = {}
    for directory in (APP, "shells/photon-web/src"):
        for path in sorted((root / directory).rglob("*.rs")):
            if TEST_FILE.search(path.as_posix()):
                continue
            text = re.sub(r"//[^\n]*|\"(?:\\.|[^\"\\])*\"", "", path.read_text())
            for used in re.findall(r"\bgpui_ui_kit::((?:\w+::)*(?:\w+|\{[^;]*?\}))", text):
                for name in re.findall(r"\w+", re.sub(r"\bas \w+", "", used)):
                    names.setdefault(name, str(path.relative_to(root)))
    problems = [
        f"{file}: `{name}` of the toolkit is new here: add its files to KIT_FILES in this check"
        for name, file in sorted(names.items())
        if name not in KIT_FILES
    ]
    files = []
    for name, globs in KIT_FILES.items():
        for glob in globs:
            found = [path for path in sorted((root / KIT).glob(glob)) if not TEST_FILE.search(path.as_posix())]
            if not found:
                problems.append(f"{KIT}/{glob}: no such file: correct KIT_FILES[{name!r}] in this check")
            if name in names:
                files += found
    return files, problems


def check(root: Path) -> list[str]:
    have: set[int] = set()
    for font in fonts(root):
        have |= characters(font.read_bytes())
    files, problems = kit_files(root)
    for directory in SOURCES:
        found = [path for path in sorted((root / directory).rglob("*.rs")) if not TEST_FILE.search(path.as_posix())]
        if not found:
            problems.append(f"{directory}: no source files: correct SOURCES in this check")
        files += found
    allowed = {(file, char): False for file, chars, _ in NOT_DRAWN + KNOWN_GAPS for char in chars}
    for path in files:
        file = str(path.relative_to(root))
        for line, text in literals(path.read_text()):
            # Kickers are drawn in upper case.
            for char in sorted(set(text) | set(text.upper())):
                if ord(char) < 0x20 or ord(char) in have:
                    continue
                if (file, char) in allowed:
                    allowed[file, char] = True
                    continue
                name = unicodedata.name(char, "no name")
                problems.append(f"{file}:{line}: {char!r} (U+{ord(char):04X}, {name}) is in no font of the browser build")
    problems += [
        f"NOT_DRAWN or KNOWN_GAPS: {file} has no {char!r} (U+{ord(char):04X}) any more; take it out"
        for (file, char), seen in allowed.items()
        if not seen
    ]
    return problems


def main() -> int:
    root = Path(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).parents[2]).resolve()
    problems = check(root)
    if problems:
        print("ERROR: characters that /play cannot draw (use a vector icon, theme::text_glyph):", file=sys.stderr)
        print("\n".join(f"  {problem}" for problem in problems), file=sys.stderr)
        return 1
    print(f"web glyphs: OK (the app's own text, against {len(fonts(root))} shipped fonts)")
    for file, chars, why in KNOWN_GAPS:
        print(f"  still open: {chars} ({file}): {why}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
