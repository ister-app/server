"""Libraries, browsing, filters, and that a closed library is nowhere to be seen."""

import json

from harness.client import GraphQlError, eventually

from .support import ADMIN, ANNA, BOB, PICTURE, UNKNOWN, Case, content, download, movie, movie_file, scanned

SECRET = "Vault"


class Libraries(Case):
    @classmethod
    def setUpClass(cls):
        cls.libraries = scanned()
        cls.vault, cls.vault_file = movie(SECRET)["id"], movie_file(SECRET)
        cls.vault_image = ADMIN.ask("movieById", f"images {{ {PICTURE} }}", id=cls.vault)["images"][0]
        cls.reed = next(p["id"] for p in content("persons", "id name") if p["name"] == "Alexandra Reed")
        ADMIN.ask("setLibraryVisibleToAll", libraryId=cls.libraries["secret"], visibleToAll=False)

    def test_libraries(self):
        kinds = {library["name"]: library["type"] for library in ADMIN.ask("libraries", "name type")}
        self.assertEqual({"movies": "MOVIE", "secret": "MOVIE", "shows": "SHOW", "music": "MUSIC", "books": "BOOK",
                          "comics": "COMIC", "games": "GAME", "photos": "PHOTO", "podcasts": "PODCAST"}, kinds)
        one = ANNA.ask("libraryById", "id name visibleToAll sorting sortingOrder", id=self.libraries["movies"])
        self.assertEqual(("movies", True), (one["name"], one["visibleToAll"]))
        self.assertIsNone(ANNA.ask("libraryById", "id", id=UNKNOWN))

    def test_a_closed_library_is_nowhere(self):
        """Everything that leads to a film, asked by somebody who may not see one of them."""
        self.assertNotIn("secret", [library["name"] for library in ANNA.ask("libraries", "name")])
        for field, argument in (("libraryById", self.libraries["secret"]), ("movieById", self.vault)):
            self.hidden(lambda field=field, argument=argument: ANNA.ask(field, "id", id=argument))
        self.assertNotIn(SECRET, [film["name"] for film in content("movies", "name", ANNA)])
        self.assertEqual([], content("movies", "name", ANNA, libraryId=self.libraries["secret"]))
        person = ANNA.ask("personById", "name credits { characterName movie { name } }", id=self.reed)
        # No film, and no part in one either: "Lead of 102, in something you may not know of" is a leak as well.
        self.assertEqual([{"characterName": "Lead of 101", "movie": {"name": "Aurora"}}], person["credits"])
        self.hidden(lambda: ANNA.ask("cast", "content { characterName }", movieId=self.vault)["content"])
        for term in ("vault", "sight", "alexandra"):
            hits = ANNA.ask("search", "__typename ... on Movie { name } ... on Person { name credits { movie { name } } }", term=term)
            self.assertNotIn(SECRET, json.dumps(hits))
        for source in ({"sourceType": "MOVIE", "sourceId": self.vault}, {"sourceType": "LIBRARY", "sourceId": self.libraries["secret"]}):
            with self.subTest(source["sourceType"]):
                try:
                    queue = ANNA.ask("createPlayQueue", "playQueueItems { movie { name } }", input=source)
                    self.assertNotIn(SECRET, json.dumps(queue))
                except GraphQlError as error:
                    self.assertFalse(error.kinds & {"INTERNAL_ERROR"}, error)
        self.assertEqual(404, ANNA.get(f"/hls/{self.vault_file}/master.m3u8").status)
        self.assertEqual(404, download(self.vault_image, ANNA).status)
        self.assertEqual(404, ANNA.http("HEAD", f"/mediaFile/{self.vault_file}/download").status)
        self.assertEqual(200, ANNA.http("HEAD", f"/mediaFile/{movie_file('Aurora')}/download").status)
        for field, arguments in (("markPlayed", {"mediaType": "MOVIE", "mediaId": self.vault}),
                                 ("createPlaylist", {"input": {"name": "x", "libraryId": self.libraries["secret"], "type": "MANUAL"}})):
            with self.subTest(field):
                self.refused(lambda field=field, arguments=arguments: ANNA.ask(field, "id", **arguments),
                             "NOT_FOUND", "FORBIDDEN", "BAD_REQUEST")

    def test_no_rating_for_what_is_closed(self):
        try:
            self.assertFalse(ANNA.ask("setRating", mediaType="MOVIE", mediaId=self.vault, rating=8))
        except GraphQlError as error:
            self.assertTrue(error.kinds <= {"NOT_FOUND", "FORBIDDEN"}, error)
        self.assertIsNone(ADMIN.ask("movieById", "rating", id=self.vault)["rating"])

    def test_what_is_no_id_and_what_nothing_has(self):
        self.refused(lambda: ANNA.ask("movieById", "id", id="aurora"), "BAD_REQUEST")
        self.refused(lambda: ANNA.ask("movies", "content { id }", libraryId="movies"), "BAD_REQUEST")
        self.refused(lambda: ANNA.ask("createPlayQueue", "id", input={"sourceType": "MOVIE", "sourceId": "aurora"}), "BAD_REQUEST")
        self.refused(lambda: ADMIN.ask("scanLibraries", libraryId=UNKNOWN), "NOT_FOUND")

    def test_giving_and_taking_access(self):
        bob = next(user["id"] for user in ADMIN.ask("users", "id name") if user["name"] == "bob")
        library = self.libraries["secret"]
        self.assertTrue(ADMIN.ask("setUserLibraryAccess", userId=bob, libraryId=library, granted=True))
        eventually(lambda: BOB.ask("movieById", "name", id=self.vault))
        self.assertEqual(200, BOB.http("HEAD", f"/mediaFile/{self.vault_file}/download").status)
        self.assertEqual(200, download(self.vault_image, BOB).status)
        self.assertIn("secret", [entry["name"] for user in ADMIN.ask("users", "id grantedLibraries { name }") if user["id"] == bob
                                 for entry in user["grantedLibraries"]])
        self.assertIsNone(ANNA.ask("movieById", "name", id=self.vault))
        self.assertTrue(ADMIN.ask("setUserLibraryAccess", userId=bob, libraryId=library, granted=False))
        eventually(lambda: BOB.ask("movieById", "name", id=self.vault) is None)
        # The other node hears of it as well, also when it had answered before.
        eventually(lambda: BOB.at("node-b").ask("movieById", "name", id=self.vault) is None, timeout=90)

    def test_pages_and_order(self):
        def names(**more):
            page = ANNA.ask("movies", "content { name releaseYear } totalElements totalPages number size", **more)
            return page, [film["name"] for film in page["content"]]
        every, all_names = names(size=100, sorting="NAME", sortingOrder="ASCENDING")
        self.assertEqual(sorted(all_names, key=str.casefold), all_names)
        self.assertEqual(all_names[::-1], names(size=100, sorting="NAME", sortingOrder="DESCENDING")[1])
        paged = []
        for number in range(every["totalElements"] // 2 + 1):
            page, found = names(page=number, size=2, sorting="NAME", sortingOrder="ASCENDING")
            self.assertEqual((number, 2, every["totalElements"]), (page["number"], page["size"], page["totalElements"]))
            paged += found
        self.assertEqual(all_names, paged)
        years = [film["releaseYear"] for film in names(size=100, sorting="RELEASE_YEAR", sortingOrder="ASCENDING")[0]["content"]]
        self.assertEqual(sorted(years), years)
        for library, field in (("shows", "shows"), ("shows", "episodes"), ("music", "albums"), ("music", "tracks"), ("books", "books"),
                               ("comics", "series"), ("games", "games"), ("music", "persons")):
            with self.subTest(field):
                self.assertTrue(content(field, "id", ANNA, libraryId=self.libraries[library]))

    def test_filters(self):
        def found(field, *conditions, match="ALL", **more):
            conditions = [dict(zip(("field", "operator", "value"), condition)) for condition in conditions]
            return sorted(item["name"] for item in content(field, "name", ANNA, filter={"match": match, "conditions": conditions, **more}))
        for conditions, wanted in (
                ([("TITLE", "EQUALS", "Aurora")], ["Aurora"]), ([("TITLE", "CONTAINS", "light")], ["Half (Light)"]),
                ([("RELEASE_YEAR", "LESS_THAN", "1980")], ["2001 A Space"]),
                ([("RELEASE_YEAR", "GREATER_THAN", "1980"), ("RELEASE_YEAR", "LESS_THAN", "2000")], ["Aliën één", "Half (Light)"]),
                ([("TITLE", "CONTAINS", "%")], [])):
            with self.subTest(conditions):
                self.assertEqual(wanted, found("movies", *conditions))
        self.assertEqual(["Aurora", "Half (Light)"], found("movies", ("TITLE", "EQUALS", "Aurora"), ("TITLE", "CONTAINS", "light"), match="ANY"))
        nested = {"match": "ANY", "conditions": [{"field": "RELEASE_YEAR", "operator": "EQUALS", "value": year} for year in ("1986", "1999")]}
        self.assertEqual(["Half (Light)"], found("movies", ("TITLE", "CONTAINS", "l"), ("TITLE", "NOT_CONTAINS", "één"), groups=[nested]))
        self.assertEqual(["Howling (2015)"], found("albums", ("ARTIST_NAME", "EQUALS", "Wolves")))
        self.refused(lambda: found("movies", ("RELEASE_YEAR", "LESS_THAN", "soon")), "BAD_REQUEST")
        self.refused(lambda: found("movies", ("ALBUM_NAME", "EQUALS", "x")), "BAD_REQUEST")

    def test_the_parts_of_a_show_and_an_album(self):
        show = next(s for s in content("shows", "id name releaseYear", ANNA) if s["releaseYear"] == 2015)
        whole = ANNA.ask("showById", "seasons { id number episodes { id number } } related { id }", id=show["id"])
        self.assertEqual({0, 1, 2}, {season["number"] for season in whole["seasons"]})
        season = next(s for s in whole["seasons"] if s["number"] == 1)
        self.assertEqual(1, ANNA.ask("seasonById", "number show { name } episodes { number }", id=season["id"])["number"])
        episode = ANNA.ask("episodeById", "number show { name } season { number }", id=season["episodes"][0]["id"])
        self.assertEqual("Harbour", episode["show"]["name"])
        double = next(e for e in ANNA.ask("seasonById", "episodes { number mediaFile { episodes { number } } "
                                                        "mediaFileParts { startInMilliseconds durationInMilliseconds } }", id=season["id"])["episodes"]
                      if e["number"] == 4)
        self.assertEqual({3, 4}, {part["number"] for part in double["mediaFile"][0]["episodes"]})
        album = next(a for a in content("albums", "id name", ANNA) if a["name"] == "Howling (2015)")
        tracks = ANNA.ask("albumById", "tracks { discNumber number artists { person { id name } } } artist { name }", id=album["id"])
        self.assertEqual([(1, 1), (1, 2), (2, 1)], [(t["discNumber"], t["number"]) for t in tracks["tracks"]])
        otter = next(credit["person"]["id"] for t in tracks["tracks"] for credit in t["artists"] if credit["person"]["name"] == "Otter")
        self.assertEqual(["Howling (2015)"], [a["name"] for a in content("albums", "name", ANNA, appearsOnArtistId=otter)])

    def test_the_order_of_a_library_is_kept_for_a_user(self):
        library = self.libraries["movies"]
        self.assertTrue(ANNA.ask("setLibrarySorting", libraryId=library, sorting="RELEASE_YEAR", sortingOrder="DESCENDING"))
        self.assertEqual({"sorting": "RELEASE_YEAR", "sortingOrder": "DESCENDING"}, ANNA.ask("libraryById", "sorting sortingOrder", id=library))
        self.assertNotEqual("RELEASE_YEAR", BOB.ask("libraryById", "sorting", id=library)["sorting"])
