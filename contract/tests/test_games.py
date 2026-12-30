"""Games: the files a player fetches, its saves and what it achieved."""

import hashlib
import io
import zipfile

from harness import stack

from .support import ADMIN, ANNA, BOB, UNKNOWN, Case, content, scanned


def save(state):
    held = io.BytesIO()
    with zipfile.ZipFile(held, "w") as archive:
        archive.writestr("save.dat", state)
    return held.getvalue()


class Games(Case):
    @classmethod
    def setUpClass(cls):
        scanned()
        cls.games = {game["name"]: game["id"] for game in content("games", "id name")}

    def test_the_files(self):
        def files(name):
            answer = ANNA.get(f"/game/{self.games[name]}/manifest")
            self.assertEqual(200, answer.status, answer)
            return {file["path"]: file["entry"] for file in answer.json()["files"]}
        self.assertEqual({"Star Road.z64": True}, files("Star Road"))
        self.assertEqual({"Two Discs.cue": True, "Two Discs.bin": False}, files("Two Discs"))
        self.assertEqual({"PS3_GAME/PARAM.SFO": False, "PS3_GAME/USRDIR/EBOOT.BIN": True}, files("Folder Game"))
        self.assertEqual({"ValveThing/game.bin", "appmanifest_12345.acf"}, set(files("Valve Thing")))
        game = self.games["Valve Thing"]
        whole = ANNA.get(f"/game/{game}/file/ValveThing/game.bin")
        self.assertEqual(b"steam game", whole.body)
        part = ANNA.get(f"/game/{game}/file/ValveThing/game.bin", headers={"Range": "bytes=6-"})
        self.assertEqual((206, b"game", "bytes 6-9/10"), (part.status, part.body, part.headers["Content-Range"]))
        self.assertEqual(304, ANNA.get(f"/game/{game}/file/ValveThing/game.bin", headers={"If-None-Match": whole.headers["ETag"]}).status)
        for wrong in ("absent", "..%2F..%2Fn64%2FStar%20Road%20(1996)%2FStar%20Road.z64", "%2Fetc%2Fpasswd"):
            self.assertIn(ANNA.get(f"/game/{game}/file/{wrong}").status, (400, 404), wrong)
        self.assertEqual(404, ANNA.get(f"/game/{UNKNOWN}/manifest").status)

    def test_what_is_known_of_a_game(self):
        platforms = {p["platform"]: p for p in ANNA.ask("gamePlatforms", "platform folderNames entryExtensions launcher { kind }")}
        self.assertIn("n64", platforms["N64"]["folderNames"])
        self.assertEqual("RPCS3", platforms["PS3"]["launcher"]["kind"])
        portable = self.games["Portable"]
        found = ANNA.ask("gameById", "savePaths { path } savePathSource", id=portable)
        self.assertEqual(["<winAppData>/Portable/saves"], [entry["path"] for entry in found["savePaths"]])
        changed = ADMIN.ask("updateGameSavePaths", "savePaths { path }", gameId=portable, savePaths=["<home>/mine"])
        self.assertEqual(["<home>/mine"], [entry["path"] for entry in changed["savePaths"]])
        back = ADMIN.ask("updateGameSavePaths", "savePaths { path }", gameId=portable, savePaths=[])
        self.assertEqual(found["savePaths"], back["savePaths"])

    def test_saves(self):
        base = f"/game/{self.games['Star Road']}/saves"
        for old in ANNA.get(base).json():
            ANNA.post(f"{base}/{old['version']}/delete")

        def put(state, query, user=ANNA, **headers):
            return user.post(f"{base}?{query}", save(state), kind="application/zip", headers=headers)

        first = put("one", "device=attic&force=true")
        self.assertEqual((201, "attic"), (first.status, first.json()["deviceName"]))
        version = first.json()["version"]
        self.assertEqual(hashlib.sha256(ANNA.get(f"{base}/{version}").body).hexdigest(), first.json()["sha256"])
        second = put("two", f"baseVersion={version}")
        self.assertEqual((201, version + 1), (second.status, second.json()["version"]))
        # Another computer that did not know of the second one: nothing is overwritten.
        late = put("other", f"baseVersion={version}")
        self.assertEqual((409, version + 1), (late.status, late.json()["latestVersion"]))
        damaged = put("three", f"baseVersion={version + 1}", **{"X-Content-SHA256": "0" * 64})
        self.assertEqual(400, damaged.status)
        self.assertEqual([version + 1, version], [entry["version"] for entry in ANNA.get(base).json()])
        restored = ANNA.post(f"{base}/{version}/restore").json()
        self.assertEqual((version + 2, first.json()["sha256"]), (restored["version"], restored["sha256"]))
        self.assertEqual("one", zipfile.ZipFile(io.BytesIO(ANNA.get(f"{base}/{version + 2}").body)).read("save.dat").decode())
        again = ANNA.ask("restoreGameSave", "version", gameId=self.games["Star Road"], version=version + 1)["version"]
        self.assertTrue(ANNA.ask("deleteGameSave", gameId=self.games["Star Road"], version=again))
        self.assertEqual(204, ANNA.post(f"{base}/{version}/delete").status)
        self.assertEqual(404, ANNA.get(f"{base}/{version}").status)
        self.assertEqual([], BOB.get(base).json())
        self.assertEqual(404, BOB.get(f"{base}/{version + 2}").status)

    def test_achievements_and_time(self):
        game = self.games["Valve Thing"]
        report = {"source": "STEAM", "deviceName": "attic", "complete": True, "achievements": [
            {"externalId": "WIN", "name": "Won", "description": "Win once", "unlockedAt": "2026-01-02T03:04:05Z"},
            {"externalId": "ALL", "name": "Everything", "hidden": True}]}
        answer = ANNA.post(f"/game/{game}/achievements", report)
        self.assertEqual((200, {"total": 2, "unlocked": 1}), (answer.status, answer.json()))
        picture = (stack.WORK / "feed" / "cover.jpg").read_bytes()
        self.assertEqual(204, ANNA.post(f"/game/{game}/achievements/STEAM/WIN/icon", picture, kind="image/png").status)
        self.assertEqual(404, ANNA.post(f"/game/{game}/achievements/STEAM/NONE/icon", picture, kind="image/png").status)
        fields = "total unlocked list { name icon { id } unlockedAt }"
        mine = ANNA.ask("gameById", f"achievements {{ {fields} }}", id=game)["achievements"]
        self.assertEqual((2, 1), (mine["total"], mine["unlocked"]))
        self.assertTrue(next(a for a in mine["list"] if a["name"] == "Won")["icon"])
        self.assertEqual(0, BOB.ask("gameById", "achievements { unlocked }", id=game)["achievements"]["unlocked"])
        self.assertEqual(["Won"], [a["name"] for a in ANNA.ask("recentAchievements", "name")])
        before = ANNA.ask("gameById", "playTimeMs", id=game)["playTimeMs"]
        ANNA.ask("recordGamePlayed", "id", gameId=game, durationMs=90_000)
        self.assertEqual(before + 90_000, ANNA.ask("gameById", "playTimeMs", id=game)["playTimeMs"])
        self.assertEqual("Valve Thing", ANNA.ask("recentlyWatched", "game { name }")[0]["game"]["name"])
