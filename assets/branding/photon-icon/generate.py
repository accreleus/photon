#!/usr/bin/env python3
"""Generate the Photon icon set (material pass + platform layers).

Usage: python3 generate.py [out_dir]   (default: the directory of this file)
Needs `rsvg-convert` on PATH. `iconutil` (macOS) is used for the .icns when present.

The mark is Quasar's orbit ring with its white core leaving as a photon. It is
three planes: background, ring, photon. The photon carries a soft notch where
the near arc of the ring passes in front of it, so the three planes compose to
a threaded mark both flat and under tvOS parallax.
"""
import json
import shutil
import subprocess
import sys
from pathlib import Path

OUT = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).resolve().parent

# Quasar brand colours (quasar/web/public/icon.svg, manifest.webmanifest).
VIOLET, INDIGO, CYAN, INK = "#6A45F5", "#5B6BFF", "#00C0FF", "#040509"

RX, RY = 318, 118          # ring radii, before the 30 degree tilt
HEAD_X, TAIL_X = 236, -430  # photon head and tail along its axis


def comet(w, dy=0):
    return (f'<path transform="translate(0 {dy})" d="M{TAIL_X} 0 L{HEAD_X} -{w} '
            f'A{w} {w} 0 0 1 {HEAD_X} {w} Z"')


def defs(mono=False):
    v, i, c = (("#7C7C7C", "#A8A8A8", "#DADADA") if mono else (VIOLET, INDIGO, CYAN))
    return f'''
    <radialGradient id="bg" cx="0.64" cy="0.28" r="1">
      <stop offset="0" stop-color="#171A3D"/><stop offset=".5" stop-color="#090B19"/>
      <stop offset="1" stop-color="{INK}"/>
    </radialGradient>
    <radialGradient id="nebV" cx="0.2" cy="0.86" r="0.5">
      <stop offset="0" stop-color="{VIOLET}" stop-opacity=".30"/><stop offset="1" stop-color="{VIOLET}" stop-opacity="0"/>
    </radialGradient>
    <radialGradient id="nebC" cx="0.8" cy="0.16" r="0.45">
      <stop offset="0" stop-color="{CYAN}" stop-opacity=".09"/><stop offset="1" stop-color="{CYAN}" stop-opacity="0"/>
    </radialGradient>
    <linearGradient id="sheen" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#fff" stop-opacity=".07"/><stop offset=".5" stop-color="#fff" stop-opacity="0"/>
    </linearGradient>
    <linearGradient id="rim" x1="0" y1="0" x2="0" y2="1">
      <stop offset="0" stop-color="#fff" stop-opacity=".30"/><stop offset=".45" stop-color="#fff" stop-opacity="0"/>
    </linearGradient>
    <linearGradient id="ring" gradientUnits="userSpaceOnUse" x1="-{RX}" y1="0" x2="{RX}" y2="0">
      <stop offset="0" stop-color="{v}"/><stop offset=".5" stop-color="{i}"/><stop offset="1" stop-color="{c}"/>
    </linearGradient>
    <linearGradient id="beam" gradientUnits="userSpaceOnUse" x1="{TAIL_X}" y1="0" x2="{HEAD_X}" y2="0">
      <stop offset="0" stop-color="{v}" stop-opacity=".1"/><stop offset=".3" stop-color="{v}"/>
      <stop offset=".72" stop-color="{c}"/><stop offset="1" stop-color="#E8FAFF"/>
    </linearGradient>
    <linearGradient id="core" gradientUnits="userSpaceOnUse" x1="{TAIL_X}" y1="0" x2="{HEAD_X}" y2="0">
      <stop offset=".25" stop-color="#fff" stop-opacity="0"/><stop offset="1" stop-color="#fff" stop-opacity=".95"/>
    </linearGradient>
    <radialGradient id="head" cx=".42" cy=".4" r=".7">
      <stop offset=".45" stop-color="#fff"/><stop offset="1" stop-color="#BFEFFF"/>
    </radialGradient>
    <radialGradient id="glow" gradientUnits="userSpaceOnUse" cx="{HEAD_X}" cy="0" r="250">
      <stop offset="0" stop-color="{c}" stop-opacity=".6"/><stop offset=".4" stop-color="{i}" stop-opacity=".2"/>
      <stop offset="1" stop-color="{i}" stop-opacity="0"/>
    </radialGradient>
    <filter id="b2" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="1.6"/></filter>
    <filter id="b3" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="3"/></filter>
    <filter id="b6" x="-50%" y="-50%" width="200%" height="200%"><feGaussianBlur stdDeviation="6"/></filter>
    <filter id="b16" x="-60%" y="-200%" width="220%" height="500%"><feGaussianBlur stdDeviation="16"/></filter>
    <filter id="b26" x="-60%" y="-100%" width="220%" height="300%"><feGaussianBlur stdDeviation="26"/></filter>
    <filter id="drop" x="-20%" y="-20%" width="140%" height="140%">
      <feGaussianBlur in="SourceAlpha" stdDeviation="14"/><feOffset dy="12"/>
      <feComponentTransfer><feFuncA type="linear" slope=".5"/></feComponentTransfer>
      <feMerge><feMergeNode/><feMergeNode in="SourceGraphic"/></feMerge>
    </filter>
    <mask id="notch" maskUnits="userSpaceOnUse" x="-1500" y="-1500" width="3000" height="3000">
      <rect x="-1500" y="-1500" width="3000" height="3000" fill="#fff"/>
      <g transform="rotate(30)"><path d="M-170 100 A{RX} {RY} 0 0 0 170 100" fill="none" stroke="#000"
         stroke-width="NOTCH" filter="url(#b3)"/></g>
    </mask>'''


def ring(w, flat):
    e = f'<ellipse rx="{RX}" ry="{RY}" fill="none"'
    if flat:
        return f'<g transform="rotate(30)">{e} stroke="url(#ring)" stroke-width="{w}"/></g>'
    return f'''<g transform="rotate(30)">
      {e} stroke="url(#ring)" stroke-width="{w + 14}" opacity=".6" filter="url(#b26)"/>
      {e} stroke="url(#ring)" stroke-width="{w}"/>
      <g transform="rotate(-30) translate(4 9) rotate(30)">{e} stroke="#04051a" stroke-opacity=".30" stroke-width="12" filter="url(#b3)"/></g>
      <g transform="rotate(-30) translate(-3 -8) rotate(30)">{e} stroke="#fff" stroke-opacity=".6" stroke-width="6" filter="url(#b2)"/></g>
    </g>'''


def photon(w, flat):
    if flat:
        body = f'{comet(w)} fill="url(#beam)"/><circle cx="{HEAD_X}" r="{w}" fill="#fff"/>'
    else:
        body = f'''{comet(w)} fill="#02030a" opacity=".6" filter="url(#b16)"/>
      <circle cx="{HEAD_X}" r="250" fill="url(#glow)"/>
      {comet(w, -7)} fill="#FF4FD8" opacity=".45" filter="url(#b6)"/>
      {comet(w, 7)} fill="#00FFD0" opacity=".45" filter="url(#b6)"/>
      {comet(w)} fill="url(#beam)" opacity=".7" filter="url(#b16)"/>
      {comet(w)} fill="url(#beam)"/>
      {comet(round(w * .42))} fill="url(#core)" filter="url(#b6)"/>
      <circle cx="{HEAD_X}" r="{w}" fill="url(#head)"/>'''
    return f'<g mask="url(#notch)"><g transform="rotate(-60)">{body}</g></g>'


def background(x, y, w, h, rx, shadow=False):
    r = f'x="{x}" y="{y}" width="{w}" height="{h}" rx="{rx}"'
    tile = f'<rect {r} fill="url(#bg)"/><rect {r} fill="url(#nebV)"/><rect {r} fill="url(#nebC)"/><rect {r} fill="url(#sheen)"/>'
    if rx:
        tile += (f'<rect x="{x + 1.5}" y="{y + 1.5}" width="{w - 3}" height="{h - 3}" rx="{rx - 1.5}" '
                 f'fill="none" stroke="url(#rim)" stroke-width="3"/>')
    return f'<g filter="url(#drop)">{tile}</g>' if shadow else tile


def svg(W=1024, H=1024, tile=None, rx=0, scale=1.0, parts="bgrp", flat=False, mono=False,
        ring_w=56, beam_w=58, shadow=False):
    """parts: b=background, g=ring, p=photon. tile=(x, y, w, h) or the full canvas."""
    x, y, w, h = tile or (0, 0, W, H)
    out = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}">',
           '<title>Photon</title>', '<defs>', defs(mono).replace("NOTCH", str(ring_w + 26)), '</defs>']
    if "b" in parts:
        out.append(background(x, y, w, h, rx, shadow))
    out.append(f'<g transform="translate({x + w / 2} {y + h / 2}) scale({scale:.4f}) translate(-34 52)">')
    if "r" in parts:
        out.append(ring(ring_w, flat))
    if "p" in parts:
        out.append(photon(beam_w, flat))
    out.append('</g></svg>')
    return "\n".join(out) + "\n"


def write(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    return path


def png(src_svg, dst, width):
    dst.parent.mkdir(parents=True, exist_ok=True)
    subprocess.run(["rsvg-convert", "-w", str(width), str(src_svg), "-o", str(dst)], check=True)


def contents(path, data):
    data.setdefault("info", {"author": "xcode", "version": 1})
    write(path / "Contents.json", json.dumps(data, indent=2) + "\n")


def main():
    S = OUT / "svg"
    square = write(S / "photon-icon.svg", svg())
    mac = write(S / "photon-icon-macos.svg", svg(tile=(100, 100, 824, 824), rx=185, scale=824 / 1024, shadow=True))
    write(S / "favicon.svg", svg(rx=230))
    # Small sizes: flat and bolder, blur turns to mud under ~48 px.
    small = write(S / "favicon-small.svg", svg(rx=230, flat=True, ring_w=88, beam_w=86))
    small_mac = write(S / "photon-icon-macos-small.svg",
                      svg(tile=(100, 100, 824, 824), rx=185, scale=824 / 1024, flat=True, ring_w=88, beam_w=86))
    dark = write(S / "photon-icon-ios-dark.svg", svg(parts="rp"))
    tinted = write(S / "photon-icon-ios-tinted.svg", svg(parts="rp", mono=True))

    # Separate planes. "material" has the glow baked in; "glass" is flat artwork
    # for Icon Composer, which adds its own specular and blur.
    L = OUT / "layers"
    for name, flat in (("material", False), ("glass", True)):
        for part, label in (("b", "0-background"), ("r", "1-ring"), ("p", "2-photon")):
            if flat and part == "b":
                continue
            f = write(L / name / f"{label}.svg", svg(parts=part, flat=flat))
            png(f, L / name / f"{label}.png", 1024)

    P = OUT / "png"
    for s in (1024, 512, 192, 180):
        png(square, P / f"photon-icon-{s}.png", s)
    png(mac, P / "photon-icon-macos-1024.png", 1024)

    # favicon.ico with PNG entries.
    import struct
    tmp = OUT / ".tmp"
    entries = []
    for s in (16, 32, 48):
        png(small, tmp / f"f{s}.png", s)
        entries.append((s, (tmp / f"f{s}.png").read_bytes()))
    head, body, off = struct.pack("<HHH", 0, 1, len(entries)), b"", 6 + 16 * len(entries)
    for s, d in entries:
        head += struct.pack("<BBBBHHII", s, s, 0, 0, 1, 32, len(d), off)
        off += len(d)
        body += d
    (OUT / "favicon.ico").write_bytes(head + body)

    # Asset catalog.
    X = OUT / "PhotonIcons.xcassets"
    shutil.rmtree(X, ignore_errors=True)
    contents(X, {})
    A = X / "AppIcon.appiconset"
    images = [{"filename": "ios-1024.png", "idiom": "universal", "platform": "ios", "size": "1024x1024"}]
    png(square, A / "ios-1024.png", 1024)
    for value, src in (("dark", dark), ("tinted", tinted)):
        png(src, A / f"ios-{value}-1024.png", 1024)
        images.append({"appearances": [{"appearance": "luminosity", "value": value}],
                       "filename": f"ios-{value}-1024.png", "idiom": "universal", "platform": "ios",
                       "size": "1024x1024"})
    iconset = tmp / "Photon.iconset"
    for pt in (16, 32, 128, 256, 512):
        for sc in (1, 2):
            px = pt * sc
            name = f"mac-{pt}@{sc}x.png"
            png(small_mac if px <= 32 else mac, A / name, px)
            images.append({"filename": name, "idiom": "mac", "scale": f"{sc}x", "size": f"{pt}x{pt}"})
            iconset.mkdir(parents=True, exist_ok=True)
            shutil.copy(A / name, iconset / (f"icon_{pt}x{pt}.png" if sc == 1 else f"icon_{pt}x{pt}@2x.png"))
    contents(A, {"images": images})
    if shutil.which("iconutil"):
        r = subprocess.run(["iconutil", "-c", "icns", str(iconset), "-o", str(OUT / "Photon.icns")])
        if r.returncode:
            sys.exit("iconutil failed (sandboxed?); Photon.icns not refreshed")

    # tvOS: layered 5:3 icon and top shelf.
    B = X / "App Icon & Top Shelf Image.brandassets"
    tv = {}
    for part, label in (("b", "Back"), ("r", "Middle"), ("p", "Front")):
        tv[label] = write(S / "tvos" / f"{label.lower()}.svg", svg(1280, 768, scale=0.66, parts=part))
    write(S / "tvos" / "composite.svg", svg(1280, 768, scale=0.66))
    for stack, sizes in (("App Icon - App Store", {"1x": 1280}), ("App Icon", {"1x": 400, "2x": 800})):
        st = B / f"{stack}.imagestack"
        contents(st, {"layers": [{"filename": f"{n}.imagestacklayer"} for n in ("Front", "Middle", "Back")]})
        for label, src in tv.items():
            layer = st / f"{label}.imagestacklayer"
            contents(layer, {})
            imgs = []
            for sc, px in sizes.items():
                name = f"{label.lower()}@{sc}.png"
                png(src, layer / "Content.imageset" / name, px)
                imgs.append({"filename": name, "idiom": "tv", "scale": sc})
            contents(layer / "Content.imageset", {"images": imgs})
    assets = [{"filename": "App Icon - App Store.imagestack", "idiom": "tv", "role": "primary-app-icon", "size": "1280x768"},
              {"filename": "App Icon.imagestack", "idiom": "tv", "role": "primary-app-icon", "size": "400x240"}]
    for name, role, w in (("Top Shelf Image Wide", "top-shelf-image-wide", 2320), ("Top Shelf Image", "top-shelf-image", 1920)):
        src = write(S / "tvos" / f"{role}.svg", svg(w, 720, scale=0.6))
        imgs = []
        for sc in (1, 2):
            fn = f"{role}@{sc}x.png"
            png(src, B / f"{name}.imageset" / fn, w * sc)
            imgs.append({"filename": fn, "idiom": "tv", "scale": f"{sc}x"})
        contents(B / f"{name}.imageset", {"images": imgs})
        assets.append({"filename": f"{name}.imageset", "idiom": "tv", "role": role, "size": f"{w}x720"})
    contents(B, {"assets": assets})

    png(S / "tvos" / "composite.svg", P / "photon-icon-tvos-1280x768.png", 1280)
    shutil.rmtree(tmp, ignore_errors=True)
    print("wrote", OUT)


if __name__ == "__main__":
    main()
