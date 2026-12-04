"""Local stand-in for a Quasar control plane, for the GPUI evidence run only.

Serves its self-signed certificate at /v1/tls/certificate.pem (with the fingerprint header the
real server sends), 200 on /health, and 401 on /v1/auth/login. Optional plain-HTTP twin.
"""
import hashlib, json, ssl, sys, threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

here = sys.argv[1]
https_port, http_port = int(sys.argv[2]), int(sys.argv[3])
pem = open(f"{here}/cert.pem").read()
der = ssl.PEM_cert_to_DER_cert(pem)
fp = ":".join(f"{b:02X}" for b in hashlib.sha256(der).digest())

USER = "11111111-1111-1111-1111-111111111111"
APP = {"id": "22222222-2222-2222-2222-222222222222", "name": "Stand-in App", "description": "evidence", "cover_url": None,
       "hero_url": None, "kind": "game", "parent_app_id": None, "external_source": "", "external_id": "", "favourite": False,
       "default_width": 1920, "default_height": 1080, "default_fps": 60, "default_bitrate_kbps": 15000,
       "default_profile_id": "1080p60", "profile_policy": "inherit", "enabled": True}

class H(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        sys.stderr.write("server: %s %s\n" % (self.command, self.path))
    def reply(self, status, body, ctype="application/json", extra=()):
        data = body.encode()
        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(data)))
        for k, v in extra:
            self.send_header(k, v)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(data)
    def do_HEAD(self): self.do_GET()
    def do_GET(self):
        if self.path == "/v1/tls/certificate.pem":
            self.reply(200, pem, "application/x-pem-file", [("X-Quasar-Certificate-Fingerprint", fp)])
        elif self.path == "/health":
            self.reply(200, '{"status":"ok"}')
        elif self.path == "/v1/me":
            self.reply(200, json.dumps({"user": {"id": USER, "email": "evidence@photon.local", "username": "evidence", "role": "user"}}))
        elif self.path.startswith("/v1/apps"):
            self.reply(200, json.dumps({"items": [APP], "next_cursor": None}))
        else:
            self.reply(404, json.dumps({"error": "not_found", "message": "not found"}))
    def do_POST(self):
        n = int(self.headers.get("Content-Length", 0)); self.rfile.read(n)
        if self.path == "/v1/me/devices":
            self.reply(200, "{}")
        elif self.path == "/v1/sessions":
            self.reply(503, json.dumps({"error": "no_host", "message": "Stand-in server: no host can run this app."}))
        elif self.path == "/v1/auth/login":
            self.reply(401, json.dumps({"error": "invalid_credentials", "message": "Invalid email or password."}))
        else:
            self.reply(404, json.dumps({"error": "not_found", "message": "not found"}))

tls = ThreadingHTTPServer(("127.0.0.1", https_port), H)
ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
ctx.load_cert_chain(f"{here}/cert.pem", f"{here}/key.pem")
tls.socket = ctx.wrap_socket(tls.socket, server_side=True)
plain = ThreadingHTTPServer(("127.0.0.1", http_port), H)
threading.Thread(target=plain.serve_forever, daemon=True).start()
print(f"fingerprint {fp}", flush=True)
tls.serve_forever()
