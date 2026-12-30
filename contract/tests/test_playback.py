"""Queues, where somebody was, and playing with or for somebody else."""

import uuid

from harness.client import eventually

from .support import ADMIN, ANNA, BOB, STRANGER, Case, content, forget, movie, movie_file, scanned

QUEUE = "id currentItemId progressInMilliseconds shuffle playQueueItems { id type movie { id } track { id } episode { id number season { number } } }"
SESSION = "playQueueId title progressInMilliseconds playState controllable deviceName activityKind progressFraction progressLabel volume " \
          "durationInMilliseconds mediaFileId userName nodeName followerCount"


def share(now, control, allowed=()):
    """Who may see what Anna plays, and who may steer it."""
    ANNA.ask("updatePlaybackSharingSettings", "nowPlayingScope", input={
        "nowPlayingScope": now, "controlScope": control, "nowPlayingAllowedUserIds": list(allowed), "controlAllowedUserIds": list(allowed)})


class Playback(Case):
    @classmethod
    def setUpClass(cls):
        cls.libraries = scanned()
        cls.aurora, cls.patience = movie("Aurora")["id"], movie("Patience")["id"]
        cls.album = next(a for a in content("albums", "id name tracks { id }") if a["name"] == "Howling (2015)")
        cls.show = next(s for s in content("shows", "id releaseYear episodes { id number season { number } }") if s["releaseYear"] == 2015)

    def queue(self, user=ANNA, **more):
        return user.ask("createPlayQueue", QUEUE, input={"sourceType": "MOVIE", "sourceId": self.aurora} | more)

    def beat(self, queue, position, user=ANNA, item=None, **more):
        return user.ask("updatePlayQueue", QUEUE, id=queue["id"], progressInMilliseconds=position,
                        playQueueItemId=item or queue["playQueueItems"][0]["id"], **more)

    def session(self, queue, user=ANNA):
        return next((s for s in user.ask("serverActivitySnapshot", f"nowPlaying {{ {SESSION} }}")["nowPlaying"] if s["playQueueId"] == queue["id"]), None)

    def continuing(self, user=ANNA):
        return [(entry["type"], (entry["movie"] or entry["episode"] or {}).get("id")) for entry in
                user.ask("recentlyWatched", "type movie { id } episode { id }")]

    def episode(self, season, number):
        return next(e["id"] for e in self.show["episodes"] if (e["season"]["number"], e["number"]) == (season, number))

    def test_a_queue_can_be_changed(self):
        share("EVERYONE", "PRIVATE")
        queue = self.queue(sourceType="ALBUM", sourceId=self.album["id"])
        one, two, three = (track["id"] for track in self.album["tracks"])

        def tracks(changed):
            return [item["track"]["id"] for item in changed["playQueueItems"]]

        self.assertEqual([one, two, three], tracks(queue))
        items = [item["id"] for item in queue["playQueueItems"]]
        self.assertEqual([three, one, two], tracks(ANNA.ask("movePlayQueueItem", QUEUE, playQueueId=queue["id"], playQueueItemId=items[2])))
        self.assertEqual([three, two], tracks(ANNA.ask("removePlayQueueItem", QUEUE, playQueueId=queue["id"], playQueueItemId=items[0])))
        more = ANNA.ask("addPlayQueueItem", QUEUE, playQueueId=queue["id"], mediaType="TRACK", mediaId=one, afterPlayQueueItemId=items[2])
        self.assertEqual([three, one, two], tracks(more))
        whole = ANNA.ask("addPlayQueueAlbum", QUEUE, playQueueId=queue["id"], albumId=self.album["id"])
        self.assertEqual([three, one, two, one, two, three], tracks(whole))
        self.assertEqual(whole["playQueueItems"], ANNA.at("node-b").ask("getPlayQueue", QUEUE, id=queue["id"])["playQueueItems"])
        self.hidden(lambda: BOB.ask("getPlayQueue", QUEUE, id=queue["id"]))
        self.refused(lambda: BOB.ask("removePlayQueueItem", QUEUE, playQueueId=queue["id"], playQueueItemId=items[1]), "NOT_FOUND", "FORBIDDEN", "BAD_REQUEST")

    def test_a_queue_of_a_show_starts_where_asked(self):
        start = self.episode(1, 2)
        queue = self.queue(sourceType="SHOW", sourceId=self.show["id"], startId=start)
        order = [(item["episode"]["season"]["number"], item["episode"]["number"]) for item in queue["playQueueItems"]]
        self.assertEqual([(1, 2), (1, 3), (1, 4), (1, 6), (2, 1)], order[order.index((1, 2)):][:5])
        current = next(item for item in queue["playQueueItems"] if item["id"] == queue["currentItemId"])
        self.assertEqual(start, current["episode"]["id"])
        shuffled = self.queue(sourceType="LIBRARY", sourceId=self.libraries["music"], shuffle=True)
        self.assertTrue(shuffled["shuffle"])

    def test_where_somebody_was(self):
        def status():
            return ANNA.ask("movieById", "watchStatus { progressInMilliseconds watched }", id=self.patience)["watchStatus"]

        forget(ANNA, "MOVIE", self.patience)
        queue = self.queue(sourceId=self.patience)
        # A minute has to be seen before it counts.
        self.beat(queue, 30_000)
        self.assertEqual([], status())
        self.beat(queue, 80_000, streamSettings={"direct": True, "transcode": True, "mediaFileId": movie_file("Patience")})
        self.assertEqual(80_000, ANNA.at("node-b").ask("getPlayQueue", QUEUE, id=queue["id"])["progressInMilliseconds"])
        self.assertEqual([{"progressInMilliseconds": 80_000, "watched": False}], status())
        self.assertEqual(("MOVIE", self.patience), self.continuing()[0])
        self.assertNotIn(("MOVIE", self.patience), self.continuing(ADMIN))
        # Whoever stops in the last minute has seen it.
        self.beat(queue, 150_000)
        self.assertTrue(status()[0]["watched"])
        self.assertNotIn(("MOVIE", self.patience), self.continuing())
        self.refused(lambda: self.beat(queue, 1, user=BOB), "NOT_FOUND", "FORBIDDEN", "BAD_REQUEST")
        ANNA.ask("endPlayback", playQueueId=queue["id"])

    def test_the_next_episode_is_ready(self):
        for episode in self.show["episodes"]:
            forget(ANNA, "EPISODE", episode["id"])
        ANNA.ask("markPlayed", "id", mediaType="EPISODE", mediaId=self.episode(1, 1))
        self.assertIn(("EPISODE", self.episode(1, 2)), self.continuing())
        # Over what was never there, and over the end of a season.
        ANNA.ask("markPlayed", "id", mediaType="EPISODE", mediaId=self.episode(1, 6))
        self.assertIn(("EPISODE", self.episode(2, 1)), self.continuing())
        ANNA.ask("markPlayed", "id", mediaType="EPISODE", mediaId=self.episode(2, 1))
        self.assertFalse([entry for entry in self.continuing() if entry[0] == "EPISODE"])

    def test_now_playing_and_who_may_see_and_steer(self):
        device = str(uuid.uuid4())
        queue = self.queue()
        # The player begins before it has registered itself: its name has to come up all the same.
        self.beat(queue, 1000, deviceId=device)
        ANNA.ask("registerDevice", "name", deviceId=device, name="Kitchen", platform="WEB")
        eventually(lambda: (self.beat(queue, 2000, deviceId=device, volume=40), self.session(queue)["deviceName"] == "Kitchen")[1], timeout=20)
        seen = self.session(queue)
        self.assertEqual(("Aurora", 2000, "PLAYING", 40, "PLAYBACK", True, "anna"), tuple(seen[name] for name in (
            "title", "progressInMilliseconds", "playState", "volume", "activityKind", "controllable", "userName")))
        self.assertAlmostEqual(60_000, seen["durationInMilliseconds"], delta=500)

        bob = BOB.ask("me", "id")["id"]
        share("PRIVATE", "PRIVATE")
        self.assertEqual("PRIVATE", ANNA.ask("playbackSharingSettings", "nowPlayingScope")["nowPlayingScope"])
        eventually(lambda: self.session(queue, BOB) is None)
        self.assertFalse(BOB.ask("sendPlaybackCommand", playQueueId=queue["id"], command="PAUSE"))
        share("ALLOWLIST", "PRIVATE", [bob])
        eventually(lambda: self.session(queue, BOB))
        self.assertFalse(self.session(queue, BOB)["controllable"])
        for _ in range(2):  # Saving what is already so is no error.
            share("ALLOWLIST", "ALLOWLIST", [bob])
            self.assertTrue(ANNA.ask("setSessionSharing", playQueueId=queue["id"], controlScope="ALLOWLIST", allowedUserIds=[bob]))
        eventually(lambda: self.session(queue, BOB)["controllable"])
        # The player listens at one node, the remote control is at the other.
        with ANNA.at("node-b").subscribe("subscription($q: ID!) { playbackCommands(playQueueId: $q) { command positionInMilliseconds volume } }",
                                         q=queue["id"]) as commands:
            commands.next(1)
            self.assertTrue(BOB.ask("sendPlaybackCommand", playQueueId=queue["id"], command="SEEK", positionInMilliseconds=30_000))
            self.assertEqual({"command": "SEEK", "positionInMilliseconds": 30_000, "volume": None}, commands.next()["playbackCommands"])
            self.assertTrue(BOB.ask("sendPlaybackCommand", playQueueId=queue["id"], command="SET_VOLUME", volume=300))
            self.assertEqual(100, commands.next()["playbackCommands"]["volume"])
        self.assertTrue(ANNA.ask("setSessionSharing", playQueueId=queue["id"], controlScope="PRIVATE"))
        eventually(lambda: (self.beat(queue, 3000), not self.session(queue, BOB)["controllable"])[1])
        with BOB.at("node-b").subscribe("subscription { nowPlaying { playQueueId playState } }") as playing:
            playing.until(lambda event: queue["id"] in [s["playQueueId"] for s in event["nowPlaying"]])
            self.beat(queue, 4000, playState="PAUSED")
            playing.until(lambda event: {"playQueueId": queue["id"], "playState": "PAUSED"} in event["nowPlaying"])
            self.refused(lambda: BOB.ask("endPlayback", playQueueId=queue["id"]), "FORBIDDEN")
            self.assertTrue(ANNA.ask("endPlayback", playQueueId=queue["id"]))
            playing.until(lambda event: queue["id"] not in [s["playQueueId"] for s in event["nowPlaying"]])
        self.assertFalse(ANNA.ask("sendPlaybackCommand", playQueueId=queue["id"], command="PAUSE"))
        with self.assertRaises(AssertionError):
            with STRANGER.subscribe("subscription { nowPlaying { playQueueId } }") as playing:
                playing.next(10)

    def test_following(self):
        share("EVERYONE", "EVERYONE")
        queue = self.queue(sourceId=self.patience)
        self.beat(queue, 1000)
        eventually(lambda: self.session(queue, BOB))
        device = str(uuid.uuid4())
        self.assertEqual("OK", BOB.ask("followPlayQueue", playQueueId=queue["id"], deviceId=device, active=True))
        followers = eventually(lambda: ANNA.at("node-b").ask("sessionFollowers", "userId userName deviceId", playQueueId=queue["id"]))
        self.assertEqual([("bob", device)], [(f["userName"], f["deviceId"]) for f in followers])
        self.assertEqual([], BOB.ask("sessionFollowers", "userId", playQueueId=queue["id"]))
        self.beat(queue, 90_000)
        self.assertIn(90_000, [s["progressInMilliseconds"] for s in
                               BOB.ask("movieById", "watchStatus { progressInMilliseconds }", id=self.patience)["watchStatus"]])
        self.assertTrue(ANNA.ask("removeFollower", playQueueId=queue["id"], userId=followers[0]["userId"]))
        eventually(lambda: not ANNA.ask("sessionFollowers", "userId", playQueueId=queue["id"]))
        ANNA.ask("endPlayback", playQueueId=queue["id"])

    def test_reading_is_an_activity(self):
        book = next(b["id"] for b in content("books", "id name") if b["name"] == "Night Flight")
        session, device = str(uuid.uuid4()), str(uuid.uuid4())
        self.assertTrue(ANNA.ask("reportActivity", sessionId=session, mediaType="BOOK", mediaId=book, progressFraction=0.4,
                                 progressLabel="Page 4", playState="PLAYING", deviceId=device))
        seen = eventually(lambda: self.session({"id": session}))
        self.assertEqual(("READING", 0.4, "Page 4"), (seen["activityKind"], seen["progressFraction"], seen["progressLabel"]))
        self.refused(lambda: ANNA.ask("reportActivity", sessionId=session, mediaType="MOVIE", mediaId=self.aurora, playState="PLAYING", deviceId=device),
                     "BAD_REQUEST")
        self.assertTrue(ANNA.ask("endActivity", sessionId=session))
        eventually(lambda: self.session({"id": session}) is None)

    def test_the_server_tells_what_it_does(self):
        with ADMIN.subscribe("subscription { serverActivity { type nodeName nodeInfo { version ffmpegMajorVersion } } }") as activity:
            nodes = set()
            activity.until(lambda event: nodes.add(event["serverActivity"]["nodeName"]) or nodes >= {"node-a", "node-b"})
