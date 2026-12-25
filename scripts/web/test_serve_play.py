#!/usr/bin/env python3
"""Unit tests for scripts/web/serve-play.py, play_tokens.py, and /play chrome colour hygiene."""
import importlib.util
import io
import json
import os
import re
import subprocess
import tokenize
import unittest
import urllib.parse

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SERVE_PLAY_PATH = os.path.join(REPO_ROOT, "scripts", "web", "serve-play.py")
PLAY_TOKENS_PATH = os.path.join(REPO_ROOT, "scripts", "web", "play_tokens.py")
PLAY_HTML_PATH = os.path.join(REPO_ROOT, "shells", "photon-web", "web", "play.html")

spec = importlib.util.spec_from_file_location("serve_play", SERVE_PLAY_PATH)
serve_play = importlib.util.module_from_spec(spec)
spec.loader.exec_module(serve_play)

tok_spec = importlib.util.spec_from_file_location("play_tokens", PLAY_TOKENS_PATH)
play_tokens = importlib.util.module_from_spec(tok_spec)
tok_spec.loader.exec_module(play_tokens)

# Raw CSS colour literals forbidden in play.html and serve-play.py: hex (#rgb/#rgba/#rrggbb/#rrggbbaa)
# and CSS colour functions (rgb/rgba/hsl/hsla/oklch). Negative lookbehind/lookahead avoid matching
# identifiers/anchors such as `#classic-link` or `quasar#1766`.
# `&` keeps numeric entities (`&#8230;`) out; anchors (`href="#beef"`, `url(#abc)`) are skipped
# below.
RAW_HEX_RE = re.compile(
    r"(?<![A-Za-z0-9_&-])#(?:[0-9a-fA-F]{8}|[0-9a-fA-F]{6}|[0-9a-fA-F]{4}|[0-9a-fA-F]{3})(?![A-Za-z0-9_-])"
)
ANCHOR_BEFORE_RE = re.compile(r"(?:href\s*=\s*[\"']|url\(\s*[\"']?)$", re.IGNORECASE)
RAW_COLOR_FN_RE = re.compile(
    r"\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color|color-mix)\s*\(", re.IGNORECASE
)
# Named colours used as a CSS value: inside a declaration (a `:` earlier on the line), so prose
# such as "a white label" is not a hit.
NAMED_COLORS = (
    "black|white|red|green|blue|yellow|orange|purple|pink|gray|grey|silver|navy|teal|"
    "maroon|olive|lime|aqua|fuchsia|cyan|magenta"
)
RAW_NAMED_RE = re.compile(
    rf"(?<=[:\s,(])(?:{NAMED_COLORS})(?=\s*[;}}!,)]|\s|$)", re.IGNORECASE
)


def find_raw_colors_in_text(text):
    """Return every raw hex colour or CSS colour function literal found in `text`."""
    found = []
    for line_no, line in enumerate(text.splitlines(), 1):
        for pattern in (RAW_HEX_RE, RAW_COLOR_FN_RE, RAW_NAMED_RE):
            for match in pattern.finditer(line):
                if pattern is RAW_HEX_RE and ANCHOR_BEFORE_RE.search(line[: match.start()]):
                    continue
                # A named colour only counts inside a declaration (a `:` before it on the line).
                if pattern is RAW_NAMED_RE and ":" not in line[: match.start()]:
                    continue
                found.append((line_no, match.group(0)))
    return found


def strip_html_and_css_comments(text):
    """Blank out <!-- ... --> and /* ... */ comments while keeping line numbers."""
    def _blank(match):
        return "".join("\n" if ch == "\n" else " " for ch in match.group(0))

    text = re.sub(r"<!--.*?-->", _blank, text, flags=re.DOTALL)
    text = re.sub(r"/\*.*?\*/", _blank, text, flags=re.DOTALL)
    return text


def find_raw_colors_in_python(source):
    """Scan Python code and string literals (excluding # comments) for raw CSS colour literals."""
    found = []
    reader = io.StringIO(source).readline
    for tok in tokenize.generate_tokens(reader):
        if tok.type == tokenize.COMMENT:
            continue
        for pattern in (RAW_HEX_RE, RAW_COLOR_FN_RE):
            for match in pattern.finditer(tok.string):
                found.append((tok.start[0], match.group(0)))
    return found


class ServePlayTest(unittest.TestCase):
    def test_rewrites_matching_signaling_url_in_proxy_json(self):
        payload = {
            "session": {"id": "sess-1"},
            "signaling": {
                "url": "wss://example.invalid:8443/v1/signal/abc",
                "token": "secret-token",
            },
        }
        out = serve_play.rewrite_signaling_response(
            json.dumps(payload).encode("utf-8"),
            "application/json; charset=utf-8",
            "https://example.invalid:8443",
            "127.0.0.1:8090",
        )
        decoded = json.loads(out.decode("utf-8"))
        self.assertEqual(
            decoded["signaling"]["url"],
            "ws://127.0.0.1:8090/__dev/signal?to=wss%3A%2F%2Fexample.invalid%3A8443%2Fv1%2Fsignal%2Fabc",
        )
        self.assertEqual(decoded["signaling"]["token"], "secret-token")

    def test_leaves_non_matching_host_untouched(self):
        payload = {"signaling": {"url": "wss://other.invalid:8443/v1/signal"}}
        raw = json.dumps(payload).encode("utf-8")
        out = serve_play.rewrite_signaling_response(
            raw, "application/json", "https://example.invalid:8443", "127.0.0.1:8090"
        )
        self.assertEqual(out, raw)

    def test_relay_upstream_resource_reattaches_token(self):
        target = urllib.parse.urlsplit("wss://example.invalid:8443/v1/signal/abc?foo=1")
        resource = serve_play.relay_upstream_resource(target, "sig-token-123")
        self.assertEqual(resource, "/v1/signal/abc?foo=1&token=sig-token-123")

    def test_shipped_js_has_no_devsignal_and_prod_bootstrap_strips_dev_report(self):
        with open(os.path.join(REPO_ROOT, "shells/photon-web/web/media.js"), encoding="utf-8") as fh:
            media_js = fh.read()
        self.assertNotIn("devsignal", media_js)
        self.assertNotIn("__dev/", media_js)

        bootstrap_path = os.path.join(REPO_ROOT, "shells/photon-web/web/bootstrap.js")
        prod = subprocess.check_output(
            ["sed", "-e", "/@DEV_REPORT_START@/,/@DEV_REPORT_END@/d", bootstrap_path],
            text=True,
        )
        self.assertNotIn("devsignal", prod)
        self.assertNotIn("__dev/", prod)

        fixtures = subprocess.check_output(
            ["sed", "-e", "/@DEV_REPORT_START@/d", "-e", "/@DEV_REPORT_END@/d", bootstrap_path],
            text=True,
        )
        self.assertIn("/__dev/report", fixtures)

    def test_raw_color_scanner_catches_literals_and_ignores_selectors(self):
        samples = [
            ("background: #0b0d12;", ["#0b0d12"]),
            ("background: #000;", ["#000"]),
            ("outline: 2px solid #7aa7ff;", ["#7aa7ff"]),
            ("color: #c9d1e3ff;", ["#c9d1e3ff"]),
            ("background: rgba(11, 13, 18, 0.72);", ["rgba("]),
            ("color: rgb(1, 2, 3);", ["rgb("]),
            ("color: oklch(0.115 0.012 267);", ["oklch("]),
            ("#classic-link { color: var(--text); }", []),
            ("#play-status { color: var(--text-3); }", []),
            ("see quasar#1766 and #23", []),
            ("<p>Loading&#8230; &#039;x&#039;</p>", []),
            ('<a href="#beef">top</a> fill: url(#abc);', []),
            ("background: black;", ["black"]),
            ("color:white}", ["white"]),
            ("border: 1px solid red !important;", ["red"]),
            ("color: color-mix(in srgb, red, blue);", ["color-mix(", "red", "blue"]),
            ("color: hwb(0 0% 0%); color: oklab(0.5 0 0);", ["hwb(", "oklab("]),
            ("color: currentColor; background: transparent;", []),
            ("<p>a white label on the page</p>", []),
        ]
        for snippet, expected in samples:
            got = [hit for _, hit in find_raw_colors_in_text(snippet)]
            self.assertEqual(got, expected, snippet)

    def test_play_html_and_serve_play_have_no_raw_color_literals(self):
        with open(PLAY_HTML_PATH, encoding="utf-8") as fh:
            play_html = fh.read()
        html_hits = find_raw_colors_in_text(strip_html_and_css_comments(play_html))
        self.assertEqual(
            html_hits,
            [],
            f"raw colour literals in shells/photon-web/web/play.html (use design tokens): {html_hits}",
        )

        with open(SERVE_PLAY_PATH, encoding="utf-8") as fh:
            serve_py = fh.read()
        py_hits = find_raw_colors_in_python(serve_py)
        self.assertEqual(
            py_hits,
            [],
            f"raw colour literals in scripts/web/serve-play.py (use play_tokens): {py_hits}",
        )

    def test_the_classic_link_fits_in_the_foot_the_canvas_leaves(self):
        # Outside a session photon's screens end CLASSIC_FOOT (token s8) above the page's bottom,
        # so the link covers no control (#187). Its focus outline has to fit as well.
        with open(os.path.join(REPO_ROOT, "shells", "photon-web", "src", "foot.rs"), encoding="utf-8") as fh:
            self.assertIn("const CLASSIC_FOOT: f32 = tokens::S8;", fh.read())
        with open(os.path.join(REPO_ROOT, "design", "tokens.json"), encoding="utf-8") as fh:
            foot = json.load(fh)["themes"]["dark"]["s8"]["px"]
        with open(PLAY_HTML_PATH, encoding="utf-8") as fh:
            css = strip_html_and_css_comments(fh.read())
        rule = re.search(r"#classic-link \{([^}]*)\}", css).group(1)
        focus = re.search(r"#classic-link:focus-visible \{([^}]*)\}", css).group(1)
        bottom = float(re.search(r"bottom: ([\d.]+)px", rule).group(1))
        padding = float(re.search(r"padding: ([\d.]+)px", rule).group(1))
        size, line = map(float, re.search(r"font: ([\d.]+)px/([\d.]+)", rule).groups())
        outline = float(re.search(r"outline: ([\d.]+)px", focus).group(1))
        offset = float(re.search(r"outline-offset: ([\d.]+)px", focus).group(1))
        top = bottom + 2 * padding + size * line + outline + offset
        self.assertLessEqual(top, foot)

    def test_play_tokens_cover_every_var_in_play_html_and_dev_page(self):
        tokens = play_tokens.chrome_tokens()
        self.assertEqual(tuple(tokens.keys()), play_tokens.PLAY_CHROME_TOKENS)

        # Overlay resolution covers ref (beam-fallback -> accent-text), ref+alpha, and oklch.
        all_dark = play_tokens.resolve_dark_colors()
        self.assertEqual(all_dark["beam-fallback"], all_dark["accent-text"])
        self.assertEqual(all_dark["stage-top-scrim"][:3], all_dark["surf-canvas"][:3])
        self.assertAlmostEqual(all_dark["stage-top-scrim"][3], 0.72)
        self.assertIn("line-contrast", all_dark)

        with open(PLAY_HTML_PATH, encoding="utf-8") as fh:
            play_html = fh.read()
        self.assertIn("@PLAY_TOKENS@", play_html)
        referenced = set(re.findall(r"var\(--([a-z0-9-]+)\)", play_html))
        self.assertEqual(referenced, set(tokens.keys()))

        decls = play_tokens.chrome_css_declarations()
        rendered = subprocess.check_output(
            ["sed", "-e", f"s|@PLAY_TOKENS@|{decls}|g", PLAY_HTML_PATH],
            text=True,
        )
        self.assertNotIn("@PLAY_TOKENS@", rendered)
        for name, value in tokens.items():
            self.assertIn(f"--{name}: {value};", rendered)

        dev_html = serve_play.render_dev_page("test reason")
        self.assertIn("var(--surf-canvas)", dev_html)
        self.assertIn("var(--text)", dev_html)
        self.assertIn(f"--surf-canvas: {tokens['surf-canvas']};", dev_html)
        self.assertIn(f"--text: {tokens['text']};", dev_html)


if __name__ == "__main__":
    unittest.main()
