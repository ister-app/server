"""An administrator uploads media: first what would become of it, then the files in pieces."""

import json
import uuid

from harness import stack
from harness.client import eventually

from .support import ADMIN, Case, content, scanned, settled

CLIP = stack.WORK / "media" / "movies" / "No Year.mkv"


class Uploads(Case):
    @classmethod
    def setUpClass(cls):
        scanned()
        cls.directories = {d["name"]: d for d in ADMIN.get("/library-upload/directories").json()}

    def plan(self, directory, entries, parent="", root=None, overwrite=False):
        return {"directoryId": self.directories[directory]["id"], "targetParent": parent, "rootName": root, "overwrite": overwrite,
                "entries": [{"relativePath": path, "size": size} for path, size in entries]}

    def upload(self, session, file, data, begin=0):
        """The rest of a file from where the server has it."""
        base = f"/library-upload/sessions/{session}/files/{file['fileId']}"
        for offset in range(begin, len(data), file["chunkSize"]):
            answer = ADMIN.post(f"{base}/chunk?offset={offset}", data[offset:offset + file["chunkSize"]])
            self.assertEqual(200, answer.status, answer)
        return ADMIN.post(f"{base}/complete")

    def test_where_to(self):
        self.assertTrue({"movies", "secret", "remote", "photos"} <= set(self.directories))
        self.assertNotIn("podcasts", self.directories)
        self.assertEqual("http://node-b:8080/api", self.directories["remote"]["nodeUrl"])
        self.assertTrue(self.directories["movies"]["writable"])

    def test_what_would_become_of_it(self):
        def look(directory, *paths, **more):
            answer = ADMIN.post("/library-upload/preview", self.plan(directory, [(path, 10) for path in paths], **more))
            self.assertEqual(200, answer.status, answer)
            return {entry["relativePath"]: entry for entry in answer.json()["entries"]}

        seen = look("shows", "Season 03/s03e01.mkv", "Season 03/s03e01.nfo", "Season 03/readme.pdf", "../evil.mkv", ".x/s03e02.mkv", root="Harbour (2015)")
        episode = seen["Season 03/s03e01.mkv"]
        self.assertEqual(("RECOGNISED", 3, [1]), (episode["status"], episode["recognition"]["season"], episode["recognition"]["episodes"]))
        self.assertEqual("IGNORED", seen["Season 03/readme.pdf"]["status"])
        self.assertEqual("INVALID", seen["../evil.mkv"]["status"])
        self.assertIn(seen[".x/s03e02.mkv"]["status"], ("INVALID", "IGNORED"))
        self.assertEqual("EXISTS", look("movies", "Aurora (2024).mkv")["Aurora (2024).mkv"]["status"])

    def test_a_film_in_pieces(self):
        data, name = CLIP.read_bytes(), f"Upload {uuid.uuid4().hex[:6]}"
        made = ADMIN.post("/library-upload/sessions", self.plan("movies", [(f"{name} (2021).mkv", len(data)), ("notes.pdf", 5)]))
        self.assertEqual(200, made.status, made)
        session, file = made.json()["sessionId"], made.json()["files"][0]
        self.assertEqual(1, len(made.json()["files"]))
        self.assertEqual("notes.pdf", made.json()["skipped"][0]["relativePath"])
        base = f"/library-upload/sessions/{session}/files/{file['fileId']}"
        early = ADMIN.post(f"{base}/complete")
        self.assertEqual(409, early.status)
        wrong = ADMIN.post(f"{base}/chunk?offset=100", b"x" * 100)
        self.assertEqual((409, 0), (wrong.status, wrong.json()["receivedBytes"]))
        # Somebody else cannot begin on the same file meanwhile, and a scan does not see it yet.
        self.assertEqual("BUSY", ADMIN.post("/library-upload/preview", self.plan("movies", [(f"{name} (2021).mkv", 5)])).json()["entries"][0]["status"])
        self.assertEqual(200, ADMIN.post(f"{base}/chunk?offset=0", data[:file["chunkSize"]]).status)
        self.assertNotIn(f"{name} (2021).mkv", stack.in_media("node-a", "ls", "/media/movies"))
        there = ADMIN.get(f"/library-upload/sessions/{session}").json()["files"][0]["receivedBytes"]
        self.assertEqual(min(len(data), file["chunkSize"]), there)
        done = self.upload(session, file, data, there)
        self.assertEqual(200, done.status, done)
        film = eventually(lambda: next((f for f in content("movies", "name releaseYear mediaFile { size mediaFileStreams { id } }")
                                        if f["name"] == name and f["mediaFile"][0]["mediaFileStreams"]), None))
        self.assertEqual((2021, len(data)), (film["releaseYear"], film["mediaFile"][0]["size"]))
        self.assertEqual("COMPLETED", ADMIN.get(f"/library-upload/sessions/{session}").json()["status"])
        eventually(settled)

    def test_giving_up(self):
        name = f"Never {uuid.uuid4().hex[:6]} (2021).mkv"
        made = ADMIN.post("/library-upload/sessions", self.plan("movies", [(name, 1000)])).json()
        ADMIN.post(f"/library-upload/sessions/{made['sessionId']}/files/{made['files'][0]['fileId']}/chunk?offset=0", b"x" * 1000)
        self.assertEqual("ABORTED", ADMIN.post(f"/library-upload/sessions/{made['sessionId']}/abort").json()["status"])
        self.assertNotIn(made["sessionId"], stack.in_media("node-a", "sh", "-c", "ls /media/movies/.ister-upload 2>/dev/null || true"))
        self.assertEqual("RECOGNISED", ADMIN.post("/library-upload/preview", self.plan("movies", [(name, 1000)])).json()["entries"][0]["status"])

    def test_the_wrong_node(self):
        """Only the node that has the directory can write into it, and it says so."""
        answer = ADMIN.at("node-b").post("/library-upload/sessions", self.plan("movies", [("Elsewhere (2020).mkv", 10)]))
        self.assertEqual(421, answer.status, json.dumps(answer.json()))
