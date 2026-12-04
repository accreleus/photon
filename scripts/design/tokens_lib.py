"""Parse the Quasar web client's tokens.css and resolve it into per-theme design tokens.

Python 3 standard library only. The colour maths is the oklch -> sRGB logic from
`scripts/dev/oklch-to-srgb.py` (imported, not copied), plus a Display P3 conversion built on the
same OKLab -> linear-sRGB step.

The CSS dialect handled is exactly what tokens.css uses, and the parser is strict about it: an
unknown selector, an unresolved `var()` or a value of a kind nothing here classifies raises
`TokenError` rather than being skipped, so a Quasar-side change that this code does not understand
fails the generator instead of silently dropping tokens.
"""
from __future__ import annotations

import hashlib
import math
import importlib.util
import re
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]


class TokenError(Exception):
    pass


def _load_oklch_module():
    path = REPO_ROOT / "scripts" / "dev" / "oklch-to-srgb.py"
    spec = importlib.util.spec_from_file_location("oklch_to_srgb", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


_ok = _load_oklch_module()

# Linear-light sRGB -> linear-light Display P3 (CSS Color 4 sample code, via XYZ D65).
_SRGB_TO_P3 = (
    (0.8224621, 0.1775380, 0.0000000),
    (0.0331941, 0.9668058, 0.0000000),
    (0.0170827, 0.0723974, 0.9105199),
)

BASE_SELECTORS = {":root"}
THEME_SELECTORS = {'[data-theme="light"]': "light"}
DENSITY_SELECTORS = {'[data-density="dense"]': "dense"}
RAIL_SELECTORS = {'[data-rail="collapsed"]': "collapsed"}
NARROW_MEDIA = "(max-width: 720px)"


# ---------------------------------------------------------------------------- CSS parsing


def strip_comments(css: str) -> str:
    return re.sub(r"/\*.*?\*/", "", css, flags=re.S)


def split_top_level(text: str, sep: str) -> list[str]:
    """Split on `sep` outside parentheses and quotes."""
    parts, depth, quote, cur = [], 0, None, []
    for ch in text:
        if quote:
            cur.append(ch)
            if ch == quote:
                quote = None
        elif ch in "'\"":
            quote = ch
            cur.append(ch)
        elif ch == "(":
            depth += 1
            cur.append(ch)
        elif ch == ")":
            depth -= 1
            cur.append(ch)
        elif ch == sep and depth == 0:
            parts.append("".join(cur))
            cur = []
        else:
            cur.append(ch)
    parts.append("".join(cur))
    return parts


def parse_blocks(css: str):
    """Return [(media, selector, {name: raw value})] for every rule, in source order."""
    css = strip_comments(css)
    out = []

    def parse_rules(text: str, media: str | None):
        i = 0
        while True:
            brace = text.find("{", i)
            if brace == -1:
                if text[i:].strip():
                    raise TokenError(f"trailing text outside a rule: {text[i:].strip()[:60]!r}")
                return
            head = text[i:brace].strip()
            depth, j = 1, brace + 1
            while depth:
                if j >= len(text):
                    raise TokenError(f"unbalanced braces after {head!r}")
                depth += {"{": 1, "}": -1}.get(text[j], 0)
                j += 1
            body = text[brace + 1 : j - 1]
            if head.startswith("@media"):
                if media is not None:
                    raise TokenError("nested @media is not supported")
                parse_rules(body, re.sub(r"\s+", " ", head[len("@media") :].strip()))
            elif head.startswith("@"):
                raise TokenError(f"unsupported at-rule {head!r}")
            else:
                selector = ",".join(s.strip() for s in head.split(","))
                decls = {}
                for decl in split_top_level(body, ";"):
                    decl = decl.strip()
                    if not decl:
                        continue
                    name, _, value = decl.partition(":")
                    name = name.strip()
                    if name.startswith("--"):
                        decls[name[2:]] = re.sub(r"\s+", " ", value.strip())
                out.append((media, selector, decls))
            i = j

    parse_rules(css, None)
    return out


def classify_blocks(css: str) -> dict:
    """Group declarations into base / light / dense / collapsed-rail / narrow-viewport layers."""
    layers = {"base": {}, "light": {}, "dense": {}, "collapsed": {}, "narrow": {}}
    for media, selector, decls in parse_blocks(css):
        if media is None:
            if selector in BASE_SELECTORS:
                layer = "base"
            elif selector in THEME_SELECTORS:
                layer = THEME_SELECTORS[selector]
            elif selector in DENSITY_SELECTORS:
                layer = DENSITY_SELECTORS[selector]
            elif selector in RAIL_SELECTORS:
                layer = RAIL_SELECTORS[selector]
            else:
                raise TokenError(f"unrecognised selector {selector!r}")
        elif media == NARROW_MEDIA and set(selector.split(",")) == {":root", '[data-density="dense"]'}:
            layer = "narrow"
        else:
            raise TokenError(f"unrecognised @media {media!r} / selector {selector!r}")
        layers[layer].update(decls)
    if not layers["base"]:
        raise TokenError("no :root block found")
    return layers


# ------------------------------------------------------------------------ var() resolution

_VAR_RE = re.compile(r"var\(\s*--([A-Za-z0-9_-]+)\s*(?:,([^()]*))?\)")


def resolve_value(name: str, raw_map: dict, stack: tuple = ()) -> str:
    if name in stack:
        raise TokenError(f"var() cycle: {' -> '.join(stack + (name,))}")
    if name not in raw_map:
        raise TokenError(f"unresolved var(--{name})" + (f" (used by --{stack[-1]})" if stack else ""))
    value = raw_map[name]

    def sub(m: re.Match) -> str:
        ref, fallback = m.group(1), m.group(2)
        if ref not in raw_map:
            if fallback is not None:
                return fallback.strip()
            raise TokenError(f"unresolved var(--{ref}) (used by --{name})")
        return resolve_value(ref, raw_map, stack + (name,))

    while _VAR_RE.search(value):
        value = _VAR_RE.sub(sub, value)
    return value


def alias_of(raw: str) -> str | None:
    m = re.fullmatch(r"var\(\s*--([A-Za-z0-9_-]+)\s*\)", raw)
    return m.group(1) if m else None


# --------------------------------------------------------------------------- colour maths


def _round(x: float) -> float:
    return round(x, 6)


_NUM = r"[+-]?(?:\d+\.?\d*|\.\d+)"
_OKLCH_RE = re.compile(
    rf"oklch\(\s*({_NUM}%?|none)\s+({_NUM}%?|none)\s+({_NUM}(?:deg)?|none)\s*(?:/\s*({_NUM}%?|none)\s*)?\)"
)


def parse_oklch(css: str) -> tuple[float, float, float, float]:
    """CSS Color 4 oklch(): percent L (100% = 1) and C (100% = 0.4), `deg` hue, `none` (= 0), percent
    alpha. Anything else, including trailing text after the closing paren, is a TokenError."""
    m = _OKLCH_RE.fullmatch(css.strip())
    if not m:
        raise TokenError(f"not a supported oklch() value: {css!r}")
    l, c, h, a = m.groups()

    def num(text, pct_scale):
        if text is None:
            return None
        if text == "none":
            return 0.0
        if text.endswith("%"):
            return float(text[:-1]) / 100 * pct_scale
        return float(text.removesuffix("deg"))

    alpha = num(a, 1.0)
    return num(l, 1.0), num(c, 0.4), num(h, 1.0), 1.0 if alpha is None else min(1.0, max(0.0, alpha))


def oklch_entry(css: str) -> dict:
    L, C, H, A = parse_oklch(css)
    lab = _ok.oklch_to_oklab(L, C, H)
    lin = _ok.oklab_to_linear_srgb(*lab)
    srgb = [_ok.linear_to_srgb(x) for x in lin]
    p3_lin = [sum(row[i] * lin[i] for i in range(3)) for row in _SRGB_TO_P3]
    p3 = [_ok.linear_to_srgb(x) for x in p3_lin]
    b8 = [max(0, min(255, round(x * 255))) for x in srgb]
    return {
        "type": "color",
        "css": css,
        "oklch": {"l": L, "c": C, "h": H, "alpha": A},
        "srgb": {
            "r": _round(srgb[0]),
            "g": _round(srgb[1]),
            "b": _round(srgb[2]),
            "a": A,
            "hex": "#%02X%02X%02X" % tuple(b8),
        },
        "p3": {"r": _round(p3[0]), "g": _round(p3[1]), "b": _round(p3[2]), "a": A},
    }


# The sRGB spellings tokens.css uses besides oklch(): `rgb(r g b)` with 0-255 channels (space
# separated, optional `/ alpha` as a number or a percentage) and the two named colours `white` and `black`.
_RGB_RE = re.compile(r"rgb\(\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)\s*(?:/\s*([\d.]+%?))?\s*\)")
# A bare `r, g, b` triple (a token read as `rgba(var(--x), a)`) is the same colour, opaque.
_TRIPLE_RE = re.compile(r"(\d{1,3}),\s*(\d{1,3}),\s*(\d{1,3})")
_NAMED_SRGB = {"white": (255.0, 255.0, 255.0), "black": (0.0, 0.0, 0.0)}


def _srgb_to_linear(c: float) -> float:
    return c / 12.92 if c <= 0.04045 else ((c + 0.055) / 1.055) ** 2.4


def srgb_entry(css: str) -> dict:
    """A colour token written in sRGB, with the same fields as `oklch_entry`: the sRGB values as
    given, their OKLCH (the inverse of `oklab_to_linear_srgb`) and Display P3."""
    triple = _TRIPLE_RE.fullmatch(css)
    if css in _NAMED_SRGB:
        channels, A = _NAMED_SRGB[css], 1.0
    elif triple:
        channels, A = tuple(float(triple.group(i)) for i in (1, 2, 3)), 1.0
    else:
        m = _RGB_RE.fullmatch(css)
        if not m:
            raise TokenError(f"unparseable sRGB colour: {css!r}")
        channels = tuple(float(m.group(i)) for i in (1, 2, 3))
        alpha = m.group(4) or "1"
        A = float(alpha[:-1]) / 100 if alpha.endswith("%") else float(alpha)
    if any(c > 255 for c in channels):
        raise TokenError(f"sRGB channel out of range: {css!r}")
    srgb = [c / 255 for c in channels]
    lin = [_srgb_to_linear(c) for c in srgb]
    l_ = (0.4122214708 * lin[0] + 0.5363325363 * lin[1] + 0.0514459929 * lin[2]) ** (1 / 3)
    m_ = (0.2119034982 * lin[0] + 0.6806995451 * lin[1] + 0.1073969566 * lin[2]) ** (1 / 3)
    s_ = (0.0883024619 * lin[0] + 0.2817188376 * lin[1] + 0.6299787005 * lin[2]) ** (1 / 3)
    L = 0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_
    a = 1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_
    b = 0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_
    C = (a * a + b * b) ** 0.5
    H = math.degrees(math.atan2(b, a)) % 360 if C > 1e-6 else 0.0
    p3_lin = [sum(row[i] * lin[i] for i in range(3)) for row in _SRGB_TO_P3]
    p3 = [_ok.linear_to_srgb(x) for x in p3_lin]
    b8 = [round(c) for c in channels]
    return {
        "type": "color",
        "css": css,
        "oklch": {"l": _round(L), "c": _round(C), "h": _round(H), "alpha": A},
        "srgb": {
            "r": _round(srgb[0]),
            "g": _round(srgb[1]),
            "b": _round(srgb[2]),
            "a": A,
            "hex": "#%02X%02X%02X" % tuple(b8),
        },
        "p3": {"r": _round(p3[0]), "g": _round(p3[1]), "b": _round(p3[2]), "a": A},
    }


_LEN_RE = re.compile(r"(-?[\d.]+)(px|rem)")
_ZERO_RE = re.compile(r"-?0(?:\.0*)?")


def length_px(text: str) -> float:
    text = text.strip()
    if _ZERO_RE.fullmatch(text):  # CSS allows a bare 0 as a length
        return 0.0
    m = _LEN_RE.fullmatch(text)
    if not m:
        raise TokenError(f"not a length: {text!r}")
    v = float(m.group(1))
    return v * 16 if m.group(2) == "rem" else v


def _num(v: float):
    return int(v) if float(v).is_integer() else round(v, 6)


def parse_shadow(css: str) -> list[dict]:
    layers = []
    for layer in split_top_level(css, ","):
        words = [w for w in split_top_level(layer.strip(), " ") if w]
        inset = False
        if words and words[0] == "inset":
            inset, words = True, words[1:]
        colour = [w for w in words if w.startswith("oklch(")]
        lengths = [w for w in words if not w.startswith("oklch(")]
        if len(colour) != 1 or not 2 <= len(lengths) <= 4:
            raise TokenError(f"unparseable shadow layer: {layer.strip()!r}")
        px = [length_px(w) for w in lengths] + [0.0] * (4 - len(lengths))
        layers.append(
            {
                "inset": inset,
                "x": _num(px[0]),
                "y": _num(px[1]),
                "blur": _num(px[2]),
                "spread": _num(px[3]),
                "color": oklch_entry(colour[0]),
            }
        )
    return layers


def parse_gradient(css: str) -> dict:
    m = re.fullmatch(r"linear-gradient\(\s*([\d.]+)deg\s*,(.*)\)", css)
    if not m:
        raise TokenError(f"unparseable gradient: {css!r}")
    stops = [oklch_entry(s.strip()) for s in split_top_level(m.group(2), ",")]
    return {"type": "gradient", "css": css, "angle": _num(float(m.group(1))), "stops": stops}


def classify(name: str, css: str) -> dict:
    if css.startswith("oklch("):
        return oklch_entry(css)
    if css.startswith("rgb(") or css in _NAMED_SRGB or _TRIPLE_RE.fullmatch(css):
        return srgb_entry(css)
    if css.startswith("linear-gradient("):
        return parse_gradient(css)
    if name.startswith("font-"):
        families = [f.strip().strip("'\"") for f in split_top_level(css, ",")]
        return {"type": "fontStack", "css": css, "families": families}
    if "oklch(" in css and re.match(r"(inset |-?[\d.]+(px)? )", css):
        return {"type": "shadow", "css": css, "layers": parse_shadow(css)}
    if _LEN_RE.fullmatch(css) or _ZERO_RE.fullmatch(css):
        entry = {"type": "length", "css": css, "px": _num(length_px(css))}
        if css.endswith("rem"):
            entry["rem"] = _num(float(css[:-3]))
        return entry
    raise TokenError(f"--{name}: cannot classify value {css!r}")


# ------------------------------------------------------------------------- whole document


def _resolve_layer(layer: dict, raw_map: dict) -> dict:
    out = {}
    for name, value in layer.items():
        entry = classify(name, resolve_value(name, raw_map, ()))
        a = alias_of(value)
        if a:
            entry["alias"] = a
        out[name] = entry
    return out


def build_tokens(css: str) -> dict:
    layers = classify_blocks(css)
    dark_raw = dict(layers["base"])
    light_raw = {**layers["base"], **layers["light"]}
    return {
        "themes": {
            "dark": _resolve_layer(dark_raw, dark_raw),
            "light": _resolve_layer(light_raw, light_raw),
        },
        "density": {"dense": _resolve_layer(layers["dense"], {**dark_raw, **layers["dense"]})},
        "rail": {"collapsed": _resolve_layer(layers["collapsed"], {**dark_raw, **layers["collapsed"]})},
        "narrow": _resolve_layer(layers["narrow"], {**dark_raw, **layers["narrow"]}),
    }


def sha256(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()
