"""Books, audiobooks and comics: the files as a reader fetches them, and where somebody was."""

import io
import zipfile

from .support import ANNA, BOB, UNKNOWN, Case, content, scanned

PROGRESS = "progress { mode progress finished positionInMilliseconds } watchStatus { readingLocation readingProgress watched }"


class Reading(Case):
    @classmethod
    def setUpClass(cls):
        cls.libraries = scanned()
        books = {b["name"]: b for b in content("books", "id name epubFiles { id mediaOverlays } chapters { id number }")}
        cls.flight = books["Night Flight"]
        cls.epub = next(f["id"] for f in cls.flight["epubFiles"] if not f["mediaOverlays"])
        cls.series = next(s for s in content("series", "id name books { id seriesIndex epubFiles { id } }", libraryId=cls.libraries["comics"])
                          if s["name"] == "Dr. Heron")

    def test_an_epub_is_read_by_its_parts(self):
        page = ANNA.get(f"/epub/{self.epub}/resource/c.xhtml")
        self.assertEqual((200, True), (page.status, b"Once." in page.body))
        self.assertIn("xhtml", page.headers["Content-Type"])
        self.assertEqual(200, ANNA.get(f"/epub/{self.epub}/resource/META-INF/container.xml").status)
        again = ANNA.get(f"/epub/{self.epub}/resource/c.xhtml", headers={"If-None-Match": page.headers["ETag"]})
        self.assertEqual(304, again.status)
        part = ANNA.get(f"/epub/{self.epub}/resource/c.xhtml", headers={"Range": "bytes=5-9"})
        self.assertEqual((206, page.body[5:10]), (part.status, part.body))
        for wrong in ("absent.xhtml", "..%2F..%2F..%2Fetc%2Fpasswd", "../../../etc/passwd"):
            self.assertIn(ANNA.get(f"/epub/{self.epub}/resource/{wrong}").status, (400, 404), wrong)

    def test_a_comic_by_the_page(self):
        volume = next(b for b in self.series["books"] if b["seriesIndex"] == 1)["epubFiles"][0]["id"]
        manifest = ANNA.get(f"/comic/{volume}/manifest").json()
        self.assertEqual((3, "CBZ", 3), (manifest["pageCount"], manifest["format"], len(manifest["pages"])))
        page = ANNA.get(f"/comic/{volume}/page/{manifest['pages'][0]['index']}")
        self.assertEqual(("image/jpeg", b"\xff\xd8"), (page.headers["Content-Type"], page.body[:2]))
        self.assertIn(ANNA.get(f"/comic/{volume}/page/99").status, (400, 404))
        whole = ANNA.get(f"/comic/{volume}/file")
        self.assertEqual(3, len(zipfile.ZipFile(io.BytesIO(whole.body)).namelist()))

    def test_where_a_reader_was(self):
        book = self.flight["id"]
        ANNA.ask("updateReadingProgress", "readingProgress", bookId=book, location="epubcfi(/6/2!/4/2)", progress=0.3)
        self.assertEqual(("epubcfi(/6/2!/4/2)", 0.3, False), tuple(ANNA.get(f"/reading-progress?bookId={book}").json()[name]
                                                                 for name in ("location", "progress", "finished")))
        self.assertIsNone(BOB.get(f"/reading-progress?bookId={book}").json()["location"])
        self.assertIn(book, [(entry["book"] or {}).get("id") for entry in ANNA.ask("recentlyWatched", "book { id }")])
        # From the reader, with the moment in the audiobook that belongs to it.
        first, second = (chapter["id"] for chapter in sorted(self.flight["chapters"], key=lambda c: c["number"]))
        answer = ANNA.post("/reading-progress", {"bookId": book, "location": "epubcfi(/6/2!/4/4)", "progress": 0.6, "chapterId": second,
                                                 "positionInMilliseconds": 1500, "readingLocationMediaFileId": self.epub})
        self.assertEqual(200, answer.status, answer)
        whole = ANNA.get(f"/book-progress?bookId={book}").json()
        self.assertEqual(("epubcfi(/6/2!/4/4)", self.epub), (whole["reading"]["location"], whole["reading"]["mediaFileId"]))
        self.assertEqual([(first, True, 0), (second, False, 1500)],
                         [(c["id"], c["watched"], c["progressInMilliseconds"]) for c in whole["chapters"]])
        self.assertEqual(second, ANNA.ask("bookById", "resumeChapter { id }", id=book)["resumeChapter"]["id"])
        self.assertEqual("Dawn", ANNA.ask("chapterById", "metadata { title } book { name }", id=second)["metadata"][0]["title"])
        # The last pages of a book are not read by anybody.
        ANNA.ask("updateReadingProgress", "id", bookId=book, location="epubcfi(/6/2!/4/8)", progress=0.98)
        self.assertTrue(ANNA.get(f"/reading-progress?bookId={book}").json()["finished"])
        self.assertEqual(404, ANNA.get(f"/reading-progress?bookId={UNKNOWN}").status)

    def test_the_direction_of_a_series(self):
        one = self.series["id"]
        self.assertTrue(ANNA.ask("setSeriesReadingDirection", seriesId=one, direction="RTL"))
        self.assertEqual({"readingDirection": "RTL", "userReadingDirection": "RTL"},
                         ANNA.ask("seriesById", "readingDirection userReadingDirection", id=one))
        self.assertIsNone(BOB.ask("seriesById", "userReadingDirection", id=one)["userReadingDirection"])
        self.assertTrue(ANNA.ask("setSeriesReadingDirection", seriesId=one, direction=None))
        self.assertEqual("LTR", ANNA.ask("seriesById", "readingDirection", id=one)["readingDirection"])
