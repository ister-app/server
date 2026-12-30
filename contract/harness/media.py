"""The media the suite is run on: small, made here, and named the way real libraries are.

A handful of short clips is encoded once and then copied under many names, so the odd names
cost nothing. What a scan makes of them is written down in golden/scan.json.
"""

import json
import pathlib
import shutil
import struct
import subprocess
import tempfile
import zipfile

FILM_SECONDS = 60


def ffmpeg(*args):
    subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-y", *map(str, args)], check=True)


def put(source, *targets):
    for target in targets:
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)


def text(target, content=""):
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(content)


def film(target, tmp):
    """A minute with a keyframe at irregular places, two languages of sound and a text subtitle."""
    subtitle = tmp / "film.srt"
    subtitle.write_text("".join(f"{n + 1}\n00:00:{n * 5:02},500 --> 00:00:{n * 5 + 3:02},000\nLine {n + 1}\n\n"
                                for n in range(FILM_SECONDS // 5)))
    ffmpeg("-f", "lavfi", "-i", f"testsrc2=size=640x360:rate=25:duration={FILM_SECONDS}",
           "-f", "lavfi", "-i", f"sine=frequency=440:sample_rate=48000:duration={FILM_SECONDS}",
           "-f", "lavfi", "-i", f"sine=frequency=880:sample_rate=48000:duration={FILM_SECONDS}", "-i", subtitle,
           "-map", "0:v", "-map", "1:a", "-map", "2:a", "-map", "3:s",
           "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "250",
           "-force_key_frames", "0,3.2,7,11.4,16,19.6,25,29,34.2,40,44,49.8,55",
           "-c:a:0", "aac", "-c:a:1", "ac3", "-c:s", "srt",
           "-metadata:s:a:0", "language=eng", "-metadata:s:a:1", "language=nld", "-metadata:s:s:0", "language=eng",
           target)


def pgs(target, cues):
    """A Blu-ray subtitle: pictures of 32 by 16 pixels, shown from and until these seconds."""
    def segment(kind, seconds, data):
        return b"PG" + struct.pack(">IIBH", int(seconds * 90000), 0, kind, len(data)) + data

    window = struct.pack(">BBHHHH", 1, 0, 100, 300, 32, 16)
    line = b"\x00\xa0\x01\x00\x00"  # 32 times colour 1, end of the line
    pixels = struct.pack(">HH", 32, 16) + line * 16
    out = b""
    for number, (begin, end) in enumerate(cues):
        screen = struct.pack(">HHBH", 640, 360, 0x10, number * 2)
        out += segment(0x16, begin, screen + b"\x80\x00\x00\x01" + struct.pack(">HBBHH", 0, 0, 0, 100, 300))
        out += segment(0x17, begin, window) + segment(0x14, begin, bytes([0, 0, 1, 235, 128, 128, 255]))
        out += segment(0x15, begin, struct.pack(">HBB", 0, 0, 0xC0) + len(pixels).to_bytes(3, "big") + pixels)
        out += segment(0x80, begin, b"")
        out += segment(0x16, end, struct.pack(">HHBH", 640, 360, 0x10, number * 2 + 1) + b"\x00\x00\x00\x00")
        out += segment(0x17, end, window) + segment(0x80, end, b"")
    target.write_bytes(out)


def loud(target, tmp):
    """What asks for more than the usual: Dolby Digital Plus in six channels, and subtitles that are pictures."""
    pgs(tmp / "loud.sup", [(2, 4), (12, 15)])
    ffmpeg("-f", "lavfi", "-i", "testsrc2=size=640x360:rate=25:duration=20",
           "-f", "lavfi", "-i", "anoisesrc=sample_rate=48000:duration=20:amplitude=0.1", "-i", tmp / "loud.sup",
           "-map", "0:v", "-map", "1:a", "-map", "2:s", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "50",
           "-c:a", "eac3", "-ac", "6", "-c:s", "copy", "-metadata:s:a:0", "language=eng", "-metadata:s:s:0", "language=nld", target)


def clip(target, seconds=2, size="160x90"):
    ffmpeg("-f", "lavfi", "-i", f"testsrc2=size={size}:rate=10:duration={seconds}",
           "-f", "lavfi", "-i", f"sine=frequency=300:duration={seconds}",
           "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "aac", target)


def song(target, seconds=4, **tags):
    target.parent.mkdir(parents=True, exist_ok=True)
    meta = [arg for name, value in tags.items() for arg in ("-metadata", f"{name}={value}")]
    ffmpeg("-f", "lavfi", "-i", f"sine=frequency=330:duration={seconds}", *meta, target)


def picture(target, colour="navy", size="200x300"):
    target.parent.mkdir(parents=True, exist_ok=True)
    ffmpeg("-f", "lavfi", "-i", f"color=size={size}:color={colour}", "-frames:v", "1", target)


def epub(target, title, author, overlays=False):
    target.parent.mkdir(parents=True, exist_ok=True)
    overlay = ' media-overlay="smil"' if overlays else ""
    extra = '<item id="smil" href="c.smil" media-type="application/smil+xml"/>' if overlays else ""
    with zipfile.ZipFile(target, "w") as book:
        book.writestr("mimetype", "application/epub+zip")
        book.writestr("META-INF/container.xml", '<?xml version="1.0"?><container version="1.0" '
                      'xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" '
                      'media-type="application/oebps-package+xml"/></rootfiles></container>')
        book.writestr("book.opf", f"""<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0"
 unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="id">urn:{title}</dc:identifier>
<dc:title>{title}</dc:title><dc:creator>{author}</dc:creator><dc:language>en</dc:language></metadata><manifest>
<item id="c" href="c.xhtml" media-type="application/xhtml+xml"{overlay}/>{extra}</manifest>
<spine><itemref idref="c"/></spine></package>""")
        book.writestr("c.xhtml", '<html xmlns="http://www.w3.org/1999/xhtml"><head><title>c</title></head>'
                      '<body><p id="p1">Once.</p></body></html>')
        if overlays:
            book.writestr("c.smil", '<smil xmlns="http://www.w3.org/ns/SMIL" version="3.0"><body><par><text src="c.xhtml#p1"/>'
                          "</par></body></smil>")


def comic(target, pages, page):
    target.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(target, "w") as book:
        for number in range(1, pages + 1):
            book.write(page, f"{number:03}.jpg")


def param_sfo(target, **entries):
    """The PS3's description of a game: a table of keys and strings."""
    names, values, index = b"", b"", b""
    for name, value in sorted(entries.items()):
        data = value.encode() + b"\0"
        index += struct.pack("<HHIII", len(names), 0x0204, len(data), len(data), len(values))
        names += name.encode() + b"\0"
        values += data
    keys_at = 20 + len(index)
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(struct.pack("<4sIIII", b"\0PSF", 0x101, keys_at, keys_at + len(names), len(entries))
                       + index + names + values)


def make(media, feed):
    """Fills the directories `media` (what the servers mount) and `feed` (what the stub serves)."""
    media, feed = pathlib.Path(media), pathlib.Path(feed)
    feed.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as made:
        tmp = pathlib.Path(made)
        long, short, tune, page = tmp / "film.mkv", tmp / "clip.mkv", tmp / "tune.mp3", tmp / "page.jpg"
        film(long, tmp)
        clip(short)
        song(tune)
        picture(page)

        movies = media / "movies"
        put(long, movies / "Aurora (2024).mkv")
        loud(movies / "Loud (2023).mkv", tmp)
        # Where somebody was is only kept after a minute, and until a minute before the end.
        clip(movies / "Patience (2020).mkv", seconds=200)
        put(short, movies / "Half (Light) (1999)" / "Half (Light) (1999).mkv", movies / "2001 A Space (1968).mp4",
            movies / "Aliën één (1986)-REMUX.mkv", movies / "No Year.mkv", movies / ".hidden (2000)" / "Hidden (2000).mkv")
        text(movies / "Notes (2020).txt", "not a film")

        put(long, media / "secret" / "Vault (2019).mkv")
        put(long, media / "remote" / "Distant (2021).mkv")

        shows = media / "shows"
        harbour = shows / "Harbour (2015)"
        put(short, harbour / "Season 01" / "s01e01.mkv", harbour / "Season 01" / "s01e02.mkv",
            harbour / "Season 01" / "s01e03-e04.mkv", harbour / "Season 02" / "Harbour S02E01 720p.mkv",
            harbour / "Season 00" / "s00e01.mkv", harbour / "Season 01" / "s01e06-1080p.mkv",
            harbour / "Season 01" / "bonus.mkv")
        text(harbour / "Season 01" / "s01e01.nl.srt", "1\n00:00:00,100 --> 00:00:01,000\nHallo\n")
        put(page, harbour / "cover.jpg", harbour / "background.jpg")
        put(short, shows / "Harbour (2020)" / "Season 1" / "S1E1.mkv", shows / "Yearless" / "Season 01" / "s01e01.mkv")

        music = media / "music"
        howling = music / "Wolves (2001)" / "Wolves - Howling (2015) [FLAC]"
        song(howling / "01 - Moon.mp3", title="Moon", artist="Wolves", album="Howling", track=1)
        song(howling / "02. Den.mp3", title="Den", artist="Wolves feat. Otter", album="Howling", track=2)
        song(howling / "2-01 - Again.mp3", title="Again", artist="Wolves", album="Howling", track=1, disc=2)
        put(page, howling / "cover.jpg", music / "Wolves (2001)" / "artist.jpg")
        song(music / "R.E.M." / "Green" / "Wolves - 07 - Stand.mp3", title="Stand", artist="R.E.M.")
        song(music / "Loose Single (2020)" / "01 Loose.mp3", title="Loose", artist="Nobody", album_artist="Nobody")

        books = media / "books"
        epub(books / "J.K. Heron (1965)" / "Night Flight (2015).epub", "Night Flight", "J.K. Heron")
        epub(books / "J.K. Heron (1965)" / "Night Flight (karaoke).epub", "Night Flight", "J.K. Heron", overlays=True)
        for number, name in enumerate(("Dusk", "Dawn")):
            song(books / "J.K. Heron (1965)" / "Night Flight (2015)" / f"{number:03}_{name}.mp3", title=name)
        epub(books / "Mole" / "Below.epub", "Below", "Mole", overlays=True)

        comics = media / "comics"
        comic(comics / "Dr. Heron (1998)" / "Volume 1.cbz", 3, page)
        comic(comics / "Dr. Heron (1998)" / "Vol 2 - The Marsh.cbz", 2, page)
        comic(comics / "Dr. Heron (1998)" / "drheron_vol3-1.cbz", 2, page)
        comic(comics / "Lynx" / "Issue 8.cbz", 2, page)
        comic(comics / "Lynx" / "something#12.cbz", 2, page)
        put(page, comics / "Lynx" / "cover.jpg")

        games = media / "games"
        text(games / "n64" / "Star Road (1996)" / "Star Road.z64", "rom")
        put(page, games / "n64" / "Star Road (1996)" / "cover.jpg")
        text(games / "psx" / "Two Discs" / "Two Discs.cue", 'FILE "Two Discs.bin" BINARY\n')
        text(games / "psx" / "Two Discs" / "Two Discs.bin", "bin")
        with zipfile.ZipFile(_parent(games / "pc" / "Portable (2010)" / "Portable.zip"), "w") as portable:
            portable.writestr("game.exe", "exe")
        text(games / "linux" / "Penguin (2003)" / "setup_penguin.sh", "#!/bin/sh\n")
        param_sfo(games / "ps3" / "Folder Game (2009)" / "PS3_GAME" / "PARAM.SFO",
                  TITLE="Folder Game Deluxe", TITLE_ID="BLUS12345")
        text(games / "ps3" / "Folder Game (2009)" / "PS3_GAME" / "USRDIR" / "EBOOT.BIN", "boot")
        steam = games / "steam" / "Valve Thing (2015)"
        text(steam / "appmanifest_12345.acf", '"AppState"\n{\n "appid" "12345"\n "name" "Valve Thing"\n '
             '"installdir" "ValveThing"\n "buildid" "7"\n}\n')
        text(steam / "ValveThing" / "game.bin", "steam game")
        text(games / "unknown" / "Nothing" / "nothing.rom", "x")

        photos = media / "photos"
        for number, (name, colour) in enumerate((("anna/2024/IMG_20240501_120000.jpg", "red"),
                                                 ("anna/2024/IMG_20240502_120000.jpg", "orange"),
                                                 ("bob/PXL_20230101_101010.jpg", "green"),
                                                 ("family/20220303_101010.jpg", "blue"))):
            picture(photos / name, colour, size=f"{400 + number}x300")
        ffmpeg("-i", short, "-c", "copy", photos / "anna" / "VID_20240503_120000.mp4")
        # What an iPhone makes of a live photo: the picture, and the seconds around it under the same name.
        ffmpeg("-i", short, "-c", "copy", photos / "family" / "20220303_101010.mov")
        text(photos / "anna" / "notes.txt", "not a photo")

        put(page, feed / "cover.jpg")
        for number in range(1, 5):
            song(feed / f"episode_{number}.mp3", seconds=5)
    (feed / "made.json").write_text(json.dumps({"by": "contract/harness/media.py"}))


def _parent(path):
    path.parent.mkdir(parents=True, exist_ok=True)
    return path
