#!/usr/bin/env python3
"""Test-only MusicBrainz stand-in: serves fixtures to requests that carry the descriptive User-Agent."""
import http.server
import re
import sys
from pathlib import Path

FIXTURES = Path(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).resolve().parent / "musicbrainz-fixtures")


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body, status = b"{}", 404
        name = self.path.split("?")[0].lstrip("/").replace("/", "_")
        if not self.headers.get("User-Agent", "").startswith("entertainarr/"):
            status = 403
        elif re.fullmatch(r"[0-9a-z_-]+", name) and (FIXTURES / f"{name}.json").is_file():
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
