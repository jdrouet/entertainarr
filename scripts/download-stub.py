#!/usr/bin/env python3
"""Test-only Prowlarr and qBittorrent stand-in; --auth makes qBittorrent require the e2e login."""
import hashlib
import http.server
import json
import re
import sys
from urllib.parse import parse_qs, urlsplit

API_KEY = "e2e-prowlarr-key"
COOKIE = "SID=e2e"
LOGIN = {"username": ["e2e"], "password": ["e2e-torrent-pw"]}
GIB = 1 << 30
TORRENT = b"d8:announce10:http://t/a4:infod6:lengthi1e4:name1:aee"
FILE_HASH = hashlib.sha1(TORRENT[TORRENT.index(b"4:info") + 6 : -1]).hexdigest()
auth = "--auth" in sys.argv[1:]
adds = []


def magnet(char):
    return "magnet:?xt=urn:btih:" + char * 40


class Handler(http.server.BaseHTTPRequestHandler):
    def reply(self, status, body, headers=()):
        data = body if isinstance(body, bytes) else body.encode()
        self.send_response(status)
        self.send_header("Content-Length", str(len(data)))
        for name, value in headers:
            self.send_header(name, value)
        self.end_headers()
        self.wfile.write(data)

    def authorised(self):
        return not auth or self.headers.get("Cookie") == COOKIE

    def releases(self):
        port = self.server.server_address[1]
        torrent = f"http://127.0.0.1:{port}/stub/release.torrent?apikey={API_KEY}"
        title = "Stub.Show.S01E01.{}.WEB"
        found = [
            {"title": title.format("2160p"), "size": GIB, "seeders": 9, "magnetUrl": magnet("c")},
            {"title": title.format("1080p"), "size": GIB, "seeders": 5, "magnetUrl": magnet("a")},
            {"title": title.format("720p"), "size": GIB, "seeders": 7, "downloadUrl": torrent},
        ]
        return [{**r, "protocol": "torrent"} for r in found]

    def do_GET(self):
        url = urlsplit(self.path)
        query = parse_qs(url.query)
        if url.path == "/api/v1/search":
            if self.headers.get("X-Api-Key") != API_KEY:
                return self.reply(401, "{}")
            found = "S01E01" in query.get("query", [""])[0]
            return self.reply(200, json.dumps(self.releases() if found else []))
        if url.path == "/stub/release.torrent":
            if query.get("apikey") != [API_KEY]:
                return self.reply(401, "{}")
            return self.reply(200, TORRENT)
        if url.path == "/stub/adds":
            return self.reply(200, json.dumps(adds))
        if url.path == "/api/v2/torrents/info":
            if not self.authorised():
                return self.reply(403, "Forbidden")
            wanted = query.get("hashes", [""])[0].split("|")
            added = [m.group(1).lower() for m in map(re.compile(r"(?:btih:|^file:)(\w{40})").search, adds) if m]
            return self.reply(200, json.dumps([{"hash": h, "progress": 0.42} for h in wanted if h in added]))
        self.reply(404, "{}")

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        multipart = self.headers.get("Content-Type", "").startswith("multipart/")
        form = {} if multipart else parse_qs(raw.decode())
        path = urlsplit(self.path).path
        if path == "/api/v2/auth/login":
            if form != LOGIN:
                return self.reply(200, "Fails.")
            return self.reply(200, "Ok.", [("Set-Cookie", COOKIE + "; HttpOnly; path=/")])
        if path == "/api/v2/torrents/add":
            if not self.authorised():
                return self.reply(403, "Forbidden")
            adds.extend(form.get("urls", []))
            if TORRENT in raw:
                adds.append("file:" + FILE_HASH)
            return self.reply(200, "Ok.")
        self.reply(404, "{}")

    def log_message(self, fmt, *args):
        sys.stderr.write(f"{self.command} {self.path.split('?')[0]}\n")


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
host, port = server.server_address
print(f"listening on {host}:{port}", flush=True)
server.serve_forever()
