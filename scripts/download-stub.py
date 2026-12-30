#!/usr/bin/env python3
"""Test-only Prowlarr and qBittorrent stand-in; --auth makes qBittorrent require the e2e login.

--downloads DIR gives every added torrent DIR as save_path, listing DIR's files; POST /stub/complete
makes the torrents report progress 1.0, and POST /stub/forget stops listing the ones added so far.
Prowlarr lists indexers 1 to 3 with 2 disabled; a search must name one, and only 3 answers it.
"""
import hashlib
import http.server
import json
import os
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
downloads = sys.argv[sys.argv.index("--downloads") + 1] if "--downloads" in sys.argv else None
# A hybrid's torrent ID is its truncated v2 hash, not the v1 hash it was added with.
HYBRID_IDS = {"e" * 40: "9" * 40}
adds = []
forgotten = 0
complete = False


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

    def added(self):
        return [m.group(1).lower() for m in map(re.compile(r"(?:btih:|^file:)(\w{40})").search, adds[forgotten:]) if m]

    def torrents(self):
        """Added torrents, as torrent ID to v1 hash."""
        return {HYBRID_IDS.get(h, h): h for h in self.added()}

    def releases(self, text, category):
        port = self.server.server_address[1]
        torrent = f"http://127.0.0.1:{port}/stub/release.torrent?apikey={API_KEY}"
        if "Stub Pending 2020" in text:
            found = [
                {"title": "Stub.Pending.2020.1080p.WEB", "size": GIB, "seeders": 5, "magnetUrl": magnet("e")},
                {"title": "Stub.Pending.2019.1080p.WEB", "size": GIB, "seeders": 9, "magnetUrl": magnet("f")},
            ]
        elif "Stub Credit 2021" in text:
            found = [{"title": "Stub.Credit.2021.1080p.WEB", "size": GIB, "seeders": 5, "magnetUrl": magnet("d")}]
        elif text == "Stub Endless 03":
            found = [
                {"title": "Stub Endless 03-04 1080p", "size": GIB, "seeders": 9, "magnetUrl": magnet("4")},
                {"title": "[Stub] Stub Endless 03 1080p", "size": GIB, "seeders": 5, "magnetUrl": magnet("3")},
            ]
        elif "S01E01" in text:
            title = "Stub.Show.S01E01.{}.WEB"
            found = [
                {"title": title.format("2160p"), "size": GIB, "seeders": 9, "magnetUrl": magnet("c")},
                {"title": title.format("1080p"), "size": GIB, "seeders": 5, "magnetUrl": magnet("a")},
                {"title": title.format("720p"), "size": GIB, "seeders": 7, "downloadUrl": torrent},
            ]
        elif text == "Stub Artist Stub Album" and category == "3000":
            found = [
                {"title": "Stub Artist - Stub Album (2020) [FLAC]", "size": GIB, "seeders": 9, "magnetUrl": magnet("7")},
                {"title": "Stub Artist - Stub Album (2020) MP3 320", "size": GIB, "seeders": 5, "magnetUrl": magnet("8")},
            ]
        else:
            found = []
        return [{**r, "protocol": "torrent"} for r in found]

    def do_GET(self):
        url = urlsplit(self.path)
        query = parse_qs(url.query)
        if url.path == "/api/v1/indexer":
            if self.headers.get("X-Api-Key") != API_KEY:
                return self.reply(401, "{}")
            listed = [{"id": i, "enable": i != 2, "fields": [{"name": "apiKey", "value": "dummy"}]} for i in (1, 2, 3)]
            return self.reply(200, json.dumps(listed))
        if url.path == "/api/v1/search":
            if self.headers.get("X-Api-Key") != API_KEY:
                return self.reply(401, "{}")
            ids = query.get("indexerIds", [])
            if len(ids) != 1:
                return self.reply(400, "{}")
            if ids != ["3"]:
                return self.reply(500, "{}")
            return self.reply(200, json.dumps(self.releases(query.get("query", [""])[0], query.get("categories", [""])[0])))
        if url.path == "/stub/release.torrent":
            if query.get("apikey") != [API_KEY]:
                return self.reply(401, "{}")
            return self.reply(200, TORRENT)
        if url.path == "/stub/adds":
            return self.reply(200, json.dumps(adds))
        if url.path == "/api/v2/torrents/info":
            if not self.authorised():
                return self.reply(403, "Forbidden")
            wanted = query["hashes"][0].split("|") if "hashes" in query else None
            found = [{"hash": i, "infohash_v1": h, "progress": 1.0 if complete else 0.42, "save_path": downloads} for i, h in self.torrents().items() if wanted is None or i in wanted]
            return self.reply(200, json.dumps(found))
        if url.path == "/api/v2/torrents/files":
            if not self.authorised():
                return self.reply(403, "Forbidden")
            if downloads is None or query.get("hash", [""])[0] not in self.torrents():
                return self.reply(200, "[]")
            tree = [os.path.join(d, f) for d, _, names in os.walk(downloads) for f in names]
            files = [{"name": os.path.relpath(f, downloads), "size": os.path.getsize(f), "progress": 1.0} for f in sorted(tree)]
            return self.reply(200, json.dumps(files))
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
        if path == "/stub/complete":
            global complete
            complete = True
            return self.reply(200, "Ok.")
        if path == "/stub/forget":
            global forgotten
            forgotten = len(adds)
            return self.reply(200, "Ok.")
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
