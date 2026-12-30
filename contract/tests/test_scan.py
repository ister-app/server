"""What a scan makes of the media in harness/media.py, as written down in golden/scan.json.

Changed on purpose? `CONTRACT_WRITE_GOLDEN=1 ./run.py test scan` writes the file again; the diff
is what a user of the server is going to see changed.
"""

import json
import os
import pathlib

from harness import stack
from harness.client import eventually

from .support import ADMIN, Case, content, scanned, settled

ADDED = ("Later", "Elsewhere", "Gone", "Upload ", "New ", "Resumed ", "Faraway")  # By other tests; the suite can be run again.
GOLDEN = pathlib.Path(__file__).resolve().parent.parent / "golden" / "scan.json"
FILE = "mediaFile { path size durationInMilliseconds %s mediaFileStreams { codecType codecName language width height } }"


def epubs(more):
    return (FILE % more).replace("mediaFile {", "epubFiles {", 1)


def file(found, *more):
    streams = [" ".join(str(part) for part in (s["codecType"], s["codecName"], s["language"] or "",
                                               f"{s['width']}x{s['height']}" if s["width"] else "") if part)
               for s in found["mediaFileStreams"]]
    seconds = round((found["durationInMilliseconds"] or 0) / 1000)
    return {"path": found["path"], **({"seconds": seconds} if seconds else {}), **({"streams": sorted(streams)} if streams else {}),
            **{name: found[name] for name in more if found[name]}}


def files(item, *more):
    return sorted((file(found, *more) for found in item["mediaFile"]), key=lambda found: found["path"])


def pictures(item):
    """Only those that lie next to the media; the others are the business of test_metadata."""
    return sorted(f"{image['type']} {image['path']}" for image in item["images"] if image["path"].startswith("/media/"))


def by_name(items):
    return dict(sorted(items))


def as_scanned():
    """The title and the title id of a PS3 game are left out. They come out of a file, and the server
    has any node read it: node-b, which does not have the file, leaves them empty (README.md)."""
    images = "images { type path }"
    plain = FILE % ""
    return {
        "movies": by_name((f"{m['name']} ({m['releaseYear']})", files(m))
                          for m in content("movies", f"name releaseYear {plain}") if not m["name"].startswith(ADDED)),
        "shows": by_name((f"{s['name']} ({s['releaseYear']})", {"pictures": pictures(s), "episodes": by_name(
            (f"s{e['season']['number']:02}e{e['number']:02}", files(e)) for e in s["episodes"])})
            for s in content("shows", f"name releaseYear {images} episodes {{ number season {{ number }} {plain} }}")),
        "music": by_name((f"{a['artist']['name']}: {a['name']} ({a['releaseYear']})", {"pictures": pictures(a), "tracks": by_name(
            (f"{t['discNumber']}-{t['number']:02}", {
                "title": sorted({m["title"] for m in t["metadata"]}),
                "artists": [f"{c['type']} {c['person']['name']}" for c in sorted(t["artists"], key=lambda c: c["position"])],
                "files": files(t)}) for t in a["tracks"])})
            for a in content("albums", f"name releaseYear artist {{ name }} {images} tracks {{ number discNumber metadata {{ title }} "
                                       f"artists {{ type position person {{ name }} }} {plain} }}")),
        "books": by_name((f"{b['author'] and b['author']['name']}: {b['name']} ({b['releaseYear']})", {
            "epubs": sorted((file(f, "mediaOverlays") for f in b["epubFiles"]), key=lambda f: f["path"]),
            "chapters": by_name((c["number"], {"title": sorted({m["title"] for m in c["metadata"]}), "files": files(c)})
                                for c in b["chapters"])})
            for b in content("books", f"name releaseYear author {{ name }} {epubs('mediaOverlays')} "
                                      f"chapters {{ number metadata {{ title }} {plain} }}", libraryId=scanned()["books"])),
        "comics": by_name((f"{s['name']} ({s['startYear']})", {"pictures": pictures(s), "volumes": [
            {"number": b["seriesIndex"], "name": b["name"], "files": sorted((file(f, "pageCount", "format") for f in b["epubFiles"]),
                                                                            key=lambda f: f["path"])}
            for b in sorted(s["books"], key=lambda b: (b["seriesIndex"] or 0, b["name"]))]})
            for s in content("series", f"name startYear {images} books {{ name seriesIndex {epubs('pageCount format')} }}",
                             libraryId=scanned()["comics"])),
        "games": by_name((f"{g['platform']}: {g['name']} ({g['releaseYear']})", {
            "pictures": pictures(g), **{name: value for name, value in g.items() if name in (
                "title", "form", "entryPath", "titleId", "steamAppId", "steamInstallDir", "steamBuildId", "fileCount", "sizeBytes")
                and value is not None and (name not in ("title", "titleId") or g["platform"] != "PS3")}, "launcher": g["launcher"]})
            for g in content("games", f"name title releaseYear platform form entryPath titleId steamAppId steamInstallDir steamBuildId "
                                      f"fileCount sizeBytes {images} launcher {{ kind retroArchCore }}")),
        "photo folders": by_name((r["name"], {"photos": r["photoCount"], "album": r["albumName"], "for all": r["visibleToAll"]})
                                 for r in ADMIN.ask("photoRoots", "name albumName visibleToAll photoCount")),
    }


class Scan(Case):
    def test_everything_is_found_as_it_should(self):
        scanned()
        found = json.loads(json.dumps(as_scanned()))
        if os.environ.get("CONTRACT_WRITE_GOLDEN"):
            GOLDEN.write_text(json.dumps(found, indent=1, ensure_ascii=False) + "\n")
        wanted = json.loads(GOLDEN.read_text())
        self.assertEqual(sorted(wanted), sorted(found))
        for part, items in wanted.items():
            with self.subTest(part):
                self.assertEqual(items, found[part])

    def test_a_second_scan_changes_nothing(self):
        scanned()
        ids = "movies(size: 200) { content { id mediaFile { id } } } albums(size: 200) { content { id tracks { id } } } " \
              "shows(size: 200) { content { id episodes { id } } } games(size: 200) { content { id } }"
        before = ADMIN.graphql("{ " + ids + " }")
        self.assertTrue(ADMIN.ask("scanLibraries"))
        eventually(settled)
        self.assertEqual(self.sorted(before), self.sorted(ADMIN.graphql("{ " + ids + " }")))

    def sorted(self, value):
        if isinstance(value, dict):
            return {name: self.sorted(item) for name, item in value.items()}
        return sorted(map(self.sorted, value), key=json.dumps) if isinstance(value, list) else value

    def test_a_new_file_is_found_by_scanning_its_library_only(self):
        libraries = scanned()
        stack.in_media("node-a", "cp", "/media/movies/No Year.mkv", "/media/movies/Later (2022).mkv")
        stack.in_media("node-a", "cp", "/media/movies/No Year.mkv", "/media/secret/Elsewhere (2022).mkv")

        def names():
            return {film["name"] for film in content("movies", "name")}

        self.assertTrue(ADMIN.ask("scanLibraries", libraryId=libraries["movies"]))
        eventually(lambda: "Later" in names())
        eventually(settled)
        self.assertNotIn("Elsewhere", names())
        stack.in_media("node-a", "rm", "/media/secret/Elsewhere (2022).mkv")

    def test_nothing_is_left_in_the_dead_letters(self):
        scanned()
        self.assertEqual([], ADMIN.ask("deadLetters", "eventType errorMessage payload"))
        self.assertEqual(0, ADMIN.ask("deadLetterCount"))
