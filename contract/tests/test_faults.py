"""What everybody meets once: a service that is down, a server that is restarted halfway.

Last in the order: these tests take the servers down.
"""

import time
import uuid

from harness import stack
from harness.client import eventually, stub

from .support import ADMIN, ANNA, Case, content, movie, movie_file, scanned, settled
from .test_streaming import Playlist, packets
from .test_uploads import CLIP, Uploads


def answers():
    return ADMIN.ask("libraries", "id") and ADMIN.at("node-b").ask("libraries", "id")


class Faults(Case):
    @classmethod
    def setUpClass(cls):
        cls.libraries = scanned()

    def setUp(self):
        stub("/reset", {})
        # What an earlier failure left behind is not for this test.
        ADMIN.ask("discardDeadLetters", filter={})
        self.addCleanup(stub, "/reset", {})

    def new_films(self, count, node="node-a", directory="movies"):
        names = [f"New {uuid.uuid4().hex[:8]}" for _ in range(count)]
        like = "movies/No Year.mkv" if node == "node-a" else "remote/Distant (2021).mkv"
        stack.in_media(node, "sh", "-c", " && ".join(f"cp '/media/{like}' '/media/{directory}/{name} (2020).mkv'" for name in names))
        return names

    def complete(self, names):
        """All there, once, and analysed."""
        found = [film for film in content("movies", "name mediaFile { mediaFileStreams { id } }") if film["name"] in names]
        return sorted(film["name"] for film in found) == sorted(names) and \
            all(len(film["mediaFile"]) == 1 and len(film["mediaFile"][0]["mediaFileStreams"]) == 2 for film in found)

    def test_a_metadata_service_that_fails(self):
        """Kept aside, not lost, and done again when the service is back."""
        aurora = movie("Aurora")["id"]
        stub("/rule", {"prefix": "/tmdb", "status": 500})
        self.assertTrue(ADMIN.ask("refreshMovie", movieId=aurora))
        waiting = eventually(lambda: ADMIN.ask("deadLetters", "id eventType queue errorMessage"), timeout=90)
        self.assertEqual({"MovieFoundData"}, {letter["eventType"] for letter in waiting})
        self.assertEqual(len(waiting), ADMIN.ask("deadLetterCount"))
        self.assertTrue(ANNA.ask("movieById", "name", id=aurora), "the film is still there")
        stub("/reset", {})
        self.assertEqual(len(waiting), ADMIN.ask("replayDeadLetters", filter={"eventType": "MovieFoundData"}))
        eventually(lambda: ADMIN.ask("movieById", "metadata { description }", id=aurora)["metadata"])
        eventually(settled)
        self.assertEqual(0, ADMIN.ask("deadLetterCount"))
        stub("/rule", {"prefix": "/tmdb", "status": 500})
        ADMIN.ask("refreshMovie", movieId=movie("Vault")["id"])
        letters = eventually(lambda: ADMIN.ask("deadLetters", "id"), timeout=90)
        self.assertEqual(1, ADMIN.ask("discardDeadLetters", filter={"ids": [letters[0]["id"]]}))
        self.assertEqual([], ADMIN.ask("deadLetters", "id"))
        stub("/reset", {})
        ADMIN.ask("refreshMovie", movieId=movie("Vault")["id"])
        eventually(settled)

    def test_a_metadata_service_that_is_busy(self):
        """503 means later: the server waits, and does not conclude that nothing is known."""
        wolves = next(p["id"] for p in content("persons", "id name") if p["name"] == "Wolves")
        stub("/rule", {"prefix": "/musicbrainz", "status": 503, "times": 2})
        ADMIN.ask("refreshPerson", personId=wolves)
        eventually(lambda: [m for m in ADMIN.ask("personById", "metadata { source }", id=wolves)["metadata"] if m["source"] == "MUSICBRAINZ"],
                   timeout=180)
        self.assertEqual(0, ADMIN.ask("deadLetterCount"))

    def test_a_metadata_service_that_is_slow(self):
        stub("/rule", {"prefix": "/tmdb", "delay": 4})
        names = self.new_films(4)
        ADMIN.ask("scanLibraries", libraryId=self.libraries["movies"])
        # Meanwhile nobody notices, neither in the library nor of the new films.
        eventually(lambda: self.complete(names), timeout=90)
        for _ in range(5):
            began = time.monotonic()
            ANNA.ask("movies", "content { name images { id } }")
            self.assertLess(time.monotonic() - began, 2)
        eventually(settled, timeout=180)
        self.assertEqual(0, ADMIN.ask("deadLetterCount"))

    def test_a_crash_during_a_scan(self):
        names = self.new_films(12)
        ADMIN.ask("scanLibraries", libraryId=self.libraries["movies"])
        stack.restart("node-a", "kill")
        stack.await_node("node-a")
        eventually(answers)
        eventually(settled, timeout=240)
        if not self.complete(names):
            # The request itself may have been lost with the server; the next one finishes the work.
            ADMIN.ask("scanLibraries", libraryId=self.libraries["movies"])
            eventually(settled, timeout=180)
        # Killed between the row of a file and the request to analyse it: a scan stops at the row. This is
        # what the administrator has the report and the second chance for.
        lost = [item["id"] for item in ADMIN.ask("consistencyReport", "items { id }", check="MEDIA_FILES_WITHOUT_STREAMS")["items"]]
        if lost:
            self.assertEqual(len(lost), ADMIN.ask("republishEvent", "published", eventType="MEDIA_FILE_FOUND", ids=lost)["published"])
        eventually(lambda: self.complete(names), timeout=180)
        self.assertEqual([], ADMIN.ask("deadLetters", "eventType errorMessage"))

    def test_a_crash_during_an_upload(self):
        Uploads.setUpClass()
        helper, data = Uploads(), CLIP.read_bytes() + b"\0" * 12_000_000  # More than two chunks; what is behind the film does no harm.
        name = f"Resumed {uuid.uuid4().hex[:6]}"
        made = ADMIN.post("/library-upload/sessions", helper.plan("movies", [(f"{name} (2020).mkv", len(data))])).json()
        file, size = made["files"][0], made["files"][0]["chunkSize"]
        self.assertGreater(len(data), 2 * size)
        self.assertEqual(200, ADMIN.post(f"/library-upload/sessions/{made['sessionId']}/files/{file['fileId']}/chunk?offset=0", data[:size]).status)
        stack.restart("node-a", "kill")
        stack.await_node("node-a")
        state = ADMIN.get(f"/library-upload/sessions/{made['sessionId']}").json()
        self.assertEqual(("ACTIVE", size), (state["status"], state["files"][0]["receivedBytes"]))
        self.assertEqual(200, helper.upload(made["sessionId"], file, data, size).status)
        film = eventually(lambda: next((f for f in content("movies", "name mediaFile { size }") if f["name"] == name), None))
        self.assertEqual(len(data), film["mediaFile"][0]["size"])
        eventually(settled)

    def test_a_restart_while_somebody_watches(self):
        file = movie_file("Patience")
        before = Playlist(file, "stream_video_copy.m3u8")
        packets(before.segment(0))
        token = ANNA.ask("createStreamToken", "token")["token"]
        stack.restart("node-a", "kill")
        stack.await_node("node-a")
        # The player only has its playlist and its token, and asks for the next segment.
        after = eventually(lambda: ADMIN.get(before.base + before.uris[4] + f"?token={token}").body)
        self.assertEqual(before.starts[4] - before.starts[0], round(min(packets(after))[0] - min(packets(before.segment(0)))[0], 2))
        eventually(answers)

    def test_the_other_node_is_away(self):
        name = self.new_films(1, "node-b", "remote")[0]  # One nobody played yet.
        ADMIN.ask("scanLibraries", libraryId=self.libraries["movies"])
        eventually(lambda: [f for f in content("movies", "name mediaFile { mediaFileStreams { id } }")
                            if f["name"] == name and f["mediaFile"] and f["mediaFile"][0]["mediaFileStreams"]])
        eventually(settled)
        file = movie_file(name)
        stack.engine("stop", stack.name("node-b"))
        try:
            began = time.monotonic()
            self.assertIn("Distant", [film["name"] for film in content("movies", "name")])
            self.assertLess(time.monotonic() - began, 5)
            self.assertTrue(Playlist(movie_file("Aurora"), "master.m3u8").uris)
            away = ADMIN.get(f"/hls/{file}/master.m3u8", timeout=150)
            self.assertIn(away.status, (502, 503, 504), away)
        finally:
            stack.engine("start", stack.name("node-b"))
            stack.await_node("node-b")
        eventually(answers)
        self.assertTrue(eventually(lambda: Playlist(file, "master.m3u8").uris))

    def test_the_broker_and_the_database_are_restarted(self):
        for part in ("broker", "database"):
            with self.subTest(part):
                stack.restart(part)
                eventually(answers, timeout=180)
                names = self.new_films(1)
                eventually(lambda: ADMIN.ask("scanLibraries", libraryId=self.libraries["movies"]), timeout=180)
                eventually(lambda names=names: self.complete(names), timeout=180)
                eventually(settled, timeout=180)
