"""What comes out of /hls: not only that a segment is there, but that a player can go on after it.

Everything is judged with ffprobe: the packets of a segment, one after the other over the whole
file, also when a player came in halfway. Aurora, Vault and Distant are the same film, so each of
them can be asked for in another order and has to give the same.
"""

import json
import re
import subprocess
import tempfile
import time

from harness.client import eventually

from .support import ADMIN, ANNA, NOBODY, Case, movie, movie_file, scanned, settled

KEYFRAMES = [0, 3.2, 7, 11.4, 16, 19.6, 25, 29, 34.2, 40, 44, 49.8, 55]


def probe(data, *arguments):
    with tempfile.NamedTemporaryFile() as file:
        file.write(data)
        file.flush()
        done = subprocess.run(["ffprobe", "-v", "error", "-of", "json", *arguments, file.name], capture_output=True, text=True)
    return json.loads(done.stdout or "{}")


def packets(data):
    """(presentation time, length, whether one can start there) of every packet."""
    found = probe(data, "-show_entries", "packet=pts_time,dts_time,duration_time,flags")["packets"]
    return [(float(p["pts_time"]), float(p.get("duration_time") or 0), "K" in p["flags"]) for p in found]


def streams(data):
    return probe(data, "-show_entries", "stream=codec_name,codec_type,width,height,channels,sample_rate")["streams"]


class Playlist:
    def __init__(self, file, name, user=ADMIN, query=""):
        self.base, self.user = f"/hls/{file}/", user
        answer = user.get(self.base + name + query)
        assert answer.status == 200, answer
        self.text = answer.text
        self.uris = [line for line in self.text.split("\n") if line and not line.startswith("#")]
        self.lengths = [float(length) for length in re.findall(r"#EXTINF:([\d.]+)", self.text)]
        self.starts = [sum(self.lengths[:number]) for number in range(len(self.lengths))]
        first = re.search(r'#EXT-X-MAP:URI="([^"]+)"', self.text)
        self.init = self.fetch(first.group(1)) if first else b""

    def fetch(self, uri):
        answer = self.user.get(self.base + uri)
        assert answer.status == 200, (uri, answer)
        return answer.body

    def segment(self, number):
        return self.fetch(self.uris[number])

    def media(self, *names):
        """The lines #EXT-X-MEDIA, as dictionaries."""
        return [dict((name, value.strip('"')) for name, value in re.findall(r'([A-Z-]+)=("[^"]*"|[^,]*)', line))
                for line in self.text.split("\n") if line.startswith("#EXT-X-MEDIA:")]

    def variants(self):
        lines = self.text.split("\n")
        return {lines[at + 1]: line for at, line in enumerate(lines) if line.startswith("#EXT-X-STREAM-INF")}


class Streaming(Case):
    @classmethod
    def setUpClass(cls):
        scanned()
        eventually(settled)  # While a file is analysed again its streams get other ids.
        cls.aurora, cls.vault, cls.loud = movie_file("Aurora"), movie_file("Vault"), movie_file("Loud")

    def connects(self, playlist, seconds, codec, order=None, frame=0.04):
        """Every segment begins where the one before it ended, and where its playlist says. Gives the packets."""
        self.assertAlmostEqual(seconds, sum(playlist.lengths), delta=0.3)
        self.assertIn("#EXT-X-ENDLIST", playlist.text)
        fetched = {number: playlist.segment(number) for number in order or range(len(playlist.uris))}
        first, known = None, {}
        for number in sorted(fetched):
            data = playlist.init + fetched[number]
            self.assertEqual([codec], [stream["codec_name"] for stream in streams(data)], playlist.uris[number])
            known[number] = sorted(packets(data))
            begin = known[number][0][0] - playlist.starts[number]
            first = begin if first is None else first
            with self.subTest(playlist.uris[number]):
                self.assertAlmostEqual(first, begin, delta=2 * frame + 0.002, msg="begins elsewhere than the playlist says")
                if number - 1 in known:
                    before = known[number - 1][-1]
                    self.assertAlmostEqual(before[0] + frame, known[number][0][0], delta=frame / 2 + 0.002, msg="a gap or an overlap")
        return known

    def test_the_master_playlist(self):
        master = Playlist(self.aurora, "master.m3u8")
        self.assertEqual(["stream_video_copy.m3u8", "stream_video_720p.m3u8", "stream_video_480p.m3u8"], master.uris)
        self.assertIn('RESOLUTION=640x360', master.variants()["stream_video_copy.m3u8"])
        self.assertIn('CODECS="avc1.', master.variants()["stream_video_copy.m3u8"])
        sound = [(m["GROUP-ID"], m["LANGUAGE"], m["DEFAULT"]) for m in master.media() if m["TYPE"] == "AUDIO"]
        self.assertEqual([("audio-copy", "eng", "YES"), ("audio-copy", "nld", "NO"), ("audio-192k", "eng", "NO"), ("audio-192k", "nld", "NO")], sound)
        self.assertEqual(["eng"], [m["LANGUAGE"] for m in master.media() if m["TYPE"] == "SUBTITLES"])
        self.assertEqual(["stream_video_copy.m3u8"], Playlist(self.aurora, "master.m3u8", query="?transcode=false").uris)
        self.assertEqual(["stream_video_720p.m3u8", "stream_video_480p.m3u8"], Playlist(self.aurora, "master.m3u8", query="?direct=false").uris)

    def test_the_master_playlist_for_a_television(self):
        dutch = next(s["id"] for s in movie("Aurora")["mediaFile"][0]["mediaFileStreams"] if s["codecName"] == "ac3")
        other = Playlist(self.aurora, "master.m3u8", query=f"?defaultAudio={dutch}")
        self.assertEqual({"nld"}, {m["LANGUAGE"] for m in other.media() if m["TYPE"] == "AUDIO" and m["DEFAULT"] == "YES"})
        self.assertIn("ac-3", other.variants()["stream_video_copy.m3u8"])
        dolby = Playlist(self.loud, "master.m3u8", query="?convertAudio=true&convertAudioTo=ac3&transcode=false")
        self.assertEqual({"audio-ac3"}, {m["GROUP-ID"] for m in dolby.media() if m["TYPE"] == "AUDIO"})
        name = next(m["URI"] for m in dolby.media() if m["TYPE"] == "AUDIO")
        sound = streams(Playlist(self.loud, name).segment(0))[0]
        self.assertEqual(("ac3", 6), (sound["codec_name"], sound["channels"]))

    def test_the_video_as_it_is(self):
        playlist = Playlist(self.aurora, "stream_video_copy.m3u8")
        # Cut where the film can be cut, however irregular that is.
        for start in playlist.starts:
            self.assertTrue([frame for frame in KEYFRAMES if abs(frame - start) < 0.05], start)
        known = self.connects(playlist, 60, "h264")
        self.assertEqual(60 * 25, sum(map(len, known.values())))
        self.assertTrue(all(found[0][2] for found in known.values()), "a segment a player cannot start at")

    def test_coming_in_halfway(self):
        """The same film, asked for from two thirds, then further back, then from the beginning."""
        whole, sought = Playlist(self.aurora, "stream_video_copy.m3u8"), Playlist(self.vault, "stream_video_copy.m3u8")
        self.assertEqual(whole.lengths, sought.lengths)
        last = len(sought.uris)
        order = [*range(last * 2 // 3, last), *range(last // 3, last * 2 // 3), *range(last // 3)]
        began = time.monotonic()
        sought.segment(order[0])
        self.assertLess(time.monotonic() - began, 15)
        self.assertEqual(self.connects(whole, 60, "h264"), self.connects(sought, 60, "h264", order))

    def test_the_video_encoded_again(self):
        whole, sought = Playlist(self.aurora, "stream_video_480p.m3u8"), Playlist(self.vault, "stream_video_480p.m3u8")
        half = len(sought.uris) // 2
        one = self.connects(whole, 60, "h264")
        two = self.connects(sought, 60, "h264", [*range(half, len(sought.uris)), *range(half)])
        self.assertEqual([[p[0] for p in found] for found in one.values()], [[p[0] for p in found] for found in two.values()])
        self.assertEqual(480, streams(whole.segment(0))[0]["height"])

    def test_the_sound(self):
        for name, codec, frame in (("1_copy", "aac", 1024 / 48000), ("2_copy", "ac3", 0.032), ("2_192k", "aac", 1024 / 48000)):
            with self.subTest(name):
                whole, sought = (Playlist(file, f"stream_audio_{name}.m3u8") for file in (self.aurora, self.vault))
                half = len(sought.uris) // 2
                one = self.connects(whole, 60, codec, frame=frame)
                two = self.connects(sought, 60, codec, [*range(half, len(sought.uris)), *range(half)], frame=frame)
                self.assertEqual([len(found) for found in one.values()], [len(found) for found in two.values()])

    def test_sound_and_picture_begin_together(self):
        for video, sound in (("copy", "1_copy"), ("480p", "1_192k")):
            with self.subTest(video):
                begin = [packets(Playlist(self.aurora, name).segment(0)) for name in (f"stream_video_{video}.m3u8", f"stream_audio_{sound}.m3u8")]
                self.assertAlmostEqual(min(begin[0])[0], min(begin[1])[0], delta=0.05)

    def test_fragmented_mp4(self):
        master = Playlist(self.loud, "master.m3u8", query="?transcode=false&fmp4=true&fmp4Audio=true")
        self.assertEqual(["stream_video_fmp4.m3u8"], master.uris)
        self.assertIn("ec-3", master.variants()["stream_video_fmp4.m3u8"])
        self.connects(Playlist(self.loud, "stream_video_fmp4.m3u8"), 20, "h264")
        sound = Playlist(self.loud, next(m["URI"] for m in master.media() if m["TYPE"] == "AUDIO"))
        self.connects(sound, 20, "eac3", frame=0.032)
        self.assertEqual(6, streams(sound.init + sound.segment(0))[0]["channels"])

    def test_subtitles_as_text(self):
        name = next(m["URI"] for m in Playlist(self.aurora, "master.m3u8").media() if m["TYPE"] == "SUBTITLES")
        playlist = Playlist(self.aurora, name)
        self.assertTrue(playlist.uris[0].endswith(".vtt"))
        spoken = "\n".join(playlist.segment(number).decode() for number in range(len(playlist.uris)))
        self.assertTrue(spoken.startswith("WEBVTT"))
        self.assertEqual({f"Line {number}" for number in range(1, 13)}, set(re.findall(r"Line \d+", spoken)))
        # A transport stream does not begin at zero, and the text has to begin as late as the picture does.
        offset = min(packets(Playlist(self.aurora, "stream_video_copy.m3u8").segment(0)))[0]
        minutes, seconds = re.search(r"00:(\d\d):([\d.]+) --> [^\n]+\nLine 2\n", spoken).groups()
        self.assertAlmostEqual(5.5 + offset, int(minutes) * 60 + float(seconds), delta=0.1)
        srt = Playlist(self.aurora, name.replace("_webvtt", "_srt"))
        self.assertIn(f"00:{minutes}:{seconds.replace('.', ',')} --> ", srt.segment(0).decode())

    def test_subtitles_as_pictures(self):
        stream = next(s["id"] for s in movie("Loud")["mediaFile"][0]["mediaFileStreams"] if "pgs" in s["codecName"])
        index = ADMIN.get(f"/hls/{self.loud}/bsub_{stream}.json")
        self.assertEqual(200, index.status, index)
        self.assertEqual(2, len(index.json()["cues"]), index)
        sheet = re.search(r"bsub_[^\"]+\.png", index.text).group(0)
        picture = ADMIN.get(f"/hls/{self.loud}/{sheet}")
        self.assertEqual(("image/png", b"\x89PNG"), (picture.headers["Content-Type"], picture.body[:4]))

    def test_subtitles_drawn_into_the_picture(self):
        stream = next(s["id"] for s in movie("Loud")["mediaFile"][0]["mediaFileStreams"] if "pgs" in s["codecName"])
        able = ADMIN.ask("getServerInfo", "burnInBitmapSubtitles")["burnInBitmapSubtitles"]
        answer = ADMIN.get(f"/hls/{self.loud}/master.m3u8?burnSubtitle={stream}")
        self.assertEqual(200 if able else 409, answer.status)
        if able:
            self.connects(Playlist(self.loud, f"stream_video_480p-burn-{stream}.m3u8"), 20, "h264")
        self.assertEqual(400, ADMIN.get(f"/hls/{self.loud}/master.m3u8?burnSubtitle={self.loud}").status)

    def test_how_a_segment_is_served(self):
        playlist = Playlist(self.aurora, "stream_video_copy.m3u8")
        whole = ADMIN.get(playlist.base + playlist.uris[0])
        self.assertEqual("video/mp2t", whole.headers["Content-Type"].lower())
        # Without this a player that lost its connection starts the segment again from the beginning.
        self.assertEqual("bytes", whole.headers["Accept-Ranges"])
        part = ADMIN.get(playlist.base + playlist.uris[0], headers={"Range": "bytes=100-199"})
        self.assertEqual((206, whole.body[100:200]), (part.status, part.body))
        self.assertEqual(404, ADMIN.get(playlist.base + "seg_video_copy_00999.ts").status)

    def test_a_token_goes_along(self):
        token = ANNA.ask("createStreamToken", "token")["token"]
        master = Playlist(self.aurora, "master.m3u8", NOBODY, f"?token={token}")
        self.assertTrue(all(uri.endswith(f"?token={token}") for uri in [*master.uris, *(m["URI"] for m in master.media())]))
        playlist = Playlist(self.aurora, master.uris[0], NOBODY)
        self.assertTrue(playlist.segment(0))
        self.assertEqual(401, NOBODY.get(playlist.base + playlist.uris[0].split("?")[0]).status)
        self.assertNotIn("token", Playlist(self.aurora, "master.m3u8").text, "the token of one is kept for all")

    def test_what_an_admin_sees_of_it(self):
        Playlist(self.aurora, "stream_video_copy.m3u8").segment(0)
        state = eventually(lambda: ADMIN.ask("transcodeState", "nodeName masterPlaylist renditions { rendition seekable segmentsAdvertised segmentsPresent }",
                                             mediaFileId=self.aurora))
        self.assertEqual(("node-a", True), (state["nodeName"], state["masterPlaylist"]))
        copy = next(r for r in state["renditions"] if "copy" in r["rendition"] and "video" in r["rendition"])
        self.assertTrue(copy["seekable"])
        self.assertGreater(copy["segmentsPresent"], 0)
