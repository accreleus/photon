"""Compare generated colour tokens with what a real browser computes (headless Chrome/Chromium).

The page loads the pinned tokens.css, sets `data-theme`, reads each colour custom property back with
`getComputedStyle` (which substitutes var()), paints it over opaque white on a 2D canvas and reads
the pixel. The expected value is the token's sRGB composited over white the same way, so alpha
tokens are covered too. Nothing leaves the machine: the page is a local file:// URL.

Used by test_gen_tokens.py (skipped when no browser is found) and runnable directly:
    python3 scripts/design/browser_parity.py [--quasar-root PATH]
"""
from __future__ import annotations

import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

CANDIDATES = (
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
)

PAGE = """<!doctype html><meta charset=utf-8><style>%(css)s</style><pre id=out></pre><script>
const names = %(names)s, out = {};
const cv = document.createElement('canvas'); cv.width = cv.height = 1;
const ctx = cv.getContext('2d', {willReadFrequently: true});
for (const theme of ['dark', 'light']) {
  if (theme === 'light') document.documentElement.setAttribute('data-theme', 'light');
  const cs = getComputedStyle(document.documentElement);
  out[theme] = {};
  for (const n of names) {
    let v = cs.getPropertyValue('--' + n).trim();
    // A bare `r, g, b` triple is read by the web as rgb(var(--x)) / rgba(var(--x), a).
    if (/^\\d{1,3},\\s*\\d{1,3},\\s*\\d{1,3}$/.test(v)) v = 'rgb(' + v + ')';
    ctx.clearRect(0, 0, 1, 1); ctx.fillStyle = '#fff'; ctx.fillRect(0, 0, 1, 1);
    ctx.fillStyle = v; ctx.fillRect(0, 0, 1, 1);
    out[theme][n] = Array.from(ctx.getImageData(0, 0, 1, 1).data).slice(0, 3);
  }
}
document.getElementById('out').textContent = JSON.stringify(out);
</script>"""


def find_browser() -> str | None:
    if env := os.environ.get("CHROME"):
        return env
    for c in CANDIDATES:
        if os.path.isabs(c):
            if os.access(c, os.X_OK):
                return c
        elif shutil.which(c):
            return shutil.which(c)
    return None


def browser_pixels(browser: str, css_text: str, names: list[str]) -> dict:
    with tempfile.TemporaryDirectory() as tmp:
        page = Path(tmp) / "page.html"
        page.write_text(PAGE % {"css": css_text, "names": json.dumps(names)})
        result = subprocess.run(
            [browser, "--headless=new", "--disable-gpu", "--no-sandbox", "--hide-scrollbars",
             f"--user-data-dir={tmp}/profile", "--virtual-time-budget=2000", "--dump-dom", page.as_uri()],
            capture_output=True, text=True, timeout=60,
        )
    m = re.search(r'<pre id="out">(.*?)</pre>', result.stdout, re.S)
    if not m:
        raise RuntimeError(f"browser produced no result (exit {result.returncode}): {result.stderr[-300:]}")
    return json.loads(m.group(1).replace("&quot;", '"').replace("&amp;", "&"))


def expected_over_white(entry: dict) -> list[int]:
    s = entry["srgb"]
    a = s["a"]
    return [round(a * s[k] * 255 + (1 - a) * 255) for k in "rgb"]


def compare(tokens: dict, css_text: str, browser: str) -> list[dict]:
    """One row per (theme, token): expected, browser, and the largest channel difference."""
    names = [n for n, e in tokens["themes"]["dark"].items() if e["type"] == "color"]
    got = browser_pixels(browser, css_text, names)
    rows = []
    for theme in ("dark", "light"):
        for n in names:
            exp = expected_over_white(tokens["themes"][theme][n])
            act = got[theme][n]
            rows.append({"theme": theme, "token": n, "expected": exp, "browser": act,
                         "delta": max(abs(x - y) for x, y in zip(exp, act))})
    return rows


def main() -> int:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import importlib.machinery
    import importlib.util

    loader = importlib.machinery.SourceFileLoader("gen_tokens", str(Path(__file__).resolve().parent / "gen-tokens"))
    spec = importlib.util.spec_from_loader("gen_tokens", loader)
    gen = importlib.util.module_from_spec(spec)
    loader.exec_module(gen)

    root = sys.argv[sys.argv.index("--quasar-root") + 1] if "--quasar-root" in sys.argv else None
    pin = gen.read_pin()
    css_text = gen.read_source(pin, root)
    browser = find_browser()
    if css_text is None or browser is None:
        print("SKIPPED: " + ("no Quasar checkout with the pinned SHA" if css_text is None else "no headless Chrome/Chromium found"))
        return 78
    tokens = json.loads(gen.TOKENS_JSON.read_text())
    rows = compare(tokens, css_text, browser)
    worst = max(rows, key=lambda r: r["delta"])
    print(f"{len(rows)} (theme, token) pairs compared against {browser}")
    print(f"max channel delta: {worst['delta']}/255 ({worst['theme']} --{worst['token']}: expected {worst['expected']}, browser {worst['browser']})")
    for r in rows:
        if r["delta"] > 1:
            print(f"  OVER 1/255: {r}")
    return 0 if worst["delta"] <= 1 else 1


if __name__ == "__main__":
    raise SystemExit(main())
