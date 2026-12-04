#!/usr/bin/env python3
"""Heuristic missing-accessibility-annotation check (NCR-16/#68).

No XCTest/XCUITest target exists in either Apple shell's Package.swift (a hand-assembled SwiftPM
executable, not an Xcode project -- see shells/macos/README.md and the accessibility audit's own
"Automated-check feasibility" section), so `accessibilityAudit()`/XCUIApplication walking a
rendered view tree is not available. This is the audit's own suggested fallback: a static grep
over `.swift` view files, not a build-time or runtime check.

What it checks: every interactive control constructor (Button/Toggle/TextField/SecureField/
Picker/Slider/Stepper/Menu) in each file, against how many accessibility annotations
(.accessibilityLabel/.accessibilityHint/.accessibilityValue/.accessibilityAddTraits) the same file
carries. A file with interactive controls but zero accessibility annotations at all is flagged --
that is a strong, low-false-positive signal (a file that size with real controls and truly zero
annotations either relies entirely on the control's own literal-string label, which is usually
fine for a plain `Button("Done")`, or is genuinely missing coverage). This is a heuristic, not a
proof: it cannot tell "self-describing literal label" from "needs a hint too", and it does not
walk into helper views defined in other files. Read the flagged files by hand.

Usage: scripts/check/check-accessibility-labels.py [--allow FILE ...]
"""
import re
import sys
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]

MACOS_VIEW_DIR = REPO_ROOT / "shells/macos/Sources/QuasarClient/Views"
IOS_VIEW_DIR = REPO_ROOT / "shells/ios/Photon/Views"

VIEW_DIRS = [MACOS_VIEW_DIR, IOS_VIEW_DIR]

CONTROL_PATTERN = re.compile(
    r"\b(Button|Toggle|TextField|SecureField|Picker|Slider|Stepper|Menu)\s*[({]"
)
ANNOTATION_PATTERN = re.compile(
    r"\.accessibility(Label|Hint|Value|AddTraits|Element)\b"
)

# Files that legitimately have interactive controls with no accessibility annotations of their
# own -- e.g. every control is a trivial `Button("Literal Title") { ... }` with nothing else to
# say, or the file is a thin wrapper whose controls are annotated by the caller. Reviewed by hand;
# keep this list short and comment why each entry is here.
ALLOWLIST = {
    # Every button in this file is `Button("<visible literal title>")` with no icon and no
    # secondary state to convey -- the visible title is already the accessibility label SwiftUI
    # derives automatically, so there's nothing an explicit .accessibilityLabel would add.
    "shells/ios/Photon/Views/CertificateTrustSheet.swift",
}


def check_file(path: Path) -> tuple[int, int]:
    text = path.read_text()
    controls = len(CONTROL_PATTERN.findall(text))
    annotations = len(ANNOTATION_PATTERN.findall(text))
    return controls, annotations


def main() -> int:
    failures = []
    for view_dir in VIEW_DIRS:
        if not view_dir.is_dir():
            continue
        for path in sorted(view_dir.glob("*.swift")):
            rel = path.relative_to(REPO_ROOT)
            if str(rel) in ALLOWLIST:
                continue
            controls, annotations = check_file(path)
            if controls > 0 and annotations == 0:
                failures.append((rel, controls))

    if failures:
        print("ERROR: interactive controls with zero accessibility annotations in the same file:", file=sys.stderr)
        for rel, controls in failures:
            print(f"  {rel}: {controls} control(s), 0 accessibility annotations", file=sys.stderr)
        print(file=sys.stderr)
        print(
            "Add .accessibilityLabel/.accessibilityHint where the control's own visible text "
            "isn't already sufficient, or add the file to ALLOWLIST in this script with a comment "
            "explaining why every control there is self-describing.",
            file=sys.stderr,
        )
        return 1

    total_files = sum(1 for d in VIEW_DIRS if d.is_dir() for _ in d.glob("*.swift"))
    print(f"check-accessibility-labels: {total_files} view file(s) checked, no bare-control files found (floor check only -- see this file's header)")
    print()
    print_platform_density_report()
    return 0


def print_platform_density_report() -> None:
    """Informational only -- never fails the build. NCR-16 iOS-parity follow-up (#68): the floor
    check above only catches a file with controls and *zero* annotations, which says nothing about
    whether iOS keeps pace with macOS's density of labels/hints/values/traits per control. This
    prints a same-filename comparison (the two shells' view files that share a name are, by
    convention, the same journey rendered natively per platform -- LoginView.swift,
    AppDetailView.swift, etc.) so a future pass can see the gap at a glance instead of re-deriving
    it by hand, the way this pass had to.
    """
    if not (MACOS_VIEW_DIR.is_dir() and IOS_VIEW_DIR.is_dir()):
        return

    macos_files = {p.name: p for p in MACOS_VIEW_DIR.glob("*.swift")}
    ios_files = {p.name: p for p in IOS_VIEW_DIR.glob("*.swift")}
    shared_names = sorted(set(macos_files) & set(ios_files))
    ios_only = sorted(set(ios_files) - set(macos_files))
    macos_only = sorted(set(macos_files) - set(ios_files))

    def ratio(controls: int, annotations: int) -> str:
        return f"{annotations / controls:.2f}" if controls else "n/a"

    print("check-accessibility-labels: per-file annotation density, macOS vs iOS (informational, does not fail the build)")
    print(f"  {'file':<28} {'macOS c/a (ratio)':<22} {'iOS c/a (ratio)':<22}")
    for name in shared_names:
        mc, ma = check_file(macos_files[name])
        ic, ia = check_file(ios_files[name])
        print(
            f"  {name:<28} {f'{mc}/{ma} ({ratio(mc, ma)})':<22} {f'{ic}/{ia} ({ratio(ic, ia)})':<22}"
        )
    if ios_only:
        print("  iOS-only views (no same-name macOS file to compare against):")
        for name in ios_only:
            ic, ia = check_file(ios_files[name])
            print(f"    {name:<28} {ic}/{ia} ({ratio(ic, ia)})")
    if macos_only:
        print("  macOS-only views (no same-name iOS file to compare against):")
        for name in macos_only:
            mc, ma = check_file(macos_files[name])
            print(f"    {name:<28} {mc}/{ma} ({ratio(mc, ma)})")


if __name__ == "__main__":
    sys.exit(main())
