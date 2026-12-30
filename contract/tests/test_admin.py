"""What an administrator can see and set right."""

import json
import uuid

from harness import stack
from harness.client import eventually

from .support import ADMIN, ANNA, UNKNOWN, Case, content, movie, movie_file, scanned, settled


class Admin(Case):
    @classmethod
    def setUpClass(cls):
        cls.libraries = scanned()

    def test_the_configuration_without_its_secrets(self):
        answer = ADMIN.get("/admin/config")
        self.assertIn("app.ister.server.name", answer.text)
        # What the containers were given as passwords and keys (harness/stack.py).
        for line in json.dumps(answer.json(), indent=0).split("\n"):
            if any(word in line.lower() for word in ("password", "secret", "api-key", "apikey", "token")) and ":" in line:
                self.assertNotRegex(line, r'"(password|contract)"')

    def test_why_a_file_is_not_there(self):
        def verdict(path):
            return ADMIN.get(f"/admin/diagnostics/path?path={path.replace(' ', '%20')}").json()

        known = verdict("/media/movies/Aurora (2024).mkv")
        self.assertEqual("PICKED_UP", known["scan"]["outcome"], known)
        self.assertEqual(movie_file("Aurora"), known["rows"]["mediaFile"]["id"])
        self.assertEqual("UNSUPPORTED_FILE", verdict("/media/movies/Notes (2020).txt")["scan"]["outcome"])
        self.assertEqual("FOLDER_NOT_SCANNED", verdict("/media/shows/Yearless/Season 01/s01e01.mkv")["scan"]["outcome"])
        by_id = ADMIN.get(f"/admin/diagnostics/path?mediaFileId={movie_file('Aurora')}").json()
        self.assertEqual(known["rows"], by_id["rows"])
        self.assertIn(ADMIN.get("/admin/diagnostics/path?path=/etc/passwd").status, (400, 404))

    def test_a_file_that_is_gone(self):
        name = f"Gone {uuid.uuid4().hex[:6]}"
        copy = f"/media/movies/{name} (2001).mkv"
        stack.in_media("node-a", "cp", "/media/movies/No Year.mkv", copy)
        ADMIN.ask("scanLibraries", libraryId=self.libraries["movies"])
        film = eventually(lambda: next((f for f in content("movies", "name mediaFile { id }") if f["name"] == name and f["mediaFile"]), None))
        eventually(settled)
        file = film["mediaFile"][0]["id"]
        self.assertEqual(200, ANNA.http("HEAD", f"/mediaFile/{file}/download").status)
        stack.in_media("node-a", "rm", copy)
        # By this a player tells a file that is gone from a server that is in trouble.
        gone = ANNA.http("HEAD", f"/mediaFile/{file}/download")
        self.assertEqual(404, gone.status)
        directory = next(d["id"] for d in ADMIN.get("/library-upload/directories").json() if d["name"] == "movies")
        started = ADMIN.post(f"/admin/diagnostics/missing-files?directoryId={directory}")
        self.assertEqual(202, started.status, started)
        run = eventually(lambda: next((r for r in ADMIN.ask("maintenanceRuns", "job directoryName affected examples error")
                                       if r["directoryName"] == "movies" and copy in r["examples"]), None))
        self.assertIsNone(run["error"])
        # It says so, and leaves it at that: the disk may only be away for a moment.
        self.assertIn(name, [f["name"] for f in content("movies", "name")])

    def test_what_is_incomplete(self):
        def report(check):
            return ADMIN.ask("consistencyReport", "total items { type title }", check=check)
        self.assertIn("Half (Light) (1999)", [item["title"] for item in report("ITEMS_WITHOUT_METADATA")["items"]])
        self.assertNotIn("Aurora (2024)", [item["title"] for item in report("ITEMS_WITHOUT_METADATA")["items"]])
        for check in ("ITEMS_WITHOUT_ARTWORK", "MEDIA_FILES_WITHOUT_STREAMS", "DUPLICATE_TMDB_IDS"):
            self.assertGreaterEqual(report(check)["total"], 0)

    def test_an_event_again(self):
        answer = ADMIN.ask("republishEvent", "published notFound unsupported", eventType="MOVIE_FOUND", ids=[movie("Aurora")["id"], UNKNOWN])
        self.assertEqual({"published": 1, "notFound": [UNKNOWN], "unsupported": []}, answer)
        eventually(settled)

    def test_the_jobs(self):
        self.assertIsInstance(ADMIN.ask("scheduledJobRuns", "name lastRunAt"), list)
        nodes = ADMIN.ask("serverActivitySnapshot", "nodes { nodeName nodeInfo { version ffmpegMajorVersion dbPool { max } } }")["nodes"]
        for node in nodes:
            self.assertGreaterEqual(node["nodeInfo"]["ffmpegMajorVersion"], 9)
            self.assertGreater(node["nodeInfo"]["dbPool"]["max"], 0)
