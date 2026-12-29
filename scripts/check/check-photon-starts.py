#!/usr/bin/env python3
"""No test, script or CI job starts the Photon app with a person's own data.

    scripts/check/check-photon-starts.py            fails and names each place that is not known
    scripts/check/check-photon-starts.py --known    also prints the known places

A debug build of the macOS and Linux app does not start until it is told whose data to use
(`shells/photon/src/platform/whose_data.rs`). This keeps the answer honest. It reads the code files that
git tracks, without comments and documents, and looks for three things:

- start: a place that starts the app, or names its executable for one that does;
- installed: a place that installs the macOS app, or names an installed copy of it. An installed debug
  build uses the person's own data;
- mine: a place that sets `PHOTON_DATA` to `mine`.

Each place has to stand in KNOWN below with its number of places in that file and the reason why it is
right. Any other number fails, so a new one is seen in review. A start in a test or a script is right
when it sets `PHOTON_DATA` to an empty folder of its own, with `PHOTON_TIME_LIMIT_S`; `mine` in one
never is.

What it cannot see: a command put together from variables that name neither the app nor the script, what
a person types, and an environment that already has `PHOTON_DATA=mine` in it. A release build asks
nothing, so for one of those a start in KNOWN is all there is.

Self-test: scripts/check/test_check_photon_starts.py.
"""
import re
import subprocess
import sys
from pathlib import Path

ENDINGS = {
    ".bash", ".js", ".json", ".mjs", ".plist", ".pl", ".py", ".rs", ".sh", ".toml", ".ts", ".yaml", ".yml",
}
# Not ours, or not code that runs here. This check and its self-test spell out what they look for.
LEFT_OUT = (
    "third_party/",
    "protocol/",
    "docs/",
    "fixtures/",
    "graft/",
    ".trail/",
    "scripts/check/check-photon-starts.py",
    "scripts/check/test_check_photon_starts.py",
)

REST = r"[^\n;|&]*"  # the rest of one command
WORD_END = r"(?![\w./-])"
RULES = {
    "start": (
        r"CARGO_BIN_EXE_photon\b(?!-)",
        # The folder of the bundle's program alone, too: its name may come from a variable. Not another
        # program in there, as Chrome's.
        r"\bContents\W{1,12}(?:join\W{1,4})?MacOS\b(?!/(?!Photon\b)[A-Z])",
        r"target/(?:[\w.${}-]+/)+photon" + WORD_END,
        r"photon-macos-app\.sh" + REST + r"[\s\"']--run\b",
        r"photon-flatpak\.sh\"?" + REST + r"[\s\"']run\b",
        # A flag kept for later: `args+=(--run)`.
        r"\w\+?=\([^)\n]*(?<![\w-])--run(?![\w-])",
        r"\bflatpak" + REST + r"\brun\b(?!" + REST + r"--command)" + REST
        + r"(?:com\.accreleus\.Photon|\$\{?APP_ID)\b",
        r"\bopen\b" + REST + r"(?:Photon\.app|com\.quasar\.photon\.gpui)",
        # `cargo run` in the app's workspace starts the app, unless it names another program.
        r"\bcargo\w*(?:[ \v\\]+[^\s;|&\\]+){0,6}?[ \v\\]+run\b(?!" + REST
        + r"\s(?:-p|--package|--bin|--example)[ =](?!photon" + WORD_END + r"))",
        r"\"\$\{?EXECUTABLE\}?\"\s+(?:--|\$)",
        r"\.arg\(\s*\"--automation\"",
    ),
    "installed": (
        r"photon-build\.sh\"?" + REST + r"\bmacos\b" + REST + r"--install\b",
        r"photon-macos-app\.sh\"?" + REST + r"--install\b",
        r"\w\+?=\([^)\n]*(?<![\w-])--install(?![\w-])",
        # Also in parts: `.join("Applications").join("Photon.app")`.
        r"Applications\W{1,12}(?:join\W{1,4})?Photon\.app",
        # By its name, or by a link that it claims: macOS picks the copy.
        r"\bopen\b" + REST + r"-a\W{1,6}Photon\b",
        r"\bopen\b" + REST + r"photon://",
    ),
    "mine": (
        # `=mine`, `: mine`, `", "mine"`, `:-mine`, and PlistBuddy's `:PHOTON_DATA string mine`.
        r"PHOTON_DATA\b(?:\W|string\b|PHOTON_DATA\b){1,16}mine\b",
        r"PHOTON_DATA</key>\s*<string>mine\b",
    ),
}
RULES = {rule: re.compile("|".join(patterns)) for rule, patterns in RULES.items()}

# (file, rule): (number of places, why they are right)
CHECKED = "a file to look at, not started"
FOR_A_PERSON = "text that tells a person what to do"
KNOWN = {
    ("shells/photon/tests/whose_data.rs", "start"): (
        1, "every start is in a sandbox that allows no window, with no data or a folder with a limit"
    ),
    ("shells/photon/tests/whose_data.rs", "mine"): (1, "the refusal's text, compared"),
    ("shells/photon/e2e/src/builds.rs", "start"): (1, "the path that supervisor.rs starts"),
    ("shells/photon/e2e/src/supervisor.rs", "start"): (
        1, "`use_no_ones_data` gives it a folder and a limit, with a unit test"
    ),
    ("scripts/build/photon-macos-app.sh", "start"): (
        5, "the paths; the media probe, in a folder of its own with a limit; and --run, for a person "
           "in a terminal"
    ),
    ("scripts/lib/macos-untouched-start.sh", "start"): (
        1, "in a sandbox that allows no window and no data, with an empty home folder and a limit"
    ),
    ("scripts/build/photon-macos-app.sh", "installed"): (1, "--install, for a person"),
    ("scripts/build/photon-macos-app.sh", "mine"): (
        3, "--install and --run, for a person; and the refusal of --run without a terminal"
    ),
    ("shells/photon/src/platform/whose_data.rs", "installed"): (1, FOR_A_PERSON),
    ("shells/photon/src/platform/whose_data.rs", "mine"): (2, FOR_A_PERSON),
    ("scripts/build/photon-build.sh", "start"): (1, FOR_A_PERSON),
    ("scripts/build/photon-build.sh", "installed"): (
        2, "a person's --install, handed on: the macOS app, and an app on an iPhone or iPad"
    ),
    (".github/workflows/alpha-release.yml", "start"): (
        2, "a release binary to look at, not started; and text for a person"
    ),
    (".github/workflows/alpha-release.yml", "installed"): (2, FOR_A_PERSON),
    ("packaging/flatpak/photon-flatpak.sh", "start"): (
        1, "`run`, for a person: a release build, in the Flatpak's own folders"
    ),
    ("packaging/flatpak/com.accreleus.Photon.yml", "start"): (1, "a release binary, copied"),
    ("scripts/build/stage-gstreamer-macos.sh", "start"): (2, CHECKED),
    ("scripts/lib/macos-bundle-rpath.sh", "start"): (2, CHECKED),
    ("scripts/lib/macos-media-probe.sh", "start"): (1, "folders to look into, nothing started"),
    ("scripts/release/test_rust_std.py", "start"): (2, "a made-up bundle to look at, not started"),
    ("scripts/release/runtime_notices.py", "start"): (1, CHECKED),
    ("scripts/release/test_runtime_notices.py", "start"): (1, "a made-up bundle to look at, not started"),
    ("scripts/release/check-macos-bundle-licences.sh", "start"): (1, CHECKED),
    ("scripts/release/package-macos.sh", "start"): (1, CHECKED),
    ("scripts/release/test-package-macos-layout.sh", "start"): (1, CHECKED),
    ("scripts/release/test_macos_stun_signing.py", "start"): (
        1, "the media probe, with --probe, in an empty home folder with a limit"
    ),
}


def without_comments(path, text):
    """`text` with its whole-line comments empty, so line numbers stay."""
    if path.endswith(".plist"):
        return re.sub(r"<!--.*?-->", lambda m: "\n" * m.group().count("\n"), text, flags=re.S)
    slashes = path.endswith((".rs", ".js", ".mjs", ".ts"))
    mark = re.compile(r"[ \t]*//" if slashes else r"[ \t]*#")
    return "\n".join("" if mark.match(line) else line for line in text.split("\n"))


def places(path, text):
    """Every (rule, line number, line) in the file."""
    code = without_comments(path, text)
    # A command that goes on in the next line is one: after a backslash, before a flag of its own (a
    # folded text in YAML), and in a program inside brackets or a chain of calls. `\v` keeps the count
    # of lines.
    joined = re.sub(r"\\\n", "\\\\\v", code)
    joined = re.sub(r"\n(?=[ \t]+--\w)", "\v", joined)
    if path.endswith((".rs", ".py", ".js", ".mjs", ".ts")):
        joined = re.sub(r"(?<=[(\[{,])\n|\n(?=[ \t]*[.)\]}])", "\v", joined)
    lines = code.split("\n")
    found = []
    for rule, pattern in RULES.items():
        for match in pattern.finditer(joined):
            number = len(re.findall(r"[\n\v]", joined[: match.start()]))
            found.append((rule, number + 1, lines[number].strip()))
    return found


def check(files, known):
    """`files`: path to text. The complaints, and the known places as they are."""
    complaints, seen = [], []
    counted = {}
    for path, text in sorted(files.items()):
        for rule, number, line in places(path, text):
            counted.setdefault((path, rule), []).append((number, line))
    for (path, rule), found in counted.items():
        expected, reason = known.get((path, rule), (0, None))
        if len(found) == expected:
            seen += [f"{path}:{number}: {rule}: {reason}" for number, _ in found]
            continue
        complaints.append(f"{path}: {rule}: {len(found)} places, {expected} known")
        complaints += [f"    {path}:{number}: {line}" for number, line in found]
    for (path, rule), (expected, _) in known.items():
        if (path, rule) not in counted:
            complaints.append(f"{path}: {rule}: no place left, {expected} known: take the entry out")
    return complaints, seen


def tracked(root):
    names = subprocess.run(
        ["git", "-C", str(root), "ls-files", "-z"], check=True, capture_output=True, text=True
    ).stdout.split("\0")
    files = {}
    for name in names:
        path = root / name
        if not name or name.startswith(LEFT_OUT) or not path.is_file():
            continue
        shebang = not path.suffix and path.open("rb").read(2) == b"#!"
        if path.suffix in ENDINGS or shebang:
            files[name] = path.read_text(encoding="utf-8", errors="replace")
    return files


def main(arguments):
    if arguments not in ([], ["--known"]):
        sys.exit(__doc__.split("\n\n")[1])
    files = tracked(Path(__file__).resolve().parents[2])
    complaints, seen = check(files, KNOWN)
    if arguments:
        print("\n".join(seen))
    if complaints:
        print("ERROR: a place that starts or installs Photon, or uses a person's own data, is not known:")
        print("\n".join(complaints))
        print("A test or a script starts it with PHOTON_DATA=<an empty folder of its own> and")
        print("PHOTON_TIME_LIMIT_S=<seconds>. Then add the place to KNOWN in this check, with the reason.")
        return 1
    print(f"ok: {len(files)} files, {len(seen)} known places, none uses a person's own data unasked")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
