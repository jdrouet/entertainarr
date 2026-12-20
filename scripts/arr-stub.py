#!/usr/bin/env python3
"""Test-only sonarr/radarr/lidarr stand-in: serves the fixtures in argv[2] only when the key in argv[1] comes in the X-Api-Key header."""
import http.server
import re
import sys
from pathlib import Path

KEY = sys.argv[1]
FIXTURES = Path(sys.argv[2])


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body, status = b"{}", 404
        name = re.sub(r"[/?=&]", "_", self.path.lstrip("/"))
        # A key in the URL would reach access logs and proxies, so it fails even beside the right header.
        if "key" in self.path.lower():
            status = 400
        elif self.headers.get("X-Api-Key") != KEY:
            status = 401
        elif re.fullmatch(r"[0-9A-Za-z_]+", name) and (FIXTURES / f"{name}.json").is_file():
            body, status = (FIXTURES / f"{name}.json").read_bytes(), 200
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, fmt, *args):
        sys.stderr.write(fmt % args + "\n")


server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
host, port = server.server_address
print(f"listening on {host}:{port}", flush=True)
server.serve_forever()
