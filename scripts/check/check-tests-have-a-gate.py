#!/usr/bin/env python3
"""Every Rust test function of the repository is run by a gate, or stands in a list with a reason.

    scripts/check/check-tests-have-a-gate.py            fails and names the tests that no gate runs
    scripts/check/check-tests-have-a-gate.py --gates    also prints each command and its test count

A test behind a Cargo feature or a target is compiled only where a gate asks for it, and a gate that
does not ask is green without a word. This reads the source, the manifests and the gates' own files;
it builds nothing and takes about two seconds. A file with tests that no module names is found too.

- A gate is a workflow in `.github/workflows` or the Mac's `check-photon-macos.sh`, with every script
  in `scripts/check` that one of them starts. A script that nothing starts is no gate.
- Its commands are the `cargo test` and `rustc --test` lines in those files, read as written: folder,
  packages, features, `--lib`, `--test`, name filters, `--skip`, and the system of the job. A
  `rustc --test` in a `for name in …; do` loop is one command for each name.
- Known exceptions are in `tests-without-a-gate.txt` beside this file, each with its reason and its
  number of tests. Any other number fails the check, so an exception cannot hide a new test. Only
  upstream's own tests in a vendored crate can stand there without a number.

What it cannot see:
- tests of a crate that cargo downloads: a `rustc --test` line whose file a command found (`$(…)`) is
  no gate of this repository's tests;
- whether a command is reached: one behind a variable, a step's `if:` or a `uname` branch counts as
  run. And the answer joins the gates: the local one, and workflows that are started by hand;
- tests that a macro makes, `#[rstest]` and `#[test_case]` among them: they are not noticed at all.
  Only a `#[test]` written inside a macro's own body, or inside a function, is reported, as
  unreadable;
- `cfg_attr`: a `#[test]`, `#[ignore]`, `#[path]` or `#[cfg]` that stands inside one;
- `cfg` names that a build script sets, except those of `shells/photon` (`shell_cfgs`). An unknown name
  counts as not set, so such a test is reported rather than missed;
- whether a test does anything: one marked `#[ignore]`, or one that returns early on a machine without
  the hardware, counts as run. Examples in the documentation are not looked at.

Self-test: scripts/check/test_check_tests_have_a_gate.py.
"""
import re
import shlex
import sys
from collections import defaultdict
from pathlib import Path
from typing import NamedTuple

try:
    import tomllib
except ImportError:
    sys.exit("ERROR: check-tests-have-a-gate.py needs Python 3.11 or later, for `tomllib`")

LOCAL_GATE = "scripts/check/check-photon-macos.sh"
EXCEPTIONS = "scripts/check/tests-without-a-gate.txt"
VENDORED = "vendored, not built here"
SKIPPED_FOLDERS = ("target", "build", "spike", "protocol", "node_modules", ".git")


class Unreadable(Exception):
    pass


# --- the gates --------------------------------------------------------------------------


class Gate(NamedTuple):
    file: str
    system: str  # "macos" or "linux"
    folder: str  # the workspace, from the repository's root
    words: tuple  # after `cargo test`, or ("rustc", <source file>)


def logical_lines(text, yaml):
    """The file's commands, one to a line: no comments, continued and folded lines joined."""
    text = re.sub(r"\\\n\s*", " ", text)
    if yaml:
        fold = r"^( *)(run: )>-?\n((?:\1 +.*\n|\s*\n)+)"
        text = re.sub(
            fold, lambda m: m[1] + m[2] + " ".join(m[3].split()) + "\n", text, flags=re.M
        )
    return [line for line in text.split("\n") if not line.lstrip().startswith("#")]


def expand(word, names):
    for _ in range(3):
        word = re.sub(r"\$\{?(\w+)\}?", lambda m: names.get(m[1], m[0]), word)
    return word


def gates_in(root, file, system, found, seen):
    if (file, system) in seen:
        return
    seen.add((file, system))
    yaml, folder, usual = file.endswith(".yml"), ".", None
    names, loops = {"REPO_ROOT": ".", "repo_root": "."}, {}
    lines = logical_lines((root / file).read_text(), yaml)
    for at, line in enumerate(lines):
        if yaml and re.match(r"  [\w-]+:\s*$", line):
            folder, usual = ".", None  # the next job
        elif yaml and re.match(r"    steps:", line):
            usual = folder  # the job's `defaults`
        elif yaml and line.startswith("      - "):  # the next step; its keys come in any order
            step = [line]
            for later in lines[at + 1 :]:
                if later.strip() and not later.startswith("        "):
                    break
                step.append(later)
            own = re.search(r"^      (?:- |  )working-directory:\s*(\S+)", "\n".join(step), re.M)
            folder = own[1] if own else usual
        elif m := re.match(r"\s*runs-on:\s*(\S.*)", line):
            system = "macos" if "macos" in m[1] and "ubuntu" not in m[1] else "linux"
        elif usual is None and (m := re.match(r"\s*working-directory:\s*(\S+)", line)):
            folder = m[1]  # under the job's `defaults`; a step's own is read above
        elif m := re.match(r"\s*(\w+)=(\"[^\"]*\"|[\w./,$-]+)\s*$", line):
            names[m[1]] = m[2].strip('"')
            loops.pop(m[1], None)
        elif m := re.match(r"\s*(?:for (\w+) in ([\w$ -]+);\s*do\s*$|for\b|while\b|until\b|done\b)", line):
            loops = {m[1]: expand(m[2], names).split()} if m[1] else {}
        starts = r"(?:^\s*|\brun: |\bbash \"?(?:\$\w+/)?)(scripts/check/[\w-]+\.sh)"
        for script in re.findall(starts, line):
            if script != file and (root / script).exists():
                gates_in(root, script, system, found, seen)
        line = re.sub(r"\b(?:echo|run) (\"[^\"]*\"|'[^']*')", "", line)  # a title, not a command
        if m := re.search(r"\bcargo(_photon|_root)?\"?\s+(?:\"?\+\S+\s+)?test\b(.*)", line):
            words = shlex.split(re.split(r"\s(?:\|\||&&|\||>)\s", m[2])[0].rstrip(")"))
            place = {"_photon": "shells/photon", "_root": "."}.get(m[1], folder)
            if "--no-run" not in words:
                found.append(Gate(file, system, place, tuple(expand(w, names) for w in words)))
        elif re.search(r"\brustc\b.*\s--test\b", line):
            source = next(w for w in shlex.split(line) if w.endswith(".rs"))
            # In a loop over names (`for name in $files; do`): one command for each of them.
            looped = [(k, v) for k, v in loops.items() if re.search(rf"\$\{{?{k}\b", source)]
            for more in [{k: value} for k, v in looped for value in v] or [{}]:
                path = Path(expand(source, names | more)).as_posix()
                if "$(" in path:  # a command found it: a file of a crate that is not here
                    continue
                if not (root / path).is_file():
                    raise Unreadable(f"{file}: which file is {source}, in `rustc --test`?")
                found.append(Gate(file, system, ".", ("rustc", path)))


def all_gates(root):
    found, seen = [], set()
    for workflow in sorted((root / ".github/workflows").glob("*.yml")):
        gates_in(root, workflow.relative_to(root).as_posix(), "linux", found, seen)
    gates_in(root, LOCAL_GATE, "macos", found, seen)
    return list(dict.fromkeys(found))


# --- the tests --------------------------------------------------------------------------


class Test(NamedTuple):
    path: str  # `module::name`, as libtest prints it
    file: str
    line: int  # with the file, what tells two functions of the same name apart
    conditions: tuple


def masked(text):
    """The source with comments, strings and characters blanked, so that braces can be counted."""
    out, at = list(text), 0
    token = re.compile(
        r"//[^\n]*|/\*|\bb?r(#*)\"|b?\"|b?'(?:\\(?:[^u]|u\{[^}]*\})|[^\\'])'"
    )
    while m := token.search(text, at):
        end = m.end()
        if m[0] == "/*":
            depth = 1
            while depth and end < len(text):
                step = {"/*": 1, "*/": -1}.get(text[end : end + 2], 0)
                depth, end = depth + step, end + (2 if step else 1)
        elif m[1] is not None:
            end = text.index('"' + m[1], end) + 1 + len(m[1])
        elif m[0].endswith('"') and not m[0].startswith("//"):
            while text[end] != '"':
                end += 2 if text[end] == "\\" else 1
            end += 1
        for i in range(m.start(), min(end, len(text))):
            if out[i] != "\n":
                out[i] = " "
        at = end
    return "".join(out)


def closing(text, at):
    """Where the bracket that opens at `at` closes."""
    pair, depth = {"{": "}", "[": "]"}[text[at]], 0
    for i in range(at, len(text)):
        depth += (text[i] == text[at]) - (text[i] == pair)
        if not depth:
            return i
    raise Unreadable("a bracket is never closed")


ITEM = re.compile(r"#(!?)\[|\b(include)!\(|\bmod\s+(\w+)\s*([;{])|\bfn\s+(\w+)|[;{}]")
IS_TEST = re.compile(r"(\w+::)*(test|wasm_bindgen_test)\b")


def read_tests(root, file, found, seen, conditions=(), module=(), is_root=True):
    text = file.read_text()
    seen.add(file.resolve())
    code = masked(text)
    beside = file.parent if is_root or file.name == "mod.rs" else file.parent / file.stem

    def conds(attributes):
        return tuple(a[4:-1] for a in attributes if re.match(r"cfg\s*\(", a))

    def read(at, end, conditions, module, beside):
        attributes = []
        while m := ITEM.search(code, at, end):
            at = m.end()
            if m[0].startswith("#"):
                at = closing(code, m.end() - 1) + 1
                attribute = text[m.end() : at - 1].strip()
                if m[1]:
                    conditions += conds([attribute])
                else:
                    attributes.append(attribute)
                continue
            if m[2]:
                name = re.match(r'\s*"([^"]+)"', text[m.end() :])
                if name:  # its items stand here as if written here
                    source = file.parent / name[1]
                    inner = conditions + conds(attributes)
                    read_tests(root, source, found, seen, inner, module, True)
            elif m[3]:
                inner, name = conditions + conds(attributes), m[3]
                named = [a for a in attributes if re.match(r"path\s*=", a)]
                if m[4] == "{":
                    at = closing(code, m.end() - 1) + 1
                    read(m.end(), at - 1, inner, module + (name,), beside / name)
                else:
                    places = [beside / f"{name}.rs", beside / name / "mod.rs"]
                    if named:
                        places = [file.parent / re.search(r'"(.*)"', named[0])[1]]
                    source = next((p for p in places if p.exists()), None)
                    if source is None:
                        raise Unreadable(f"{file.relative_to(root)}: no file for `mod {name}`")
                    inside = module + (name,)
                    read_tests(root, source, found, seen, inner, inside, bool(named))
            elif m[5] or m[0] == "{":
                if m[5] and any(IS_TEST.match(a) for a in attributes):
                    where = file.relative_to(root).as_posix()
                    path = "::".join(module + (m[5],))
                    line = code.count("\n", 0, m.start()) + 1
                    found.append(Test(path, where, line, conditions + conds(attributes)))
                body = m if m[0] == "{" else re.compile(r"[;{]").search(code, at, end)
                at = body.end()
                if body[0] == "{":
                    at = closing(code, body.start()) + 1
                    if re.search(r"#\[(\w+::)*test\b", code[body.start() : at]):
                        line = code.count("\n", 0, body.start()) + 1
                        where = f"{file.relative_to(root)}:{line}"
                        raise Unreadable(f"{where}: a #[test] inside a function or a macro")
            attributes = []

    read(0, len(code), tuple(conditions), tuple(module), beside)


class Program(NamedTuple):
    package: str
    kind: str  # "lib", "bin" or "test"
    name: str
    required: frozenset  # the features without which Cargo leaves the program out
    tests: list


def packages_of(root):
    found = {}
    for manifest in sorted(root.glob("**/Cargo.toml")):
        folder = manifest.parent.relative_to(root)
        if not any(part in SKIPPED_FOLDERS for part in folder.parts):
            content = tomllib.loads(manifest.read_text())
            if "package" in content:
                found[content["package"]["name"]] = (manifest.parent, content)
    return found


def targets(folder, manifest, kind):
    """The package's programs of one kind, as Cargo finds them: (kind, name, file, table)."""
    home, package = {"bin": "src/bin", "test": "tests"}[kind], manifest["package"]
    found = {}
    if package.get(f"auto{kind}s", True):
        found = {file: {"name": file.stem} for file in folder.glob(f"{home}/*.rs")}
        for file in folder.glob(f"{home}/*/main.rs"):
            found[file] = {"name": file.parent.name}
        if kind == "bin":
            found[folder / "src/main.rs"] = {"name": package["name"]}
    for table in manifest.get(kind, []):
        name = table["name"]
        usual = [f"{home}/{name}.rs", f"{home}/{name}/main.rs"]
        if kind == "bin" and name == package["name"]:
            usual.append("src/main.rs")
        places = [folder / place for place in ([table["path"]] if "path" in table else usual)]
        found[next((p for p in places if p.exists()), places[0])] = table
    return [(kind, table["name"], file, table) for file, table in sorted(found.items())]


def programs_of(root, packages, seen):
    for name, (folder, manifest) in packages.items():
        sources = [("lib", name, folder / manifest.get("lib", {}).get("path", "src/lib.rs"), {})]
        sources += targets(folder, manifest, "bin") + targets(folder, manifest, "test")
        for kind, program, file, given in sources:
            if not file.exists():
                continue
            tests = []
            if given.get("harness", True):
                read_tests(root, file, tests, seen)
            else:  # a program with a `main` of its own is one test
                seen.add(file.resolve())
                head = re.findall(r"^#!\[cfg\((.*)\)\]", file.read_text(), re.M)
                where = file.relative_to(root).as_posix()
                tests.append(Test("(the whole program)", where, 1, tuple(head)))
            required = frozenset(given.get("required-features", ()))
            yield Program(name, kind, program, required, tests)


# --- which command runs which test ------------------------------------------------------


def dependency(manifest, name):
    tables = [manifest, *manifest.get("target", {}).values()]
    for table in tables:
        for key, value in table.get("dependencies", {}).items():
            if isinstance(value, dict) and value.get("package", key) == name:
                yield key, value


def with_features(manifest, wanted):
    """The features that `wanted` turns on, and what they ask of dependencies ("dependency/x")."""
    table, on, todo = manifest.get("features", {}), set(), list(wanted)
    while todo:
        feature = todo.pop()
        if feature not in on:
            on.add(feature)
            todo += table.get(feature, [])
    return on


def features_for(packages, selected, words, default):
    """Each selected package's features: asked for, or turned on by another selected package."""
    result = {}
    for name in selected:
        folder, manifest = packages[name]
        wanted = {w for w in words if "/" not in w and w in manifest.get("features", {})}
        wanted |= {w.split("/")[1] for w in words if w.startswith(name + "/")}
        member = "third_party" not in folder.parts
        if default and member:
            wanted.add("default")
        result[name] = with_features(manifest, wanted)
    for name in selected:
        for user in selected:
            for key, value in dependency(packages[user][1], name):
                asked = set(value.get("features", ()))
                if value.get("default-features", True):
                    asked.add("default")
                for f in result[user]:
                    owner, _, feature = f.partition("/")
                    if owner.rstrip("?") == key and feature:
                        asked.add(feature)
                result[name] |= with_features(packages[name][1], asked)
    return result


def shell_cfgs(system, features):
    """What `shells/photon/build.rs` (`platform_cfgs`) sets."""
    if "platform-stub" in features and not (system == "macos" and "platform-macos" in features):
        return {"photon_stub"}
    if f"platform-{system}" in features:
        return {f"photon_{system}"} | ({"photon_keychain"} if system == "macos" else set())
    return set()


def surroundings(package, system, features):
    on = {"test", "unix", "debug_assertions", ("target_os", system), ("target_family", "unix")}
    on |= {("target_pointer_width", "64")} | {("feature", f) for f in features}
    if system == "macos":
        on |= {("target_vendor", "apple"), ("target_arch", "aarch64")}
    else:
        on |= {("target_env", "gnu"), ("target_arch", "x86_64")}
    return on | (shell_cfgs(system, features) if package == "photon" else set())


def holds(condition, on):
    words = re.findall(r'\w+|"[^"]*"|[(),=]', re.sub(r"//[^\n]*", "", condition))

    def term():
        word = words.pop(0)
        if word in ("all", "any", "not") and words and words[0] == "(":
            words.pop(0)
            values = []
            while words[0] != ")":
                values.append(term())
                if words[0] == ",":
                    words.pop(0)
            words.pop(0)
            if word == "not":
                return not values[0]
            return all(values) if word == "all" else any(values)
        if words and words[0] == "=":
            words.pop(0)
            return (word, words.pop(0).strip('"')) in on
        return word in on

    return term()


def runs(gate, packages, programs):
    """The tests that `gate` compiles and does not filter out."""
    if gate.words[0:1] == ("rustc",):  # one file by itself: what stands around it does not count
        tests, here = [], surroundings(None, gate.system, set())
        read_tests(packages["."], packages["."] / gate.words[1], tests, set())
        return {(gate.words[1], t) for t in tests if all(holds(c, here) for c in t.conditions)}
    words, names, features, only, filters, skips = list(gate.words), [], [], [], [], []
    default, every, own = True, False, False
    while words:
        word = words.pop(0)
        if word == "--":
            own = True
        elif word in ("-p", "--package"):
            names.append(words.pop(0))
        elif word == "--features":
            features += re.split(r"[ ,]", words.pop(0))
        elif word == "--test":
            only.append(("test", words.pop(0)))
        elif word == "--skip":
            skips.append(words.pop(0))
        elif word == "--lib":
            only.append(("lib", None))
        elif word == "--no-default-features":
            default = False
        elif word == "--workspace":
            every = True
        elif not word.startswith("-"):
            filters.append(word)
        elif not own and word not in ("--locked", "--no-fail-fast"):
            raise Unreadable(f"{gate.file}: `cargo test {word}` is not known to this check")
    members = tomllib.loads((packages["."] / gate.folder / "Cargo.toml").read_text())
    if not names:
        here = members.get("package", {}).get("name")
        names = [here] if here and not every else []
    if not names:
        inside = [packages["."] / gate.folder / m for m in members["workspace"]["members"]]
        names = [n for n, p in packages.items() if n != "." and p[0] in inside]
    if unknown := [n for n in names if n not in packages]:
        command = " ".join(gate.words)
        raise Unreadable(f"{gate.file}: no package {unknown[0]} (in `cargo test {command}`)")
    on = features_for(packages, names, features, default)
    found = set()
    for p in programs:
        if p.package not in names or not p.required <= on[p.package]:
            continue
        if only and (p.kind, None) not in only and (p.kind, p.name) not in only:
            continue
        here = surroundings(p.package, gate.system, on[p.package])
        for t in p.tests:
            if filters and not any(f in t.path for f in filters):
                continue
            if any(s in t.path for s in skips) or not all(holds(c, here) for c in t.conditions):
                continue
            found.add((p.package, p.kind, p.name, t))
    return found


# --- the answer -------------------------------------------------------------------------


def exceptions(root):
    """`<file, folder/ or file::test> | <number of tests> | <reason>` on each line."""
    file = root / EXCEPTIONS
    for number, line in enumerate(file.read_text().splitlines() if file.exists() else [], 1):
        if line.strip() and not line.startswith("#"):
            if "|" not in line:
                raise Unreadable(f"{EXCEPTIONS}:{number}: no reason")
            place, *count, reason = (part.strip() for part in line.split("|", 2))
            vendored = place.startswith("third_party/") and VENDORED in reason
            if not re.search(r"#\d+", reason) and not vendored:
                raise Unreadable(
                    f'{EXCEPTIONS}:{number}: no issue number, and not "{VENDORED}" of third_party/'
                )
            if not vendored and not count:
                raise Unreadable(f"{EXCEPTIONS}:{number}: no number of tests")
            if count and not count[0].isdigit():
                raise Unreadable(f"{EXCEPTIONS}:{number}: {count[0]!r} is no number of tests")
            yield place, int(count[0]) if count else None


def covers(place, test):
    if place.endswith("/"):
        return test.file.startswith(place)
    return place in (test.file, f"{test.file}::{test.path.split('::')[-1]}")


def check(root, show_gates=False):
    """The lines to print, and whether everything is in order."""
    packages = packages_of(root)
    seen = set()
    programs = list(programs_of(root, packages, seen))
    # A file that no `mod` or `include!` names: Cargo never compiles it, and says nothing.
    missing = {
        Test("(a file that no module names)", file.relative_to(root).as_posix(), 1, ())
        for folder, _ in packages.values()
        for file in folder.glob("**/*.rs")
        if not any(part in SKIPPED_FOLDERS for part in file.relative_to(root).parts)
        and file.resolve() not in seen
        and re.search(r"#\[(\w+::)*test\b", masked(file.read_text()))
    }
    packages["."] = root
    gated = set()
    lines = []
    for gate in all_gates(root):
        ran = runs(gate, packages, programs)
        gated |= ran
        if show_gates:
            command = " ".join(gate.words)
            lines.append(f"{len(ran):5} {gate.file} ({gate.system}, {gate.folder}): {command}")
        if not ran:
            lines.append(f"ERROR: {gate.file} runs no test: {' '.join(gate.words)}")
    good = not any(line.startswith("ERROR") for line in lines)
    every = [t for p in programs for t in p.tests]
    # One source file can be in several programs: a test is missing when none of them is run.
    ran_somewhere = {(t.file, t.line) for *_, t in gated}
    missing |= {t for t in every if (t.file, t.line) not in ran_somewhere}
    unlisted = set(missing)
    for place, count in exceptions(root):
        held = {t for t in missing if covers(place, t)}
        unlisted -= held
        if not held:
            good = False
            lines.append(f"ERROR: {EXCEPTIONS}: nothing is held back any more by {place}")
        elif count not in (None, len(held)):
            good = False
            lines.append(f"ERROR: {EXCEPTIONS}: {place} holds back {len(held)} tests, not {count}")
    by_file = defaultdict(list)
    for t in unlisted:
        by_file[t.file].append(t)
    for file, tests in sorted(by_file.items()):
        good = False
        behind = sorted({" ".join(c.split()) for t in tests for c in t.conditions if c != "test"})
        lines.append(f"ERROR: no gate runs {len(tests)} test(s) of {file}")
        lines += [f"         behind cfg({c})" for c in behind]
        lines += [f"         {t.path}" for t in sorted(tests)[:5]]
        if len(tests) > 5:
            lines.append(f"         and {len(tests) - 5} more")
    listed = len(missing) - len(unlisted)
    lines.append(f"{len(every)} tests, {listed} known to run in no gate ({EXCEPTIONS})")
    if not good:
        lines.append(
            "What to do: add a gate that compiles and picks the test, or a line with a reason in "
            f"{EXCEPTIONS}. `--gates` shows what each command runs."
        )
    return lines, good


def main():
    root = Path(__file__).resolve().parents[2]
    try:
        lines, good = check(root, "--gates" in sys.argv[1:])
    except Unreadable as error:
        lines, good = [f"ERROR: {error}"], False
    print("\n".join(lines))
    return 0 if good else 1


if __name__ == "__main__":
    sys.exit(main())
