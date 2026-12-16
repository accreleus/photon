#!/usr/bin/env python3
"""Unit tests for scripts/web/serve-play.py proxy rewriting and production bundle stripping."""
import importlib.util
import json
import os
import subprocess
import unittest
import urllib.parse

REPO_ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SERVE_PLAY_PATH = os.path.join(REPO_ROOT, "scripts", "web", "serve-play.py")

spec = importlib.util.spec_from_file_location("serve_play", SERVE_PLAY_PATH)
serve_play = importlib.util.module_from_spec(spec)
spec.loader.exec_module(serve_play)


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


if __name__ == "__main__":
    unittest.main()
