"""Two nodes that each have a part of the media: whichever a client talks to, it gets everything."""

from harness import stack
from harness.client import eventually

from .support import ADMIN, ANNA, NODE, Case, content, movie, movie_file, scanned, settled
from .test_streaming import Playlist, packets

OTHER = {"node-a": "node-b", "node-b": "node-a"}


class Nodes(Case):
    @classmethod
    def setUpClass(cls):
        scanned()

    def test_both_nodes_tell_the_same(self):
        ask = "{ movies(size: 200, sorting: NAME) { content { id name } } libraries { id name } me { id } }"
        self.assertEqual(ANNA.graphql(ask), ANNA.at("node-b").graphql(ask))
        self.assertEqual({"node-a", "node-b"}, {node["name"] for node in ANNA.at("node-b").ask("getServerInfo", "nodes { name }")["nodes"]})
        state = eventually(lambda: [n for n in ADMIN.at("node-b").ask("serverActivitySnapshot", "nodes { nodeName nodeInfo { directories { name library } } }")
                                    ["nodes"] if n["nodeName"] == "node-a" and n["nodeInfo"]])
        self.assertIn({"name": "movies", "library": "movies"}, state[0]["nodeInfo"]["directories"])

    def test_a_film_of_the_other_node(self):
        """Before and after the node that has it was asked for it itself."""
        for name, owner in (("Distant", "node-b"), ("Aurora", "node-a")):
            with self.subTest(name):
                file, away = movie_file(name), ADMIN.at(OTHER[owner])
                near = Playlist(file, "stream_video_copy.m3u8", ADMIN.at(owner)) if name == "Aurora" else None
                if near:
                    self.assertTrue(near.segment(0))
                Playlist(file, "master.m3u8", away)
                far = Playlist(file, "stream_video_copy.m3u8", away)
                order = [8, 9, 0, 1, 2]  # Halfway first, as somebody who goes on where they were.
                got = {number: packets(far.segment(number)) for number in order}
                near = near or Playlist(file, "stream_video_copy.m3u8", ADMIN.at(owner))
                self.assertEqual(near.text, far.text)
                for number in order:
                    self.assertEqual(packets(near.segment(number)), got[number], number)
                sound = Playlist(file, "stream_audio_2_192k.m3u8", away)
                self.assertTrue(packets(sound.segment(3)))

    def test_music_of_the_other_node(self):
        track = next(a for a in content("albums", "name tracks { mediaFile { id } }") if a["name"] == "Howling (2015)")["tracks"][0]
        file = track["mediaFile"][0]["id"]
        for node in ("node-a", "node-b"):
            with self.subTest(node):
                master = Playlist(file, "master.m3u8", ADMIN.at(node))
                name = next(m["URI"] for m in master.media() if m["TYPE"] == "AUDIO")
                self.assertTrue(packets(Playlist(file, name, ADMIN.at(node)).segment(0)))

    def test_subtitles_of_the_other_node(self):
        file, away = movie_file("Aurora"), ADMIN.at("node-b")
        name = next(m["URI"] for m in Playlist(file, "master.m3u8", away).media() if m["TYPE"] == "SUBTITLES")
        self.assertIn("Line 1", Playlist(file, name, away).segment(0).decode())

    def test_a_scan_reaches_both(self):
        stack.in_media("node-b", "cp", "/media/remote/Distant (2021).mkv", "/media/remote/Faraway (2022).mkv")
        ADMIN.ask("scanLibraries", libraryId=scanned()["movies"])
        found = eventually(lambda: [f for f in content("movies", "name mediaFile { directory { node { name } } mediaFileStreams { id } }")
                                    if f["name"] == "Faraway" and f["mediaFile"][0]["mediaFileStreams"]])
        self.assertEqual("node-b", found[0]["mediaFile"][0]["directory"]["node"]["name"])
        eventually(settled)

    def test_what_nodes_ask_of_each_other(self):
        file = movie_file("Aurora")
        whole = (stack.WORK / "media" / "movies" / "Aurora (2024).mkv").read_bytes()
        self.assertEqual(whole, NODE.get(f"/mediaFile/{file}/download").body)
        part = NODE.get(f"/mediaFile/{file}/download", headers={"Range": "bytes=1000-1999"})
        self.assertEqual((206, whole[1000:2000]), (part.status, part.body))
        subtitle = next(s["id"] for s in movie("Aurora")["mediaFile"][0]["mediaFileStreams"] if s["codecType"] == "EXTERNAL_SUBTITLE")
        self.assertIn(b"Line 1", NODE.get(f"/mediaFileStream/{subtitle}/download").body)
        # What a node transcoded for another one is served by that other one.
        self.assertEqual(200, NODE.at("node-b").post(f"/transcode/upload/{file}/seg_video_copy_00777.ts", b"made elsewhere").status)
        self.assertEqual(b"made elsewhere", ADMIN.at("node-b").get(f"/hls/{file}/seg_video_copy_00777.ts").body)
        self.assertIn(NODE.post(f"/transcode/upload/{file}/..%2Fescape.ts", b"x").status, (400, 404))
        answer = NODE.at("node-b").post("/cache/upload/contract-test.srt", b"1\n00:00:00,000 --> 00:00:01,000\nHi\n")
        self.assertEqual(200, answer.status, answer)
