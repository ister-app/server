"""What is somebody's own: settings, ratings, history, views, playlists, devices. And that it stays theirs."""

import uuid

from harness.client import eventually

from .support import ADMIN, ANNA, BOB, UNKNOWN, Case, content, forget, movie, scanned


class Personal(Case):
    @classmethod
    def setUpClass(cls):
        cls.libraries = scanned()
        cls.aurora = movie("Aurora")["id"]
        cls.album = next(a for a in content("albums", "id name tracks { id number discNumber }") if a["name"] == "Howling (2015)")
        cls.tracks = [t["id"] for t in cls.album["tracks"]]

    def test_who_am_i(self):
        self.assertEqual(("anna", False), tuple(ANNA.ask("me", "name isAdmin").values()))
        self.assertTrue(ADMIN.ask("me", "isAdmin")["isAdmin"])
        self.assertEqual({"anna": False, "bob": False, "root": True},
                         {user["name"]: user["isAdmin"] for user in ADMIN.ask("users", "name isAdmin")
                          if user["name"] in ("anna", "bob", "root")})
        others = {user["name"] for user in ANNA.ask("shareableUsers", "id name")}
        self.assertTrue({"bob", "root"} <= others and "anna" not in others, others)

    def test_settings(self):
        fields = "preferredAudioLanguages preferredSubtitleLanguages directPlay transcode maxVideoHeight autoSkipIntro hideSubtitlesMatchingAudio"
        self.assertEqual(["en", "nl"], sorted(BOB.ask("userSettings", fields)["preferredAudioLanguages"]))
        wanted = {"preferredAudioLanguages": ["nl"], "preferredSubtitleLanguages": [], "directPlay": True, "transcode": True,
                  "maxVideoHeight": 480, "autoSkipIntro": True, "hideSubtitlesMatchingAudio": False}
        self.assertEqual(wanted, ANNA.ask("updateUserSettings", fields, input=wanted))
        self.assertEqual(wanted, ANNA.at("node-b").ask("userSettings", fields))
        self.assertIsNone(BOB.ask("userSettings", fields)["maxVideoHeight"])

    def test_ratings(self):
        self.assertTrue(ANNA.ask("setRating", mediaType="MOVIE", mediaId=self.aurora, rating=8))
        self.assertEqual(8, ANNA.ask("movieById", "rating", id=self.aurora)["rating"])
        self.assertIsNone(BOB.ask("movieById", "rating", id=self.aurora)["rating"])
        rated = ANNA.ask("libraryById", "highestRatedMovies { name } rankedMovies(kind: HIGHEST_RATED) { content { name } }",
                         id=self.libraries["movies"])
        self.assertEqual(["Aurora"], [film["name"] for film in rated["highestRatedMovies"]])
        self.assertEqual(["Aurora"], [film["name"] for film in rated["rankedMovies"]["content"]])
        for wrong in (0, 11):
            self.refused(lambda wrong=wrong: ANNA.ask("setRating", mediaType="MOVIE", mediaId=self.aurora, rating=wrong), "BAD_REQUEST")
        self.assertTrue(ANNA.ask("setRating", mediaType="MOVIE", mediaId=self.aurora, rating=None))
        self.assertIsNone(ANNA.ask("movieById", "rating", id=self.aurora)["rating"])

    def test_history(self):
        track = self.tracks[0]
        forget(ANNA, "TRACK", track)
        for _ in range(2):
            self.assertTrue(ANNA.ask("markPlayed", "id watched", mediaType="TRACK", mediaId=track)["watched"])
        history = ANNA.ask("playbackHistory", "id watched createdAt", mediaType="TRACK", mediaId=track)
        self.assertEqual(2, len(history))
        self.assertEqual(2, ANNA.ask("trackById", "playCount", id=track)["playCount"])
        self.assertEqual(2, len(ANNA.ask("trackPlaybackHistory", "track { id }", scope="ALBUM", id=self.album["id"])))
        self.assertEqual([], BOB.ask("playbackHistory", "id", mediaType="TRACK", mediaId=track))
        self.assertFalse(self.allowed(lambda: BOB.ask("deleteWatchStatus", id=history[0]["id"])))
        self.assertTrue(ANNA.ask("deleteWatchStatus", id=history[0]["id"]))
        self.assertEqual(1, len(ANNA.ask("playbackHistory", "id", mediaType="TRACK", mediaId=track)))

    def allowed(self, call):
        """Whether somebody else's thing gave way."""
        try:
            return call()
        except AssertionError as error:
            self.assertNotIn("INTERNAL_ERROR", str(error))
            return False

    def test_views(self):
        view = {"name": "Old ones", "kind": "MOVIE", "libraryId": self.libraries["movies"], "sorting": "NAME", "sortingOrder": "ASCENDING",
                "filter": {"match": "ALL", "conditions": [{"field": "RELEASE_YEAR", "operator": "LESS_THAN", "value": "1990"}]}}
        fields = "id name kind libraryId filter { match conditions { field operator value } }"
        made = ANNA.ask("createSavedView", fields, input=view)
        self.assertEqual(view["filter"], made["filter"])
        self.assertIn(made["id"], [found["id"] for found in ANNA.ask("savedViews", fields, kind="MOVIE")])
        self.assertEqual("Older", ANNA.ask("updateSavedView", "name", id=made["id"], input=view | {"name": "Older"})["name"])
        self.assertEqual([], BOB.ask("savedViews", "id"))
        self.assertFalse(self.allowed(lambda: BOB.ask("updateSavedView", "name", id=made["id"], input=view)))
        self.assertFalse(self.allowed(lambda: BOB.ask("deleteSavedView", id=made["id"])))
        self.assertTrue(ANNA.ask("deleteSavedView", id=made["id"]))
        self.assertNotIn(made["id"], [found["id"] for found in ANNA.ask("savedViews", "id")])

    def test_playlists(self):
        fields = "id name type itemCount items { id track { id } }"
        made = ANNA.ask("createPlaylist", fields, input={"name": "Mine", "libraryId": self.libraries["music"], "type": "MANUAL"})
        for track in self.tracks:
            ANNA.ask("addPlaylistItem", "id", playlistId=made["id"], mediaId=track)

        def items():
            return ANNA.ask("playlistById", fields, id=made["id"])["items"]

        def tracks():
            return [item["track"]["id"] for item in items()]

        one, two, three = self.tracks
        self.assertEqual([one, two, three], tracks())
        ANNA.ask("movePlaylistItem", "id", playlistId=made["id"], playlistItemId=items()[2]["id"], afterPlaylistItemId=None)
        self.assertEqual([three, one, two], tracks())
        ANNA.ask("movePlaylistItem", "id", playlistId=made["id"], playlistItemId=items()[0]["id"], afterPlaylistItemId=items()[1]["id"])
        self.assertEqual([one, three, two], tracks())
        ANNA.ask("removePlaylistItem", "id", playlistId=made["id"], playlistItemId=items()[1]["id"])
        self.assertEqual([one, two], tracks())
        renamed = {"name": "Ours", "libraryId": self.libraries["music"], "type": "MANUAL"}
        self.assertEqual("Ours", ANNA.ask("updatePlaylist", "name", id=made["id"], input=renamed)["name"])
        self.assertIn("Ours", [found["name"] for found in ANNA.ask("playlists", "name", libraryId=self.libraries["music"])])
        self.assertIsNone(BOB.ask("playlistById", "id", id=made["id"]))
        self.assertFalse(self.allowed(lambda: BOB.ask("addPlaylistItem", "id", playlistId=made["id"], mediaId=one)))
        self.assertFalse(self.allowed(lambda: BOB.ask("deletePlaylist", id=made["id"])))
        queue = ANNA.ask("createPlayQueue", "playQueueItems { track { id } }", input={"sourceType": "PLAYLIST", "sourceId": made["id"]})
        self.assertEqual([one, two], [item["track"]["id"] for item in queue["playQueueItems"]])
        self.assertTrue(ANNA.ask("deletePlaylist", id=made["id"]))
        self.assertIsNone(ANNA.ask("playlistById", "id", id=made["id"]))

    def test_a_smart_playlist_follows_its_filter(self):
        smart = ANNA.ask("createPlaylist", "id", input={
            "name": "Moons", "libraryId": self.libraries["music"], "type": "SMART", "filterKind": "TRACK",
            "filter": {"match": "ALL", "conditions": [{"field": "TITLE", "operator": "CONTAINS", "value": "Moon"}]}})["id"]
        queue = ANNA.ask("createPlayQueue", "playQueueItems { track { metadata { title } } }", input={"sourceType": "PLAYLIST", "sourceId": smart})
        self.assertEqual(["Moon"], [item["track"]["metadata"][0]["title"] for item in queue["playQueueItems"]])
        self.assertTrue(ANNA.ask("deletePlaylist", id=smart))

    def test_devices(self):
        device = str(uuid.uuid4())
        made = ANNA.ask("registerDevice", "deviceId name platform", deviceId=device, name="Tablet", platform="ANDROID")
        self.assertEqual({"deviceId": device, "name": "Tablet", "platform": "ANDROID"}, made)
        self.assertTrue(ANNA.ask("pingDevice", deviceId=device))
        eventually(lambda: next(d for d in ANNA.ask("myDevices", "deviceId online") if d["deviceId"] == device)["online"])
        self.assertEqual("Slate", ANNA.ask("renameDevice", "name", deviceId=device, name="Slate")["name"])
        self.assertEqual([], [d for d in BOB.ask("myDevices", "deviceId") if d["deviceId"] == device])
        self.assertIsNone(BOB.ask("renameDevice", "name", deviceId=device, name="Mine now"))
        self.assertFalse(BOB.ask("removeDevice", deviceId=device))
        self.assertFalse(BOB.ask("sendDeviceCommand", deviceId=device, command="PLAY_MEDIA", mediaType="MOVIE", mediaId=self.aurora))
        with ANNA.at("node-b").subscribe("subscription($d: ID!) { deviceCommands(deviceId: $d) { command mediaType mediaId } }", d=device) as commands:
            commands.next(1)
            self.assertTrue(ANNA.ask("sendDeviceCommand", deviceId=device, command="PLAY_MEDIA", mediaType="MOVIE", mediaId=self.aurora))
            self.assertEqual({"command": "PLAY_MEDIA", "mediaType": "MOVIE", "mediaId": self.aurora}, commands.next()["deviceCommands"])
        with self.assertRaises(AssertionError):
            with BOB.subscribe("subscription($d: ID!) { deviceCommands(deviceId: $d) { command } }", d=device) as commands:
                commands.next(10)
        self.assertTrue(ANNA.ask("removeDevice", deviceId=device))
        self.assertFalse(ANNA.ask("pingDevice", deviceId=device))
        self.assertFalse(ANNA.ask("removeDevice", deviceId=UNKNOWN))
