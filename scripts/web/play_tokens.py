#!/usr/bin/env python3
"""Generate CSS custom properties for /play page chrome from design/tokens.json and design/photon.tokens.json.

Resolves base sRGB values and Photon overlay `ref` (with optional `alpha`) or `oklch` entries using
the same sRGB conversion as `shells/photon/build.rs`, so HTML chrome around the wasm canvas uses
the exact same colours as the GPUI views.

Usage:
    python3 scripts/web/play_tokens.py --css
"""
from __future__ import annotations

import argparse
import json
import math
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]

# Chrome colour tokens used by shells/photon-web/web/play.html and scripts/web/serve-play.py,
# in document order.
PLAY_CHROME_TOKENS: tuple[str, ...] = (
    "surf-canvas",      # page canvas background (html, body; serve-play.py dev page)
    "video-letterbox",  # #play-video letterbox background
    "text",             # primary text (#classic-link; serve-play.py dev page)
    "glass",            # #classic-link translucent backdrop
    "beam-fallback",    # #classic-link hover/focus-visible outline (photon.tokens.json)
    "text-3",           # #play-status muted loading text
)


def _clamp01(value: float) -> float:
    return max(0.0, min(1.0, value))


def _oklch_to_srgb(l: float, c: float, h: float) -> tuple[float, float, float]:
    """oklch to gamma-encoded sRGB, gamut-clipped (matches shells/photon/build.rs)."""
    rad = math.radians(h)
    a, b = c * math.cos(rad), c * math.sin(rad)
    l_ = l + 0.396_337_777_4 * a + 0.215_803_757_3 * b
    m_ = l - 0.105_561_345_8 * a - 0.063_854_172_8 * b
    s_ = l - 0.089_484_177_5 * a - 1.291_485_548 * b
    l3, m3, s3 = l_ ** 3, m_ ** 3, s_ ** 3
    linear = (
        4.076_741_662_1 * l3 - 3.307_711_591_3 * m3 + 0.230_969_929_2 * s3,
        -1.268_438_004_6 * l3 + 2.609_757_401_1 * m3 - 0.341_319_396_5 * s3,
        -0.004_196_086_3 * l3 - 0.703_418_614_7 * m3 + 1.707_614_701 * s3,
    )
    out = []
    for x in linear:
        x = _clamp01(x)
        if x <= 0.003_130_8:
            out.append(12.92 * x)
        else:
            out.append(1.055 * (x ** (1.0 / 2.4)) - 0.055)
    return (out[0], out[1], out[2])


def _channel(value: float) -> int:
    # Half away from zero, as Rust's `f64::round` in shells/photon/build.rs does (Python's
    # `round` sends .5 to even, which could drift a future token by 1/255).
    return int(math.floor(_clamp01(value) * 255.0 + 0.5))


def resolve_dark_colors(repo_root: Path = REPO_ROOT) -> dict[str, tuple[int, int, int, float]]:
    """Resolve dark-theme colour tokens from design/tokens.json + design/photon.tokens.json."""
    base = json.loads((repo_root / "design" / "tokens.json").read_text(encoding="utf-8"))
    overlay = json.loads((repo_root / "design" / "photon.tokens.json").read_text(encoding="utf-8"))

    colors: dict[str, tuple[int, int, int, float]] = {}
    for name, token in base["themes"]["dark"].items():
        if token.get("type") != "color":
            continue
        srgb = token["srgb"]
        colors[name] = (
            _channel(srgb["r"]),
            _channel(srgb["g"]),
            _channel(srgb["b"]),
            _clamp01(float(srgb["a"])),
        )

    for name, token in overlay["themes"]["dark"].items():
        if token.get("type") != "color":
            continue
        if "ref" in token:
            target = token["ref"]
            if target not in colors:
                raise KeyError(f"photon.tokens.json dark.{name}: unknown ref `{target}`")
            r, g, b, a = colors[target]
            if "alpha" in token:
                a = _clamp01(float(token["alpha"]))
            colors[name] = (r, g, b, a)
        elif "oklch" in token:
            oklch = token["oklch"]
            rgb = _oklch_to_srgb(
                float(oklch.get("l", 0.0)),
                float(oklch.get("c", 0.0)),
                float(oklch.get("h", 0.0)),
            )
            a = _clamp01(float(oklch.get("alpha", 1.0)))
            colors[name] = (_channel(rgb[0]), _channel(rgb[1]), _channel(rgb[2]), a)
        else:
            raise ValueError(f"photon.tokens.json dark.{name}: expected `ref` or `oklch`")

    return colors


def format_css_color(rgba: tuple[int, int, int, float]) -> str:
    """Format an (r, g, b, a) tuple as #rrggbb when opaque or rgba(r, g, b, a) when translucent."""
    r, g, b, a = rgba
    if _channel(a) == 255:
        return f"#{r:02x}{g:02x}{b:02x}"
    # The Rust build stores alpha as an 8-bit channel; quantise the same way.
    return f"rgba({r}, {g}, {b}, {_channel(a) / 255:.4g})"


def chrome_tokens(
    names: tuple[str, ...] = PLAY_CHROME_TOKENS, repo_root: Path = REPO_ROOT
) -> dict[str, str]:
    """Return {token_name: css_color} for the requested chrome tokens."""
    colors = resolve_dark_colors(repo_root)
    out: dict[str, str] = {}
    for name in names:
        if name not in colors:
            raise KeyError(f"unknown colour token `{name}`")
        out[name] = format_css_color(colors[name])
    return out


def chrome_css_declarations(
    names: tuple[str, ...] = PLAY_CHROME_TOKENS, repo_root: Path = REPO_ROOT
) -> str:
    """Return CSS custom property declarations (`--name: value; ...`) for :root."""
    resolved = chrome_tokens(names, repo_root)
    return " ".join(f"--{name}: {value};" for name, value in resolved.items())


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--css",
        action="store_true",
        help="print CSS custom property declarations for /play chrome",
    )
    args = parser.parse_args()
    if not args.css:
        parser.error("pass --css")
    print(chrome_css_declarations())
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
