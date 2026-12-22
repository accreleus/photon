#!/usr/bin/env python3
"""Serve a /play build locally with the headers Quasar's control plane sends (#23, quasar#1766).

    scripts/web/serve-play.py [--dir target/play-web] [--port 8090] [--api URL] [--token TOKEN]

What it does, as the real server does:
- /play, /play/ and any /play/* path that is not a file: play.html, `Cache-Control: no-cache`;
- /play/assets/*: the file or 404, `Cache-Control: public, max-age=31536000, immutable`;
- every /play response: the /play Content-Security-Policy (wasm-unsafe-eval, same-origin
  workers), COOP same-origin, COEP require-corp, CORP same-origin;
- a .br / .gz sibling when the request accepts it (`Content-Encoding`, `Vary: Accept-Encoding`).

What it adds for local work, none of which the real server has:
- --api URL: /v1/* and /health are proxied to URL (fake-quasar's https with its self-signed leaf is
  accepted on this machine; any other --api is verified, against --api-cafile when given),
  so the page and the control plane share this origin as they do in production;
- POST /__dev/report: what a `/play?report` page sends (measurements in a browser that cannot be
  automated), printed and appended to --report-log;
- /login and /app*: a stand-in page for the React app (says where the page was sent, and with
  --token offers "sign in" which stores TOKEN in the web app's localStorage keys and returns to
  `next`). Its script is a file, not inline.

Local only: binds 127.0.0.1 (a secure context, so WebGPU works over plain http).
"""
import argparse
import base64
import functools
import select
import socket
import html
import http.server
import json
import mimetypes
import re
import os
import ssl
import sys
import urllib.error
import urllib.parse
import urllib.request

_SCRIPTS_WEB = os.path.dirname(os.path.abspath(__file__))
if _SCRIPTS_WEB not in sys.path:
    sys.path.insert(0, _SCRIPTS_WEB)
import play_tokens  # noqa: E402

CSP = ("default-src 'self'; base-uri 'none'; frame-ancestors 'none'; object-src 'none'; "
       "img-src 'self' data: blob:; font-src 'self' data:; style-src 'self' 'unsafe-inline'; "
       "script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; "
       "connect-src 'self' ws: wss: https:; media-src 'self' blob:")
IMMUTABLE = "public, max-age=31536000, immutable"
NO_CACHE = "no-cache"

DEV_LOGIN_JS = """
const params = new URLSearchParams(location.search);
const next = params.get("next") || "/play";
document.getElementById("where").textContent = location.pathname + location.search;
const button = document.getElementById("sign-in");
button.addEventListener("click", async () => {
  const response = await fetch("/__dev/token");
  if (!response.ok) { button.textContent = "no --token given"; return; }
  const { token } = await response.json();
  const expires = new Date(Date.now() + 24 * 3600 * 1000).toISOString();
  localStorage.setItem("quasar.auth.token", token);
  localStorage.setItem("quasar.auth.expires_at", expires);
  localStorage.setItem("quasar.auth.user", JSON.stringify({ email: "dev@example.invalid", role: "user" }));
  location.assign(next.startsWith("/play") ? next : "/play");
});
document.getElementById("sign-out").addEventListener("click", () => {
  for (const s of [localStorage, sessionStorage]) {
    for (const k of ["quasar.auth.token", "quasar.auth.expires_at", "quasar.auth.user"]) s.removeItem(k);
  }
});
document.getElementById("new-player").addEventListener("click", () => {
  localStorage.removeItem("quasar.play.classic");
  location.assign("/play?classic=0");
});
// `?auto=1`: sign in at once (a browser that cannot be automated, for measurements).
if (params.get("auto") === "1") button.click();
"""

DEV_PAGE_TOKENS = ("surf-canvas", "text")

DEV_PAGE = """<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Stand-in for the web app</title>
<style>:root{{{tokens}}}body{{font:15px/1.5 system-ui,sans-serif;background:var(--surf-canvas);color:var(--text);padding:32px}}button{{font:inherit;margin-right:8px}}</style></head>
<body><h1>Stand-in for the React web app</h1>
<p>serve-play.py answers <code id="where"></code> here; the real server serves the React app.</p>
<p>{reason}</p>
<p><button id="sign-in">Sign in (dev token) and go to /play</button>
<button id="sign-out">Sign out</button>
<button id="new-player">Clear the classic flag, open /play</button></p>
<script src="/__dev/login.js"></script></body></html>"""


def render_dev_page(reason):
    """Render the stand-in /login and /app page with CSS custom properties from the design tokens."""
    tokens = play_tokens.chrome_css_declarations(DEV_PAGE_TOKENS)
    return DEV_PAGE.format(tokens=tokens, reason=html.escape(reason))


def rewrite_signaling_url(url, api_url, local_host):
    """Rewrite an upstream wss:// signaling URL targeting --api to this server's local relay."""
    if not api_url or not isinstance(url, str):
        return url
    target = urllib.parse.urlsplit(url)
    api = urllib.parse.urlsplit(api_url)
    try:
        target_port, api_port = target.port, api.port
    except ValueError:
        return url
    if (target.scheme != "wss" or target.hostname != api.hostname
            or target_port not in (None, api_port)):
        return url
    return f"ws://{local_host}/__dev/signal?to={urllib.parse.quote(url, safe='')}"


def rewrite_signaling_response(data, content_type, api_url, local_host):
    """Rewrite signaling.url in proxied /v1 JSON responses so shipped JS needs no ?devsignal hook."""
    if not api_url or not data or "json" not in (content_type or "").lower():
        return data
    try:
        payload = json.loads(data.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        return data
    if not isinstance(payload, dict):
        return data
    signaling = payload.get("signaling")
    if not isinstance(signaling, dict) or not isinstance(signaling.get("url"), str):
        return data
    rewritten = rewrite_signaling_url(signaling["url"], api_url, local_host)
    if rewritten == signaling["url"]:
        return data
    signaling["url"] = rewritten
    return json.dumps(payload).encode("utf-8")


def relay_upstream_resource(target, token=""):
    """Build the upstream WebSocket path+query, re-attaching a separate token query parameter."""
    params = urllib.parse.parse_qsl(target.query, keep_blank_values=True)
    if token and not any(k.lower() == "token" for k, _ in params):
        params.append(("token", token))
    query = urllib.parse.urlencode(params)
    return (target.path or "/") + ("?" + query if query else "")


class Handler(http.server.SimpleHTTPRequestHandler):
    server_version = "serve-play"
    extensions_map = {**http.server.SimpleHTTPRequestHandler.extensions_map,
                      ".wasm": "application/wasm", ".js": "text/javascript", ".mjs": "text/javascript",
                      ".ttf": "font/ttf"}

    def __init__(self, *args, root, api, token, report, api_cafile, **kwargs):
        self.root, self.api, self.token, self.report = root, api, token, report
        self.api_cafile = api_cafile
        super().__init__(*args, directory=root, **kwargs)

    # --- routing ---------------------------------------------------------------------------
    def do_GET(self):
        self.route()

    def do_HEAD(self):
        self.route()

    def do_POST(self):
        self.route()

    def do_PUT(self):
        self.route()

    def do_DELETE(self):
        self.route()

    def do_PATCH(self):
        self.route()

    def route(self):
        # Only this machine's names: a page on another name (DNS rebinding) gets nothing,
        # least of all /__dev/token.
        host = (self.headers.get("Host") or "").rsplit(":", 1)[0].strip("[]")
        if host not in ("127.0.0.1", "localhost", "::1"):
            return self.send_error(421, "local names only")
        path = urllib.parse.urlsplit(self.path).path
        if path == "/__dev/signal" and self.headers.get("Upgrade", "").lower() == "websocket":
            return self.relay_signal()
        if path.startswith("/v1/") or path in ("/v1", "/health"):
            return self.proxy()
        if path == "/__dev/report" and self.command == "POST":
            length = int(self.headers.get("Content-Length") or 0)
            line = self.rfile.read(min(length, 65536)).decode("utf-8", "replace")
            sys.stderr.write("serve-play: report " + line + "\n")
            if self.report:
                with open(self.report, "a", encoding="utf-8") as log:
                    log.write(line + "\n")
            return self.send_bytes(b"{}", "application/json", "no-store")
        if self.command not in ("GET", "HEAD"):
            return self.send_error(405)
        if path == "/__dev/login.js":
            return self.send_bytes(DEV_LOGIN_JS.encode(), "text/javascript", NO_CACHE)
        if path == "/__dev/token":
            if not self.token:
                return self.send_error(404, "no --token")
            return self.send_bytes(json.dumps({"token": self.token}).encode(), "application/json", "no-store")
        if path in ("/play", "/play.html") or path.startswith("/play/"):
            return self.serve_play(path)
        if path == "/login" or path == "/app" or path.startswith("/app/") or path == "/":
            reason = "Sent here to sign in." if path == "/login" else "This is where the classic view would be."
            page = render_dev_page(reason).encode()
            return self.send_bytes(page, "text/html; charset=utf-8", NO_CACHE)
        return self.send_error(404)

    def serve_play(self, path):
        local = os.path.normpath(os.path.join(self.root, path.lstrip("/")))
        inside = local.startswith(os.path.join(self.root, "play") + os.sep)
        is_file = inside and path != "/play.html" and os.path.isfile(local)
        if path.startswith("/play/assets/") and not is_file:
            return self.send_error(404)
        if not is_file:
            return self.send_file(os.path.join(self.root, "play.html"), NO_CACHE)
        cache = IMMUTABLE if path.startswith("/play/assets/") else NO_CACHE
        return self.send_file(local, cache)

    # --- responses -------------------------------------------------------------------------
    def play_headers(self):
        self.send_header("Content-Security-Policy", CSP)
        self.send_header("Cross-Origin-Opener-Policy", "same-origin")
        self.send_header("Cross-Origin-Embedder-Policy", "require-corp")
        self.send_header("Cross-Origin-Resource-Policy", "same-origin")
        self.send_header("X-Content-Type-Options", "nosniff")

    def send_file(self, name, cache):
        ctype = self.extensions_map.get(os.path.splitext(name)[1]) or mimetypes.guess_type(name)[0] \
            or "application/octet-stream"
        accepts = self.headers.get("Accept-Encoding", "")
        tokens = {part.split(";")[0].strip().lower() for part in accepts.split(",")}
        encoding = None
        for coding, ext in (("br", ".br"), ("gzip", ".gz")):
            if coding in tokens and os.path.isfile(name + ext) and not name.endswith(".html"):
                name, encoding = name + ext, coding
                break
        with open(name, "rb") as f:
            body = f.read()
        self.send_response(200)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", cache)
        self.send_header("Vary", "Accept-Encoding")
        if encoding:
            self.send_header("Content-Encoding", encoding)
        self.play_headers()
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def send_bytes(self, body, ctype, cache):
        self.send_response(200)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", cache)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def proxy(self):
        if not self.api:
            return self.send_error(502, "no --api given")
        length = int(self.headers.get("Content-Length") or 0)
        body = self.rfile.read(length) if length else None
        headers = {k: v for k, v in self.headers.items()
                   if k.lower() not in ("host", "connection", "accept-encoding", "origin", "referer")}
        request = urllib.request.Request(self.api.rstrip("/") + self.path, data=body, headers=headers,
                                         method=self.command)
        context = None
        if self.api_cafile:
            # A lab server's own certificate, checked out of band before it was saved.
            context = ssl.create_default_context(cafile=self.api_cafile)
        elif urllib.parse.urlsplit(self.api).hostname in ("127.0.0.1", "localhost", "::1"):
            # fake-quasar's self-signed leaf on this machine; any other --api is verified.
            context = ssl._create_unverified_context()
        # Redirects are passed back as they are, never followed with the bearer token attached.
        class NoRedirect(urllib.request.HTTPRedirectHandler):
            def redirect_request(self, *args, **kwargs):
                return None

        opener = urllib.request.build_opener(urllib.request.HTTPSHandler(context=context), NoRedirect)
        try:
            with opener.open(request, timeout=60) as response:
                status, rheaders, data = response.status, response.headers, response.read()
        except urllib.error.HTTPError as error:
            status, rheaders, data = error.code, error.headers, error.read()
        except OSError as error:
            return self.send_error(502, str(error))
        if 200 <= status < 300:
            local_host = self.headers.get("Host") or f"127.0.0.1:{self.server.server_address[1]}"
            data = rewrite_signaling_response(data, rheaders.get("Content-Type"), self.api, local_host)
        self.send_response(status)
        for key, value in rheaders.items():
            if key.lower() not in ("transfer-encoding", "connection", "content-length", "content-encoding"):
                self.send_header(key, value)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)

    def relay_signal(self):
        """Relay the signaling socket through this server with the --api origin as its Origin,
        so a server whose signaling refuses other origins can be tried from this machine.
        Proxied /v1 responses rewrite signaling.url to this endpoint; only --api's own host
        is permitted, and frames are relayed untouched."""
        query = urllib.parse.parse_qs(urllib.parse.urlsplit(self.path).query)
        raw = (query.get("to") or [""])[0]
        token = (query.get("token") or [""])[0]
        target = urllib.parse.urlsplit(raw)
        api = urllib.parse.urlsplit(self.api or "")
        port = self.server.server_address[1]
        origin = self.headers.get("Origin", "")
        if origin not in (f"http://127.0.0.1:{port}", f"http://localhost:{port}"):
            return self.send_error(403, "this server's own pages only")
        try:
            target_port, api_port = target.port, api.port
        except ValueError:
            return self.send_error(403, "only the --api host")
        if (not self.api or target.scheme != "wss" or target.hostname != api.hostname
                or target_port not in (None, api_port)
                or any(c <= " " or c == "\x7f" for c in raw)
                or any(c <= " " or c == "\x7f" for c in token)):
            return self.send_error(403, "only the --api host")
        if self.api_cafile:
            context = ssl.create_default_context(cafile=self.api_cafile)
        elif api.hostname in ("127.0.0.1", "localhost", "::1"):
            context = ssl._create_unverified_context()
        else:
            context = ssl.create_default_context()
        # Always --api's own port: a target that names none must not reach another one.
        port = api_port or 443
        try:
            upstream = context.wrap_socket(socket.create_connection((target.hostname, port), timeout=10),
                                           server_hostname=target.hostname)
        except OSError as error:
            return self.send_error(502, str(error))
        resource = relay_upstream_resource(target, token)
        name = f"[{api.hostname}]" if ":" in api.hostname else api.hostname
        host = name + (f":{api_port}" if api_port else "")
        lines = [f"GET {resource} HTTP/1.1", f"Host: {host}",
                 "Upgrade: websocket", "Connection: Upgrade",
                 f"Sec-WebSocket-Key: {self.headers.get('Sec-WebSocket-Key') or base64.b64encode(b'0' * 16).decode()}",
                 "Sec-WebSocket-Version: 13", f"Origin: {api.scheme}://{host}"]
        if self.headers.get("Sec-WebSocket-Protocol"):
            lines.append(f"Sec-WebSocket-Protocol: {self.headers['Sec-WebSocket-Protocol']}")
        upstream.sendall(("\r\n".join(lines) + "\r\n\r\n").encode())
        upstream.settimeout(None)
        client = self.connection
        client.settimeout(None)
        self.close_connection = True
        try:
            while True:
                readable, _, _ = select.select([client, upstream], [], [], 300)
                if not readable:
                    break
                for source in readable:
                    data = source.recv(65536)
                    if not data:
                        return
                    (upstream if source is client else client).sendall(data)
        except OSError:
            return
        finally:
            upstream.close()

    def log_message(self, fmt, *args):
        # The signaling token rides in the relay's query: never into the log.
        line = re.sub(r"(token(%3D|=))[^&\s\"]+", r"\1<redacted>", fmt % args, flags=re.I)
        sys.stderr.write("serve-play: " + line + "\n")


def main():
    repo = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--dir", default=os.path.join(repo, "target", "play-web"))
    parser.add_argument("--port", type=int, default=8090)
    parser.add_argument("--api", help="control plane to proxy /v1 to, e.g. https://127.0.0.1:PORT")
    parser.add_argument("--token", help="the bearer token the stand-in sign-in stores")
    parser.add_argument("--api-cafile", help="trust this PEM for --api (a server with its own certificate)")
    parser.add_argument("--report-log", help="append what /play?report pages POST to this file")
    args = parser.parse_args()
    root = os.path.abspath(args.dir)
    if not os.path.isfile(os.path.join(root, "play.html")):
        sys.exit(f"serve-play: no play.html in {root} (run scripts/web/build-play.sh)")
    handler = functools.partial(Handler, root=root, api=args.api, token=args.token,
                                report=args.report_log, api_cafile=args.api_cafile)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", args.port), handler)
    print(f"serve-play: http://127.0.0.1:{args.port}/play  (root {root})", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
