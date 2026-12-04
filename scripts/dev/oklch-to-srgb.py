#!/usr/bin/env python3
"""
Convert oklch(L C H [/ A]) color values to gamut-clipped sRGB hex.

Used once, offline, to derive the hex constants baked into
`shells/macos/Sources/QuasarClient/Theme/QuasarTheme.swift` from the Quasar
v3 design tokens (`quasar/design_handoff_v3/screens/assets/console-v3.css`),
since SwiftUI/AppKit have no oklch color-space initializer.

Math: oklch -> oklab -> linear sRGB (via the standard OKLab matrices) ->
gamma-encoded sRGB, clipped to [0, 1] (simple clamp gamut mapping — the v3
palette sits close enough to the sRGB gamut that clamping does not introduce
visible hue shift; verified by eye against the design_handoff_v3 HTML/CSS
during this port).

Usage:
    python3 scripts/dev/oklch-to-srgb.py "oklch(0.5998 0.2179 273.21)"
    python3 scripts/dev/oklch-to-srgb.py "oklch(0.5998 0.2179 273.21 / 0.16)"
    python3 scripts/dev/oklch-to-srgb.py --batch tokens.txt   # one oklch(...) per line
"""
import math
import re
import sys


def oklch_to_oklab(L: float, C: float, H_deg: float):
    h = math.radians(H_deg)
    a = C * math.cos(h)
    b = C * math.sin(h)
    return L, a, b


def oklab_to_linear_srgb(L: float, a: float, b: float):
    l_ = L + 0.3963377774 * a + 0.2158037573 * b
    m_ = L - 0.1055613458 * a - 0.0638541728 * b
    s_ = L - 0.0894841775 * a - 1.2914855480 * b

    l = l_ ** 3
    m = m_ ** 3
    s = s_ ** 3

    r = 4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s
    g = -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s
    b2 = -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s
    return r, g, b2


def linear_to_srgb(c: float) -> float:
    c = max(0.0, min(1.0, c))  # gamut clip
    if c <= 0.0031308:
        return 12.92 * c
    return 1.055 * (c ** (1 / 2.4)) - 0.055


def parse_oklch(s: str):
    m = re.search(
        r"oklch\(\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)\s*(?:/\s*([\d.]+))?\s*\)", s
    )
    if not m:
        raise ValueError(f"not an oklch() value: {s!r}")
    L, C, H = (float(m.group(i)) for i in (1, 2, 3))
    A = float(m.group(4)) if m.group(4) else 1.0
    return L, C, H, A


def oklch_to_hex(s: str) -> str:
    L, C, H, A = parse_oklch(s)
    lab = oklch_to_oklab(L, C, H)
    r, g, b = oklab_to_linear_srgb(*lab)
    r, g, b = (linear_to_srgb(x) for x in (r, g, b))
    ri, gi, bi = (round(x * 255) for x in (r, g, b))
    ri, gi, bi = (max(0, min(255, v)) for v in (ri, gi, bi))
    if A >= 1.0:
        return f"#{ri:02X}{gi:02X}{bi:02X}"
    ai = round(A * 255)
    return f"#{ri:02X}{gi:02X}{bi:02X}{ai:02X}"


def main(argv):
    if not argv:
        print(__doc__)
        return 1
    if argv[0] == "--batch":
        with open(argv[1]) as f:
            for line in f:
                line = line.strip()
                if not line or line.startswith("#"):
                    continue
                print(f"{line}  ->  {oklch_to_hex(line)}")
        return 0
    for token in argv:
        print(f"{token}  ->  {oklch_to_hex(token)}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
