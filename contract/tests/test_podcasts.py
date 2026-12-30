"""Podcasts: from a feed on the network to something that can be listened to."""

from harness.client import eventually, stub

from .support import ADMIN, ANNA, BOB, Case, content, scanned, settled

FEED = "http://stub:8000/feed/feed.xml"
EPISODE = "id episodeNumber downloaded durationInMilliseconds publishedAt metadata { title } mediaFile { id mediaFileStreams { id } }"


class Podcasts(Case):
    @classmethod
    def setUpClass(cls):
        scanned()
        cls.podcast = ADMIN.ask("subscribePodcast", "id", feedUrl=FEED)["id"]
        eventually(lambda: len(cls.episodes()) == 4)
        eventually(settled)

    @classmethod
    def episodes(cls, user=ADMIN, **more):
        return user.ask("podcastEpisodes", f"content {{ {EPISODE} }}", podcastId=cls.podcast, size=50, **more)["content"]

    def test_the_feed_is_read(self):
        podcast = ANNA.ask("podcastById", "title author active images { type } metadata { description }", id=self.podcast)
        self.assertEqual(("Contract Cast", "The Suite", True), (podcast["title"], podcast["author"], podcast["active"]))
        self.assertTrue(podcast["images"])
        self.assertIn(self.podcast, [found["id"] for found in content("podcasts", "id", ANNA)])
        self.assertEqual([4, 3, 2, 1], [e["episodeNumber"] for e in self.episodes()], "the newest first")
        self.assertEqual("Episode 4", self.episodes()[0]["metadata"][0]["title"])
        # The newest are fetched by themselves, the others when somebody asks.
        self.assertTrue({4, 3} <= {e["episodeNumber"] for e in self.episodes() if e["downloaded"]})

    def test_an_older_episode_on_request(self):
        first = next(e for e in self.episodes() if e["episodeNumber"] == 1)
        self.assertTrue(ANNA.ask("downloadPodcastEpisode", episodeId=first["id"]))
        got = eventually(lambda: next((e for e in self.episodes() if e["episodeNumber"] == 1 and e["mediaFile"]
                                       and e["mediaFile"][0]["mediaFileStreams"]), None))
        file = got["mediaFile"][0]
        # What is fetched is kept by the node that fetched it; any node can play it.
        for node in ("node-a", "node-b"):
            with self.subTest(node):
                self.assertIn("stream_audio", ANNA.at(node).get(f"/hls/{file['id']}/master.m3u8").text)
        self.assertEqual("Contract Cast", ANNA.ask("podcastEpisodeById", "podcast { title }", id=first["id"])["podcast"]["title"])

    def test_a_feed_read_again_gives_nothing_twice(self):
        stub("/reset", {})
        self.assertTrue(ANNA.ask("refreshPodcasts"))
        eventually(lambda: [r for r in stub("/requests") if r["path"] == "/feed/feed.xml"])
        eventually(settled)
        self.assertEqual(4, len(self.episodes()))

    def test_the_order_is_ones_own(self):
        self.assertTrue(ANNA.ask("setPodcastEpisodeOrder", podcastId=self.podcast, order="ASCENDING"))
        self.assertEqual("ASCENDING", ANNA.ask("podcastById", "episodeOrder", id=self.podcast)["episodeOrder"])
        self.assertEqual("DESCENDING", BOB.ask("podcastById", "episodeOrder", id=self.podcast)["episodeOrder"])
        queue = ANNA.ask("createPlayQueue", "playQueueItems { podcastEpisode { episodeNumber } }",
                         input={"sourceType": "PODCAST", "sourceId": self.podcast})
        self.assertEqual([1, 2, 3, 4], [item["podcastEpisode"]["episodeNumber"] for item in queue["playQueueItems"]])

    def test_the_directory(self):
        self.assertEqual([{"name": "Contract Cast", "feedUrl": FEED}], ANNA.ask("searchPodcastDirectory", "name feedUrl", term="contract"))

    def test_leaving_and_coming_back(self):
        self.assertTrue(ADMIN.ask("unsubscribePodcast", id=self.podcast))
        self.assertFalse(ADMIN.ask("podcastById", "active", id=self.podcast)["active"])
        self.assertEqual(4, len(self.episodes()))
        self.assertEqual(self.podcast, ADMIN.ask("subscribePodcast", "id active", feedUrl=FEED)["id"])
        eventually(settled)
