"""What the metadata services know, and that it ends up at the right item. The services are harness/stub.py."""

from harness import stack
from harness.client import eventually, stub

from .support import ADMIN, ANNA, PICTURE, UNKNOWN, Case, content, download, movie, movie_file, scanned, settled

METADATA = "metadata { language title description source genre tagline released }"


def one(field, selection, name, **more):
    return next(item for item in content(field, "name " + selection, **more) if item["name"] == name)


class Metadata(Case):
    @classmethod
    def setUpClass(cls):
        scanned()

    def test_a_film(self):
        film = one("movies", f"tmdbId imdbId contentRating keywords trailerKey trailerSite {METADATA} images {{ type source }} "
                             "cast { characterName creditType castOrder person { name birthYear } }", "Aurora")
        self.assertEqual((101, "PG-13", "trailer", "YouTube"),
                         tuple(film[name] for name in ("tmdbId", "contentRating", "trailerKey", "trailerSite")))
        self.assertIn("ice", film["keywords"])
        # One row for each language of the server, in the three letters of ISO 639-2.
        self.assertEqual(["eng", "nld"], sorted(row["language"] for row in film["metadata"]))
        self.assertEqual({"Light over the ice."}, {row["description"] for row in film["metadata"]})
        self.assertEqual({"TMDB"}, {row["source"] for row in film["metadata"]})
        self.assertEqual({"COVER", "BACKGROUND"}, {image["type"] for image in film["images"]})
        self.assertEqual([{"characterName": "Lead of 101", "creditType": "CAST", "castOrder": 0,
                           "person": {"name": "Alexandra Reed", "birthYear": 1970}}], film["cast"])

    def test_an_unknown_film_stays_as_the_file_says(self):
        film = one("movies", f"tmdbId {METADATA} cast {{ id }}", "Half (Light)")
        self.assertEqual((None, []), (film["tmdbId"], film["cast"]))
        self.assertFalse([row for row in film["metadata"] if row["source"] == "TMDB"])

    def test_a_show_and_its_episodes(self):
        show = next(s for s in content("shows", f"name releaseYear tmdbId imdbId contentRating {METADATA} cast {{ characterName person {{ name }} }} "
                                                f"episodes {{ number season {{ number }} {METADATA} images {{ type source }} }}")
                    if s["name"] == "Harbour" and s["releaseYear"] == 2015)
        self.assertEqual((201, "tt0000201", "TV-PG"), (show["tmdbId"], show["imdbId"], show["contentRating"]))
        self.assertEqual([{"characterName": "Skipper", "person": {"name": "Sam Rivers"}}], show["cast"])
        for episode in show["episodes"]:
            where = (episode["season"]["number"], episode["number"])
            with self.subTest(where):
                self.assertIn(f"Tide {where[0]}.{where[1]}", {row["title"] for row in episode["metadata"]})
                self.assertTrue(episode["images"])

    def test_an_actor_has_one_page(self):
        reeds = [person for person in content("persons", "name id credits { movie { name } show { name } } images { id }")
                 if person["name"] == "Alexandra Reed"]
        self.assertEqual(1, len(reeds))
        self.assertEqual(["Aurora", "Vault"], sorted(credit["movie"]["name"] for credit in reeds[0]["credits"]))
        self.assertEqual("Alexandra Reed", ADMIN.ask("personById", "name", id=reeds[0]["id"])["name"])
        cast = ADMIN.ask("cast", "totalElements content { person { name } }", movieId=movie("Aurora")["id"])
        self.assertEqual((1, "Alexandra Reed"), (cast["totalElements"], cast["content"][0]["person"]["name"]))

    def test_music_and_books(self):
        artist = one("persons", METADATA, "Wolves")
        self.assertTrue([row for row in artist["metadata"] if row["source"] == "MUSICBRAINZ"], artist)
        book = one("books", METADATA, "Night Flight")
        self.assertIn("An owl crosses a moonlit country.", {row["description"] for row in book["metadata"]})

    def test_pictures(self):
        image = one("movies", f"images {{ {PICTURE} }}", "Aurora")["images"][0]
        whole = download(image, ANNA)
        self.assertEqual((200, "image/jpeg"), (whole.status, whole.headers["Content-Type"]))
        self.assertTrue(whole.body.startswith(b"\xff\xd8"))
        self.assertIn("private", whole.headers["Cache-Control"])
        again = download(image, ANNA, **{"If-None-Match": whole.headers["ETag"]})
        self.assertEqual((304, b""), (again.status, again.body))
        small = download(image, ANNA, "?width=160")
        self.assertEqual(200, small.status)
        self.assertNotEqual(whole.headers["ETag"], small.headers["ETag"])
        self.assertEqual(404, ANNA.get(f"/images/{UNKNOWN}/download").status)

    def test_searching(self):
        def found(term, user=ADMIN, **more):
            answer = user.ask("search", "__typename ... on Movie { name } ... on Show { name } ... on Person { name } ... on Album { name } "
                                        "... on Book { name } ... on Track { id } ... on Episode { id } ... on Game { name }", term=term, **more)
            return {(hit["__typename"], hit.get("name")) for hit in answer}
        eventually(lambda: ("Movie", "Aurora") in found("aurora"))
        self.assertIn(("Movie", "Aurora"), found("arora"), "a letter short")
        self.assertIn(("Show", "Harbour"), found("harbour"))
        self.assertIn(("Person", "Alexandra Reed"), found("alexandra"))
        self.assertIn(("Album", "Howling (2015)"), found("howling"))
        self.assertIn(("Game", "Star Road"), found("star road"))
        self.assertNotIn(("Movie", "Aurora"), found("aurora", libraryId=scanned()["shows"]))
        self.assertTrue(ADMIN.ask("rebuildSearchIndex"))
        eventually(settled)
        self.assertIn(("Movie", "Aurora"), found("aurora"))

    def test_refreshing_asks_again(self):
        ids = {"refreshMovie": ("movieId", movie("Aurora")["id"], "/tmdb/"),
               "refreshShow": ("showId", one("shows", "id", "Harbour")["id"], "/tmdb/"),
               "refreshPerson": ("personId", one("persons", "id", "Wolves")["id"], "/musicbrainz/"),
               "refreshAlbum": ("albumId", one("albums", "id", "Howling (2015)")["id"], "/musicbrainz/")}
        episode = next(s for s in content("shows", "name releaseYear episodes { id }") if s["releaseYear"] == 2015)["episodes"][0]["id"]
        ids["refreshEpisode"] = ("episodeId", episode, "/tmdb/")
        for operation, (argument, item, service) in ids.items():
            with self.subTest(operation):
                stub("/reset", {})
                self.assertTrue(ADMIN.ask(operation, **{argument: item}))
                eventually(lambda service=service: [r for r in stub("/requests") if r["path"].startswith(service)])
                eventually(settled)
        track = one("albums", "tracks { id }", "Howling (2015)")["tracks"][0]["id"]
        self.assertTrue(ADMIN.ask("refreshTrack", trackId=track))
        self.assertTrue(ADMIN.ask("refreshMetadata", mode="MISSING"))
        eventually(settled)
        self.assertEqual("Light over the ice.", one("movies", METADATA, "Aurora")["metadata"][0]["description"])
        self.assertTrue(ADMIN.ask("trackById", "metadata { title }", id=track)["metadata"])

    def test_an_admin_chooses_the_picture(self):
        target = {"movieId": movie("Aurora")["id"]}

        def current():
            return ADMIN.ask("imageCandidates", "current { id selected source } remote { sourceUri source }", target=target, type="COVER")

        first = current()
        self.assertTrue([candidate for candidate in first["remote"] if candidate["source"] == "TMDB"], first)
        remote = ADMIN.ask("selectRemoteImage", "id selected", target=target, type="COVER", sourceUri=first["remote"][0]["sourceUri"])
        self.assertTrue(remote["selected"])
        frame = ADMIN.ask("selectVideoFrame", PICTURE, target=target, type="COVER", mediaFileId=movie_file("Aurora"),
                          positionMs=5000)
        self.assertEqual("USER", frame["source"])
        self.assertEqual([frame["id"]], [image["id"] for image in current()["current"] if image["selected"]])
        self.assertTrue(download(frame, ANNA).body)
        own = ADMIN.post(f"/artwork/upload?type=COVER&movieId={target['movieId']}", (stack.WORK / "feed" / "cover.jpg").read_bytes(),
                         kind="image/jpeg")
        self.assertLess(own.status, 300, own)
        self.assertEqual(remote["id"], ADMIN.ask("selectImage", "id", imageId=remote["id"])["id"])
        self.assertTrue(ADMIN.ask("deleteImage", imageId=frame["id"]))
        self.assertNotIn(frame["id"], [image["id"] for image in current()["current"]])
        self.assertTrue(ADMIN.ask("clearSelectedImage", target=target, type="COVER"))
        self.assertFalse([image for image in current()["current"] if image["selected"]])
        self.refused(lambda: ADMIN.ask("selectImage", "id", imageId=UNKNOWN), "NOT_FOUND", "BAD_REQUEST")
