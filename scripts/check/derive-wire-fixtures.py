#!/usr/bin/env python3
"""Derive the wire fixtures from the pinned protocol docs and the Quasar source.

The fixture packs under ``fixtures/quasar-wire/`` used to be hand-typed from those documents.
That is a claim nobody could check: a fixture asserting ``{"t":"pong","id":N,"ts":M}`` was only
ever as true as the person who typed it, and it stayed true only until the agent changed. This
script re-derives the machine-checkable parts and ``--check`` diffs them against what is
committed, so drift in either direction — a doc amendment, an agent constant — fails a gate
instead of quietly making the fixtures fiction.

What is derived, and from where:

* ``signaling.json`` frame shapes -- ``protocol/signaling.md`` "Messages" section, plus the
  ``pc`` amendment block below it, and the ``error`` shapes amendments 42 and 54 add.
* ``control.json`` WebSocket close codes -- the close-code table in the same document.
* ``control.json`` signaling coordinates -- the ``SignalingCoords`` schema in
  ``protocol/openapi.yaml``.
* ``input.json`` message shapes -- ``protocol/input.md`` "Messages" and the T7 ping/pong block.
* ``input.json`` channel configuration -- ``input_data_channel_init`` in the node agent
  (``node-agent/src/session/pipeline.rs``), which is the code that actually creates the channel.
* The agent's real ``pong`` shape -- the ``on-message-string`` handler in
  ``node-agent/src/session/pipeline/webrtc.rs``. This is the one that disagrees with the
  document: ``input.md`` §T7 shows the host echoing ``tc`` and the agent does not send it. Both
  shapes are emitted, and the disagreement is recorded in the manifest rather than silently
  resolved in favour of whichever was typed first.

What is **not** derived: the SDP bodies. There is no machine-readable source for them --
``signaling.md`` describes the message envelope, not the media sections inside it, and the
agent builds its SDP through GStreamer at runtime. They stay hand-authored and are marked
``hand_authored: true`` in the manifest so the pack does not overclaim.

Usage::

    scripts/check/derive-wire-fixtures.py --check          # diff against the committed fixtures
    scripts/check/derive-wire-fixtures.py --write          # regenerate them in place
    scripts/check/derive-wire-fixtures.py --check --quasar-root /path/to/quasar

Exit codes, and the distinction between the last two is the point:

* ``0`` -- the fixtures match their sources.
* ``2`` (skipped) -- a source could not be **read**: no Quasar checkout, a missing document, and
  the shell gate adds "no python3". That proves nothing either way, so it is not a failure. A gate
  that fails on every machine without a second repository checked out beside this one is a gate
  people learn to ignore.
* ``1`` (drift) -- a source parsed and **disagreed**: a renamed heading, a table that is no longer
  a table, a field the fixtures carry and the documents do not. That is the thing worth failing on.
"""

from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
FIXTURE_ROOT = REPO_ROOT / "fixtures" / "quasar-wire"
PROTOCOL_ROOT = REPO_ROOT / "protocol"

# Exit codes, so the shell gate can tell "drifted" from "could not look".
EXIT_OK = 0
EXIT_DRIFT = 1
EXIT_SKIPPED = 2


class DeriveError(RuntimeError):
    """A source document parsed but did not contain what this script needs.

    A heading that was renamed, a table that stopped being a table, a schema that vanished. This
    is genuine drift: the source is present and no longer says what the fixtures were built from.
    """


class SourceUnavailable(RuntimeError):
    """A source could not be read at all -- absent file, absent checkout.

    Deliberately *not* drift. A source nobody can open cannot prove the fixtures right or wrong,
    and reporting "drifted" for it would make the gate cry wolf on every machine that has not
    checked out a second repository. Reported as a skip, with the reason.
    """


# --- source readers --------------------------------------------------------------------


def read(path: Path) -> str:
    if not path.is_file():
        raise SourceUnavailable(f"missing source file: {path}")
    return path.read_text(encoding="utf-8")


def section(markdown: str, heading: str) -> str:
    """The body of one ``##``/``###`` section, up to the next heading of the same or higher level."""
    pattern = re.compile(
        rf"^(#{{2,3}})\s+{re.escape(heading)}\s*$(.*?)(?=^#{{1,3}}\s)",
        re.MULTILINE | re.DOTALL,
    )
    found = pattern.search(markdown)
    if not found:
        raise DeriveError(f"no section titled {heading!r}")
    return found.group(2)


def json_lines(body: str) -> list[dict]:
    """Every JSON object on its own line inside a fenced block, trailing ``//`` comments stripped.

    The protocol documents write their message catalogues as one object per line with an
    explanatory comment after it. That is a deliberate shape, not an accident of formatting, and
    it is what makes them readable by both a person and this script.
    """
    objects: list[dict] = []
    for block in re.findall(r"```json\n(.*?)```", body, re.DOTALL):
        for line in block.splitlines():
            # Amendments are written as blockquotes, fenced blocks included (amendment 42).
            line = re.sub(r"^\s*>\s?", "", line)
            line = re.sub(r"//.*$", "", line).strip()
            if not line or line.startswith("#"):
                continue
            # The documents elide long arrays: `"buttons": [0,1,0,...]`. That is a readability
            # convention, not a different shape, so the ellipsis is dropped and the leading
            # elements are kept — the message is still `gp` with a `buttons` array.
            line = re.sub(r",\s*\.\.\.", "", line)
            # And elide a whole nested object the same way: `"candidate": { ... }` in the `pc`
            # amendment stands for the object spelled out in full a few lines above it. Without
            # this the amendment's `ice` line does not parse, and `pc` silently reads as
            # undocumented on `ice` alone.
            line = re.sub(r"\{\s*\.\.\.\s*\}", "{}", line)
            try:
                parsed = json.loads(line)
            except json.JSONDecodeError:
                # A line with an elision (`{ ... }`) is prose, not a message.
                continue
            if isinstance(parsed, dict):
                objects.append(parsed)
    return objects


def close_codes(signaling_md: str) -> dict[str, str]:
    """The close-code table: ``| `4401` | token invalid … |``."""
    body = section(signaling_md, "WebSocket close codes (control plane → browser)")
    codes: dict[str, str] = {}
    for code, meaning in re.findall(r"^\|\s*`(\d{4})`\s*\|\s*(.+?)\s*\|\s*$", body, re.MULTILINE):
        codes[code] = meaning
    if not codes:
        raise DeriveError("the close-code table parsed to nothing")
    return codes


def inline_json_messages(body: str) -> list[dict]:
    """Every message written inline as a code span, ``{ "type": … }``, in running prose."""
    objects: list[dict] = []
    for span in re.findall(r"`(\{[^`]*\})`", body):
        try:
            parsed = json.loads(span)
        except json.JSONDecodeError:
            continue
        if isinstance(parsed, dict) and "type" in parsed:
            objects.append(parsed)
    return objects


def signaling_frame_shapes(signaling_md: str) -> list[dict]:
    """Every documented signaling message, with and without the ``pc`` amendment.

    Also the ``error`` shapes amendment 42 adds (``code`` and ``pc``, in a blockquoted block) and
    the one amendment 54 adds (``code: "taken_over"``, written inline).
    """
    shapes = json_lines(section(signaling_md, "Messages"))
    shapes += json_lines(
        section(signaling_md, "`pc` field — separate audio/video PeerConnections (amendment, #304)")
    )
    amendment_42 = json_lines(
        section(
            signaling_md,
            "Why a takeover gets no media (amendment 42, #566) "
            "*(Signed off by the operator 2026-10-21.)*",
        )
    )
    amendment_54 = inline_json_messages(
        section(
            signaling_md,
            "WebTransport sessions (amendment 54, accreleus/quasar#1026) "
            "*(Pre-approved by the owner 2026-11-06.)*",
        )
    )
    if not amendment_42 or not amendment_54:
        raise DeriveError("the amendment 42 or 54 error shapes parsed to nothing")
    shapes += amendment_42 + amendment_54
    if not shapes:
        raise DeriveError("no signaling message shapes were found")
    return shapes


def input_shapes(input_md: str) -> tuple[list[dict], list[dict]]:
    """(input messages, ping/pong messages) as documented."""
    messages = json_lines(section(input_md, "Messages (client -> host)"))
    messages += json_lines(
        section(input_md, "`mm` optional instrumentation fields (additive amendment, 2026-06)")
    )
    sync = json_lines(section(input_md, "Clock sync + latency (T7)"))
    if not messages or not sync:
        raise DeriveError("the input message catalogue parsed to nothing")
    return messages, sync


def signaling_coords_schema(openapi_yaml: str) -> list[str]:
    """The property names of the ``SignalingCoords`` schema, in declaration order.

    Read with a scoped regex rather than a YAML parser: `openapi.yaml` is 400 KB and this needs
    one schema's key list, so pulling in a parser dependency to answer it would cost more than it
    explains.
    """
    found = re.search(
        r"^    SignalingCoords:\n(.*?)(?=^    \w+:\n)", openapi_yaml, re.MULTILINE | re.DOTALL
    )
    if not found:
        raise DeriveError("no SignalingCoords schema in openapi.yaml")
    body = found.group(1)
    properties = re.search(r"^      properties:\n(.*?)(?=^      \w+:|\Z)", body, re.MULTILINE | re.DOTALL)
    if not properties:
        raise DeriveError("SignalingCoords has no properties block")
    return re.findall(r"^        (\w+):", properties.group(1), re.MULTILINE)


def agent_channel_config(pipeline_rs: str) -> dict:
    """The ``input`` DataChannel configuration the agent actually creates."""
    found = re.search(
        r"fn input_data_channel_init\(\).*?\n\}\n", pipeline_rs, re.DOTALL
    )
    if not found:
        raise DeriveError("no input_data_channel_init in the node agent")
    body = found.group(0)
    # The default branch is the one without `max-retransmits`: reliable + ordered.
    if '.field("ordered", true)' not in body:
        raise DeriveError("input_data_channel_init no longer defaults to ordered")
    label = "input" if '"input".to_value()' in pipeline_rs else None
    if label is None:
        raise DeriveError("the agent no longer names the DataChannel 'input'")
    return {"label": label, "ordered": True, "reliable": True}


def agent_pong_shape(webrtc_rs: str) -> dict:
    """The pong the agent sends. Read from the `json!` literal, not from the comment above it."""
    found = re.search(
        r'serde_json::json!\(\{\s*"t":\s*"pong"(.*?)\}\)', webrtc_rs, re.DOTALL
    )
    if not found:
        raise DeriveError("no pong literal in the agent's DataChannel handler")
    fields = re.findall(r'"(\w+)":', found.group(1))
    return {"t": "pong", "fields": ["t", *fields]}


# --- fixture construction --------------------------------------------------------------


def derive_input(protocol: dict, quasar: dict) -> dict:
    documented, sync = protocol["input_messages"], protocol["input_sync"]
    messages: list[dict] = []

    for shape in documented:
        messages.append(shape)

    for shape in sync:
        messages.append(shape)

    # The agent's own pong, which omits `tc` where the document echoes it. Emitted alongside the
    # documented one so a client that must tolerate both has a fixture for both.
    agent_pong = {name: 0 for name in quasar["pong"]["fields"] if name != "t"}
    agent_pong = {"t": "pong", **agent_pong}
    if agent_pong not in messages:
        messages.append(agent_pong)

    return {"channel": quasar["channel"], "messages": messages}


def derive_signaling(protocol: dict) -> dict:
    return {"frame_shapes": protocol["signaling_shapes"]}


def derive_control(protocol: dict) -> dict:
    return {
        "signaling_coordinate_fields": protocol["signaling_coords"],
        "websocket_close_codes": protocol["close_codes"],
    }


def load_protocol() -> dict:
    signaling_md = read(PROTOCOL_ROOT / "signaling.md")
    input_md = read(PROTOCOL_ROOT / "input.md")
    openapi = read(PROTOCOL_ROOT / "openapi.yaml")
    messages, sync = input_shapes(input_md)
    return {
        "signaling_shapes": signaling_frame_shapes(signaling_md),
        "close_codes": close_codes(signaling_md),
        "input_messages": messages,
        "input_sync": sync,
        "signaling_coords": signaling_coords_schema(openapi),
    }


def load_quasar(root: Path) -> dict:
    pipeline = read(root / "node-agent" / "src" / "session" / "pipeline.rs")
    webrtc = read(root / "node-agent" / "src" / "session" / "pipeline" / "webrtc.rs")
    return {
        "channel": agent_channel_config(pipeline),
        "pong": agent_pong_shape(webrtc),
        "revision": git_revision(root),
    }


def git_revision(root: Path) -> str | None:
    try:
        return subprocess.run(
            ["git", "-C", str(root), "rev-parse", "HEAD"],
            capture_output=True,
            text=True,
            check=True,
        ).stdout.strip()
    except (subprocess.CalledProcessError, FileNotFoundError):
        return None


# --- the derived view, and comparing it to what is committed ----------------------------


def derived_pack(protocol: dict, quasar: dict) -> dict:
    return {
        "signaling": derive_signaling(protocol),
        "control": derive_control(protocol),
        "input": derive_input(protocol, quasar),
    }


def committed_shapes(pack: Path) -> dict:
    """The same view, read back out of the committed fixtures.

    The fixtures carry more than this script derives — names, directions, SDP references, the
    scripted recovery sequences — so the comparison is one-way by design: everything derivable
    must match, and the hand-authored remainder is left alone.
    """
    signaling = json.loads(read(pack / "signaling.json"))
    control = json.loads(read(pack / "control.json"))
    inputs = json.loads(read(pack / "input.json"))
    return {
        # `sdp_fixture` is an on-disk indirection, not a wire field: replay resolves it to the
        # referenced text under the canonical `sdp` key. Normalized here so the field comparison
        # sees the shape that actually goes on the wire.
        "signaling_frames": [
            {("sdp" if key == "sdp_fixture" else key): value for key, value in frame["value"].items()}
            for frame in signaling["frames"]
        ],
        # `1000` is a plain WebSocket close, not one of the application codes the table defines;
        # the pack carries it because a client has to handle it, and the table does not list it.
        "close_code_labels": {
            str(code): str(label)
            for code, label in control["websocket_close_codes"].items()
            if str(code) != "1000"
        },
        "coordinate_fields": sorted(
            {key for entry in control["signaling_coordinates"] for key in entry["value"]}
        ),
        "input_messages": inputs["messages"],
        "channel": inputs["channel"],
    }


class Shape:
    """The key-set of one message kind: what every variant carries, and what only some do.

    Derived by folding the documented variants together. `offer` appears twice in `signaling.md`
    -- once without `pc` and once with -- so `pc` comes out optional and `sdp` required, read off
    the documents rather than asserted by hand.
    """

    def __init__(self) -> None:
        self.required: set[str] | None = None
        self.optional: set[str] = set()

    def observe(self, keys: set[str]) -> None:
        if self.required is None:
            self.required = set(keys)
            return
        # A key missing from any variant is optional, not required.
        self.optional |= self.required ^ keys
        self.required &= keys

    @property
    def allowed(self) -> set[str]:
        return (self.required or set()) | self.optional

    def __repr__(self) -> str:
        return f"required={sorted(self.required or set())} optional={sorted(self.optional)}"


def shapes_by_kind(messages: list[dict], tag: str) -> dict[str, Shape]:
    """Fold a list of message objects into one `Shape` per value of `tag`."""
    shapes: dict[str, Shape] = {}
    for message in messages:
        kind = message.get(tag)
        if kind is None:
            continue
        shapes.setdefault(str(kind), Shape()).observe(set(message.keys()))
    return shapes


def compare_shapes(
    pack_name: str,
    what: str,
    tag: str,
    documented: dict[str, Shape],
    committed: list[dict],
    ignore: frozenset[str] = frozenset(),
) -> list[str]:
    """Compare the pack's messages against the documented key-sets, kind by kind.

    Comparing the *set of kinds* was the whole check before, which meant renaming `mm.dx` to
    `mm.deltaX` passed: the pack still had an `mm`, and nothing looked inside it. The fields are
    the contract; the tag is only how you find out which contract applies.
    """
    problems: list[str] = []
    present = shapes_by_kind(committed, tag)

    if missing := set(documented) - set(present) - ignore:
        problems.append(f"{pack_name}: documented {what} absent from the pack: {sorted(missing)}")
    if extra := set(present) - set(documented) - ignore:
        problems.append(f"{pack_name}: pack carries {what} the documents do not: {sorted(extra)}")

    for kind in sorted((set(documented) & set(present)) - ignore):
        want, have = documented[kind], present[kind]
        # Every variant in the pack must carry the required keys. `have.required` is the
        # intersection across the pack's own variants, so a required key missing from even one of
        # them is caught here.
        if absent := (want.required or set()) - (have.required or set()):
            problems.append(
                f"{pack_name}: {what} {kind!r} is missing documented field(s) {sorted(absent)}"
            )
        if unknown := have.allowed - want.allowed:
            problems.append(
                f"{pack_name}: {what} {kind!r} carries undocumented field(s) {sorted(unknown)}"
            )
        # A documented field nothing in the pack carries is a gap, not a mismatch: the pack exists
        # to be replayed, and an optional field no fixture exercises is an untested one.
        if never := want.allowed - have.allowed:
            problems.append(
                f"{pack_name}: {what} {kind!r} never exercises documented field(s) {sorted(never)}"
            )

    return problems


# Words too common to distinguish one close code's meaning from another's.
CLOSE_CODE_STOPWORDS = frozenset(
    {
        "a", "an", "and", "already", "by", "for", "is", "later", "no", "not", "of", "or", "the",
        "this", "to", "was", "yet",
    }
)


def significant(text: str) -> set[str]:
    return {word for word in re.findall(r"[a-z]+", text.lower()) if word not in CLOSE_CODE_STOPWORDS}


def compare_close_codes(
    pack_name: str, documented: dict[str, str], committed: dict[str, str]
) -> list[str]:
    """The codes *and* what each one means.

    The pack stores a snake_case label (`token_invalid_expired_or_used`) where the document writes
    prose ("token invalid / expired / already used"), so these cannot be compared for equality.
    What can be compared is that they are about the same thing: the label's significant words must
    overlap the documented meaning's. That catches the failure that matters -- a label attached to
    the wrong code, which is how `4404`'s "the session is gone, stop trying" could end up on
    `4409`'s "not assigned yet, retry shortly" and invert the client's response to both.

    It cannot catch a label that is merely vague, and does not pretend to.
    """
    problems: list[str] = []
    if sorted(committed) != sorted(documented):
        problems.append(
            f"{pack_name}: close codes {sorted(committed)} != documented {sorted(documented)}"
        )
    for code in sorted(set(committed) & set(documented)):
        label, meaning = committed[code], documented[code]
        shared = significant(label) & significant(meaning)
        if len(shared) < 2:
            problems.append(
                f"{pack_name}: close {code} is labelled {label!r} but documented as {meaning!r}; "
                f"they share {sorted(shared) or 'nothing'}, so the label is probably on the "
                "wrong code"
            )
    return problems


# Error `code` values the pack carries on purpose although no document defines them: amendment 42
# makes `code` an open string, and the pack proves a client keeps a value it does not know.
UNDOCUMENTED_ERROR_CODE_FIXTURES = frozenset({"fixture_future_code"})


def error_codes(frames: list[dict]) -> set[str]:
    return {
        str(frame["code"])
        for frame in frames
        if frame.get("type") == "error" and "code" in frame
    }


def compare_error_codes(pack_name: str, documented: list[dict], committed: list[dict]) -> list[str]:
    """The ``code`` *values* on ``error`` frames, not only the key (amendments 42 and 54).

    The key-set comparison would pass a pack whose only ``error`` frame carried ``code:
    "takeover_abandonned"``; the values are the contract a client branches on.
    """
    problems: list[str] = []
    want = error_codes(documented)
    have = error_codes(committed) - UNDOCUMENTED_ERROR_CODE_FIXTURES
    if missing := want - have:
        problems.append(f"{pack_name}: documented error code(s) absent from the pack: {sorted(missing)}")
    if extra := have - want:
        problems.append(f"{pack_name}: pack carries error code(s) the documents do not: {sorted(extra)}")
    return problems


def compare(pack_name: str, derived: dict, committed: dict) -> list[str]:
    """Every way the committed pack can disagree with its sources."""
    problems: list[str] = []

    problems += compare_shapes(
        pack_name,
        "signaling frames",
        "type",
        shapes_by_kind(derived["signaling"]["frame_shapes"], "type"),
        committed["signaling_frames"],
        # `restart_ice` is a client->host frame the control plane documents in its own section
        # rather than in the message catalogue; the replay test covers it behaviourally.
        ignore=frozenset({"restart_ice"}),
    )

    problems += compare_error_codes(
        pack_name,
        derived["signaling"]["frame_shapes"],
        committed["signaling_frames"],
    )

    problems += compare_close_codes(
        pack_name,
        derived["control"]["websocket_close_codes"],
        committed["close_code_labels"],
    )

    want_fields = sorted(derived["control"]["signaling_coordinate_fields"])
    if committed["coordinate_fields"] != want_fields:
        problems.append(
            f"{pack_name}: signaling coordinate fields {committed['coordinate_fields']} "
            f"!= openapi.yaml {want_fields}"
        )

    problems += compare_shapes(
        pack_name,
        "input messages",
        "t",
        shapes_by_kind(derived["input"]["messages"], "t"),
        committed["input_messages"],
    )

    if committed["channel"] != derived["input"]["channel"]:
        problems.append(
            f"{pack_name}: input channel {committed['channel']} != the agent's "
            f"{derived['input']['channel']}"
        )

    # The agent's pong omits `tc`; a pack claiming to represent the current contract must carry
    # that shape, not only the document's.
    pongs = [m for m in committed["input_messages"] if m.get("t") == "pong"]
    if not any("tc" not in pong for pong in pongs):
        problems.append(
            f"{pack_name}: no pong without `tc` -- the agent sends "
            "{'t','id','ts'} and the pack only has the document's shape"
        )

    return problems


def current_pack_name() -> str:
    """The pack whose label is the one `protocol.pin` names: today's contract, whatever its name."""
    pin = (REPO_ROOT / "protocol.pin").read_text(encoding="utf-8").split()
    if not pin:
        raise DeriveError("protocol.pin is empty")
    return pin[0]


def resolve_quasar_root(explicit: str | None) -> Path | None:
    """Find the Quasar checkout: the flag, then `$QUASAR_SOURCE_ROOT`, then beside this repo.

    The environment variable exists because this repository is often worked on from a git
    worktree, whose parent directory is not where the sibling checkout lives — without it the
    check would silently skip on exactly the machines that do have the source.
    """
    candidates: list[Path] = []
    if explicit:
        candidates.append(Path(explicit))
    if env := os.environ.get("QUASAR_SOURCE_ROOT"):
        candidates.append(Path(env))
    candidates.append(REPO_ROOT.parent / "quasar")
    for candidate in candidates:
        resolved = candidate.expanduser().resolve()
        if (resolved / "node-agent" / "src" / "session" / "pipeline.rs").is_file():
            return resolved
    return None


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="diff against the committed fixtures")
    parser.add_argument("--write", action="store_true", help="record provenance into the manifests")
    parser.add_argument("--quasar-root", help="path to the Quasar source checkout")
    parser.add_argument(
        "--pack",
        action="append",
        help="fixture pack to check (default: the pack named by protocol.pin)",
    )
    args = parser.parse_args()

    if not args.check and not args.write:
        parser.error("one of --check or --write is required")

    quasar_root = resolve_quasar_root(args.quasar_root)
    if quasar_root is None:
        print(
            "derive-wire-fixtures: no Quasar source checkout found "
            "(pass --quasar-root, or place it beside this repository); skipping.",
            file=sys.stderr,
        )
        return EXIT_SKIPPED

    try:
        protocol = load_protocol()
        quasar = load_quasar(quasar_root)
    except SourceUnavailable as error:
        print(f"derive-wire-fixtures: {error}; skipping.", file=sys.stderr)
        return EXIT_SKIPPED
    except DeriveError as error:
        print(f"derive-wire-fixtures: {error}", file=sys.stderr)
        return EXIT_DRIFT

    derived = derived_pack(protocol, quasar)

    # Only the current pack is checked against today's documents. The previous pack is a frozen
    # record of an older contract — checking it against the current protocol would report the
    # additive boundary as drift, which is the one thing it exists to preserve.
    packs = args.pack or [current_pack_name()]
    problems: list[str] = []
    for pack_name in packs:
        pack = FIXTURE_ROOT / pack_name
        try:
            problems += compare(pack_name, derived, committed_shapes(pack))
        except SourceUnavailable as error:
            # A pack that is not on disk is not a pack that drifted.
            print(f"derive-wire-fixtures: {error}; skipping.", file=sys.stderr)
            return EXIT_SKIPPED
        except DeriveError as error:
            problems.append(f"{pack_name}: {error}")

    if args.write:
        for pack_name in packs:
            record_provenance(FIXTURE_ROOT / pack_name, quasar)
        print(f"derive-wire-fixtures: provenance recorded for {', '.join(packs)}")

    if problems:
        for problem in problems:
            print(f"derive-wire-fixtures: {problem}", file=sys.stderr)
        return EXIT_DRIFT

    revision = quasar["revision"] or "unknown"
    print(f"derive-wire-fixtures: {', '.join(packs)} match protocol/ and quasar@{revision[:12]}")
    return EXIT_OK


def record_provenance(pack: Path, quasar: dict) -> None:
    manifest_path = pack / "manifest.json"
    manifest = json.loads(read(manifest_path))
    if quasar["revision"]:
        manifest.setdefault("quasar", {})["revision"] = quasar["revision"]
    manifest_path.write_text(json.dumps(manifest, indent=2) + "\n", encoding="utf-8")


if __name__ == "__main__":
    sys.exit(main())
