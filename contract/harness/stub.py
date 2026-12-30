"""Everything outside Ister that a server talks to: the identity provider, the metadata services
and a podcast feed. Runs in a container of its own (python:alpine, this directory mounted) and
can be told to misbehave.

    GET  /control/requests          what was asked, as [{"path": ..., "query": ...}]
    POST /control/reset             forget the requests and the rules
    POST /control/rule {"prefix": "/musicbrainz", "status": 503, "delay": 2, "times": 3}

A rule answers for every path that starts with its prefix, `times` times (without: until reset).
"""

import json
import os
import pathlib
import re
import sys
import threading
import time
import urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent.parent))
from harness import keys  # noqa: E402

KEY = keys.load_or_create(os.environ.get("CONTRACT_KEY", "/work/key.json"))
FEED = pathlib.Path(os.environ.get("CONTRACT_FEED", "/work/feed"))
ISSUER = os.environ.get("CONTRACT_ISSUER", "http://stub:8000/oidc")

lock = threading.Lock()
requests = []
rules = []

# What TMDB knows. Alexandra Reed plays in a film of the open library and in one of the library
# that is closed to most users: whoever may not see the second must not learn of it through her.
MOVIES = {
    "Aurora": {"id": 101, "title": "Aurora", "overview": "Light over the ice.", "release_date": "2024-01-20"},
    "Vault": {"id": 102, "title": "Vault", "overview": "What is kept out of sight.", "release_date": "2019-03-04"},
}
SHOWS = {
    "Harbour": {"id": 201, "name": "Harbour", "overview": "Boats come and go.", "first_air_date": "2015-03-10"},
}
ARTIST = {"id": "mb-wolves", "name": "Wolves", "type": "Group", "life-span": {"begin": "2001"}, "tags": [{"name": "rock"}]}


def tmdb(path, query):
    known = {str(m["id"]): m for m in [*MOVIES.values(), *SHOWS.values()]}
    if path.startswith("/search/"):
        found = (MOVIES if path.endswith("movie") else SHOWS).get(query.get("query", ""))
        return {"results": [found | {"popularity": 50.0, "original_title": found.get("title"),
                                     "original_name": found.get("name")}] if found else []}
    if path.startswith("/person/"):
        return {"birthday": "1970-01-01"}
    if re.search(r"/images$", path):
        return {"posters": [{"file_path": "/other.jpg", "width": 200, "height": 300, "iso_639_1": "en",
                             "vote_average": 5.0}], "backdrops": []}
    if re.search(r"/episode/\d+/credits$", path):
        return {"cast": [], "guest_stars": []}
    episode = re.fullmatch(r"/tv/(\d+)/season/(\d+)/episode/(\d+)", path)
    if episode:
        _, season, number = map(int, episode.groups())
        return {"id": 9000 + season * 100 + number, "episode_number": number, "name": f"Tide {season}.{number}",
                "overview": "Water rises, water falls.", "air_date": "2015-03-10", "still_path": "/still.jpg"}
    if path.endswith("/credits"):
        return {"cast": [{"id": 301, "name": "Alexandra Reed", "profile_path": "/reed.jpg",
                          "character": "Lead of " + path.split("/")[2], "order": 0,
                          "credit_id": "credit" + path.replace("/", "-")}]}
    if path.endswith("/aggregate_credits"):
        return {"cast": [{"id": 302, "name": "Sam Rivers", "profile_path": "/rivers.jpg", "order": 0,
                          "roles": [{"character": "Skipper", "credit_id": "credit-tv"}]}]}
    if path.endswith("/release_dates"):
        return {"results": [{"iso_3166_1": "US", "release_dates": [{"certification": "PG-13", "type": 3}]}]}
    if path.endswith("/content_ratings"):
        return {"results": [{"iso_3166_1": "US", "rating": "TV-PG"}]}
    if path.endswith("/external_ids"):
        return {"imdb_id": "tt0000201"}
    if path.endswith("/videos"):
        return {"results": [{"key": "trailer", "site": "YouTube", "type": "Trailer", "official": True}]}
    if path.endswith("/keywords"):
        return {"keywords": [{"id": 1, "name": "ice"}], "results": [{"id": 2, "name": "sea"}]}
    item = known.get(path.split("/")[2] if path.count("/") >= 2 else "")
    return item | {"poster_path": "/poster.jpg", "backdrop_path": "/backdrop.jpg"} if item else None


def musicbrainz(path, query):
    if path == "/artist" and "Wolves" in query.get("query", ""):
        return {"artists": [ARTIST]}
    if path.startswith("/artist/"):
        return {"annotation": {"text": "A group formed in 2001."}, "tags": [{"name": "rock"}], "relations": []}
    return {"artists": [], "release-groups": [], "releases": []}


def openlibrary(path, query):
    if path == "/search.json" and "Night Flight" in query.get("title", ""):
        return {"docs": [{"key": "/works/OL1W", "title": "Night Flight", "first_publish_year": 2015}]}
    if path == "/works/OL1W.json":
        return {"description": "An owl crosses a moonlit country."}
    return {"docs": []} if path == "/search.json" else None


def feed():
    base = "http://stub:8000/feed"
    items = "".join(
        f"""<item><title>Episode {n}</title><guid>contract-{n}</guid><description>The tone of {n}.</description>
        <pubDate>{("Mon", "Tue", "Wed", "Thu")[n - 1]}, 0{n} Jan 2024 08:00:00 GMT</pubDate><itunes:duration>5</itunes:duration>
        <itunes:season>1</itunes:season><itunes:episode>{n}</itunes:episode>
        <enclosure url="{base}/episode_{n}.mp3" type="audio/mpeg" length="{(FEED / f'episode_{n}.mp3').stat().st_size}"/></item>"""
        for n in (4, 3, 2, 1))
    return f"""<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0" xmlns:itunes="http://www.itunes.com/dtds/podcast-1.0.dtd"><channel><title>Contract Cast</title>
<link>{base}/</link><description>A feed that never changes.</description><language>en</language>
<itunes:author>The Suite</itunes:author><itunes:image href="{base}/cover.jpg"/>{items}</channel></rss>"""


class Stub(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def answer(self, status, body=b"", kind="application/json", **headers):
        if not isinstance(body, bytes):
            body = (body if isinstance(body, str) else json.dumps(body)).encode()
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        for name, value in headers.items():
            self.send_header(name.replace("_", "-"), value)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("Content-Length") or 0))
        with lock:
            if self.path == "/control/reset":
                requests.clear()
                rules.clear()
            elif self.path == "/control/rule":
                rules.append(json.loads(body))
            else:
                return self.answer(404)
        self.answer(200, {})

    def do_GET(self):
        url = urllib.parse.urlsplit(self.path)
        path = urllib.parse.unquote(url.path)
        query = dict(urllib.parse.parse_qsl(url.query))
        if path == "/control/requests":
            with lock:
                return self.answer(200, requests)
        delay, status = 0, None
        with lock:
            requests.append({"path": path, "query": query, "at": time.time()})
            for rule in rules:
                if path.startswith(rule["prefix"]) and rule.get("times", 1) > 0:
                    if "times" in rule:
                        rule["times"] -= 1
                    delay, status = rule.get("delay", 0), rule.get("status")
                    break
        time.sleep(delay)
        if status:
            return self.answer(status, {"error": "as told"})
        service, _, rest = path.lstrip("/").partition("/")
        rest = "/" + rest
        if service == "oidc":
            if rest == "/jwks":
                return self.answer(200, keys.jwks(KEY))
            if rest == "/.well-known/openid-configuration":
                return self.answer(200, {
                    "issuer": ISSUER, "jwks_uri": ISSUER + "/jwks", "authorization_endpoint": ISSUER + "/authorize",
                    "token_endpoint": ISSUER + "/token", "subject_types_supported": ["public"],
                    "response_types_supported": ["code"], "id_token_signing_alg_values_supported": ["RS256"]})
        if service == "img":
            return self.answer(200, (FEED / "cover.jpg").read_bytes(), "image/jpeg")
        if service == "feed":
            if rest == "/feed.xml":
                return self.answer(200, feed(), "application/rss+xml")
            file = FEED / rest.lstrip("/")
            if file.is_file():
                return self.answer(200, file.read_bytes(), "audio/mpeg" if file.suffix == ".mp3" else "image/jpeg")
        if service == "itunes":
            return self.answer(200, {"results": [{"collectionName": "Contract Cast", "artistName": "The Suite",
                                                  "feedUrl": "http://stub:8000/feed/feed.xml"}]})
        if service == "ludusavi":
            return self.answer(200, "Portable:\n  files:\n    <winAppData>/Portable/saves:\n      tags: [save]\n",
                               "text/yaml")
        found = None
        if service == "tmdb":
            found = tmdb(rest.removeprefix("/3"), query)
        elif service == "musicbrainz":
            found = musicbrainz(rest, query)
        elif service == "openlibrary":
            found = openlibrary(rest, query)
        elif service == "wikidata" and rest == "/api":
            found = {"search": []}
        if found is None:
            return self.answer(404, {"error": "unknown to the stub", "path": path})
        self.answer(200, found)

    do_HEAD = do_GET


if __name__ == "__main__":
    ThreadingHTTPServer(("", 8000), Stub).serve_forever()
