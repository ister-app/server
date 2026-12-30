"""Photos belong to somebody. The administrator looks after the server, not into the albums."""

import hashlib
import json
import uuid

from harness import stack
from harness.client import GraphQlError, eventually

from .support import ADMIN, ANNA, BOB, NOBODY, Case, scanned, settled


def names(user, **filters):
    found = []
    for bucket in user.ask("photoTimelineBuckets", "month count", filter=filters or None):
        found += user.ask("photoTimeline", "fileName", month=bucket["month"], filter=filters or None)
    return {photo["fileName"] for photo in found}


ANNAS = {"IMG_20240501_120000.jpg", "IMG_20240502_120000.jpg", "VID_20240503_120000.mp4"}
BOBS, FAMILY = "PXL_20230101_101010.jpg", "20220303_101010.jpg"


class Photos(Case):
    @classmethod
    def setUpClass(cls):
        scanned()
        cls.roots = {root["name"]: root["id"] for root in ADMIN.ask("photoRoots", "id name")}
        cls.ids = {user["name"]: user["id"] for user in ADMIN.ask("users", "id name")}
        for name in ("anna", "bob"):
            ADMIN.ask("setPhotoRootOwner", "owner { name }", rootId=cls.roots[name], userId=cls.ids[name], visibleToAll=False)
        ADMIN.ask("setPhotoRootOwner", "visibleToAll", rootId=cls.roots["family"], visibleToAll=True)
        cls.photos = {p["fileName"]: p for user in (ANNA, BOB) for p in user.ask("recentPhotos", "id fileName mediaFileId", filter={"scope": "ALL"})}

    def reachable(self, user, name):
        """Every way to one photo; they all have to agree."""
        photo = self.photos[name]
        ways = {path: user.get(f"/photo/{photo['id']}/{path}").status == 200 for path in ("thumb", "original")}
        ways["graphql"] = user.ask("photo", "id", id=photo["id"]) is not None
        ways["timeline"] = name in names(user, scope="ALL")
        ways["recent"] = name in [p["fileName"] for p in user.ask("recentPhotos", "fileName", filter={"scope": "ALL"})]
        if photo["mediaFileId"]:
            ways["stream"] = user.get(f"/hls/{photo['mediaFileId']}/master.m3u8").status == 200
        self.assertEqual(1, len(set(ways.values())), (user.name, name, ways))
        return ways["graphql"]

    def test_who_sees_what(self):
        wanted = {"anna": ANNAS | {FAMILY}, "bob": {BOBS, FAMILY}, "root": {FAMILY}}
        for user in (ANNA, BOB, ADMIN):
            for name in ANNAS | {BOBS, FAMILY}:
                with self.subTest(user.name, photo=name):
                    self.assertEqual(name in wanted[user.name], self.reachable(user, name))

    def test_what_is_told_of_a_photo_somebody_may_not_see(self):
        """Not through an album, a folder, a place or a count either."""
        said = json.dumps([BOB.ask("photoFolders", "path count cover { fileName }", scope="SHARED"),
                           BOB.ask("photoFolders", "path count", scope="MINE"), BOB.ask("photoTimelineBuckets", "month count", filter={"scope": "ALL"}),
                           BOB.ask("photoMapClusters", "count", zoom=3), BOB.ask("photoPlaces", "count"), BOB.ask("photoAlbums", "name")])
        self.assertNotIn("anna", said)
        self.assertNotIn("2024-05", said)
        one = self.photos["IMG_20240501_120000.jpg"]["id"]
        for call in (lambda: BOB.ask("trashPhotos", ids=[one]), lambda: BOB.ask("setPhotoFavorite", ids=[one], favorite=True) or None):
            self.hidden(call)
        self.assertTrue(self.reachable(ANNA, "IMG_20240501_120000.jpg"))

    def test_what_is_known_of_a_photo(self):
        name = "IMG_20240501_120000.jpg"
        photo = ANNA.ask("photo", "kind takenAt width height folder hasPreview canDelete nodeUrl", id=self.photos[name]["id"])
        self.assertEqual(("IMAGE", 400, 300, True), (photo["kind"], photo["width"], photo["height"], photo["hasPreview"]))
        self.assertTrue(photo["takenAt"].startswith("2024-05-01"), photo)
        self.assertEqual("VIDEO", ANNA.ask("photo", "kind", id=self.photos["VID_20240503_120000.mp4"]["id"])["kind"])
        self.assertTrue(ANNA.ask("photoConfig", "available trashRetentionDays")["available"])
        self.assertEqual({"IMG_20240501_120000.jpg"}, names(ANNA, scope="MINE", fileName="0501"))
        self.assertEqual({"VID_20240503_120000.mp4"}, names(ANNA, scope="MINE", kind="VIDEO"))
        self.assertTrue([folder for folder in ANNA.ask("photoFolders", "path count") if folder["path"].endswith("2024") and folder["count"] == 2])
        self.assertLess(len(ANNA.get(f"/photo/{self.photos[name]['id']}/thumb").body), 100_000)
        self.assertEqual((stack.WORK / "media" / "photos" / "anna" / "2024" / name).read_bytes(),
                         ANNA.get(f"/photo/{self.photos[name]['id']}/original").body)

    def test_a_live_photo(self):
        """Its film is not a photo of its own, and belongs to whoever may see the picture."""
        clip = (stack.WORK / "media" / "photos" / "family" / "20220303_101010.mov").read_bytes()
        path = f"/photo/{self.photos[FAMILY]['id']}"
        self.assertEqual(clip, BOB.get(f"{path}/motion").body)
        self.assertEqual((206, clip[4:12]), (lambda part: (part.status, part.body))(BOB.get(f"{path}/motion", headers={"Range": "bytes=4-11"})))
        self.assertEqual((stack.WORK / "media" / "photos" / "family" / FAMILY).read_bytes(), BOB.get(f"{path}/full").body)
        self.assertEqual(404, ANNA.get(f"/photo/{self.photos['IMG_20240501_120000.jpg']['id']}/motion").status)
        self.assertEqual(404, BOB.get(f"/photo/{self.photos['IMG_20240501_120000.jpg']['id']}/full").status)

    def test_albums(self):
        one, two = (self.photos[name]["id"] for name in sorted(ANNAS)[:2])
        album = ANNA.ask("createPhotoAlbum", "id", name=f"Trip {uuid.uuid4().hex[:6]}")["id"]
        self.assertEqual(2, ANNA.ask("addPhotosToAlbum", albumId=album, photoIds=[one, two]))
        self.assertIsNone(BOB.ask("photoAlbum", "id", id=album))
        self.assertTrue(ANNA.ask("photoAlbum", "id", id=album))
        self.assertTrue(ANNA.ask("setPhotoAlbumMember", albumId=album, userId=self.ids["bob"], role="VIEWER"))
        self.assertTrue(self.reachable(BOB, sorted(ANNAS)[0]))
        self.assertFalse(self.reachable(ADMIN, sorted(ANNAS)[0]))
        self.assertEqual(set(sorted(ANNAS)[:2]), names(BOB, scope="ALBUM", albumId=album))
        bobs = self.photos[BOBS]["id"]
        self.refused_or_nothing(lambda: BOB.ask("addPhotosToAlbum", albumId=album, photoIds=[bobs]))
        self.assertTrue(ANNA.ask("setPhotoAlbumMember", albumId=album, userId=self.ids["bob"], role="CONTRIBUTOR"))
        self.assertEqual(1, BOB.ask("addPhotosToAlbum", albumId=album, photoIds=[bobs]))
        self.assertTrue(self.reachable(ANNA, BOBS))
        self.assertEqual(1, ANNA.ask("removePhotosFromAlbum", albumId=album, photoIds=[bobs]))
        self.assertFalse(self.reachable(ANNA, BOBS))
        self.assertEqual(two, ANNA.ask("setPhotoAlbumCover", "cover { id }", id=album, photoId=two)["cover"]["id"])
        self.assertEqual("Journey", ANNA.ask("renamePhotoAlbum", "name", id=album, name="Journey")["name"])
        self.assertTrue(BOB.ask("leavePhotoAlbum", albumId=album))
        self.assertFalse(self.reachable(BOB, sorted(ANNAS)[0]))
        self.refused_or_nothing(lambda: BOB.ask("deletePhotoAlbum", id=album))
        self.assertTrue(ANNA.ask("deletePhotoAlbum", id=album))
        self.assertTrue(self.reachable(ANNA, sorted(ANNAS)[0]))

    def refused_or_nothing(self, call):
        try:
            self.assertFalse(call())
        except GraphQlError as error:
            self.assertFalse(error.kinds & {"INTERNAL_ERROR"}, error)

    def test_what_is_no_month(self):
        for month in ("May", "2024-13", ""):
            self.refused(lambda month=month: ANNA.ask("photoTimeline", "id", month=month), "BAD_REQUEST")

    def test_trash_and_favourites(self):
        photo = self.photos["IMG_20240502_120000.jpg"]["id"]
        self.assertEqual(1, ANNA.ask("setPhotoFavorite", ids=[photo], favorite=True))
        self.assertEqual({"IMG_20240502_120000.jpg"}, names(ANNA, scope="MINE", favorite=True))
        self.assertEqual([photo], ANNA.ask("trashPhotos", ids=[photo]))
        self.assertNotIn("IMG_20240502_120000.jpg", names(ANNA, scope="MINE"))
        self.assertEqual({"IMG_20240502_120000.jpg"}, names(ANNA, scope="TRASH"))
        self.hidden(lambda: BOB.ask("restorePhotos", ids=[photo]))
        self.assertEqual([photo], ANNA.ask("restorePhotos", ids=[photo]))
        self.assertIn("IMG_20240502_120000.jpg", names(ANNA, scope="MINE"))

    def test_a_phone_keeps_its_photos_here(self):
        """With the token of the device, in pieces, and with a wrong one first."""
        base = (stack.WORK / "media" / "photos" / "anna" / "2024" / "IMG_20240501_120000.jpg").read_bytes()
        # Something behind the end of a JPEG does no harm; every run sends a photo nobody has seen before.
        photo, device = base + uuid.uuid4().bytes + b"\0" * 150_000, f"phone-{uuid.uuid4().hex[:8]}"
        digest, item = hashlib.sha256(photo).hexdigest(), "asset-1"
        token = ANNA.post("/photo-upload/token", {"deviceId": device}).json()["token"]

        def call(path, body=b"", **more):
            return NOBODY.post(f"/photo-upload/{path}{'&' if '?' in path else '?'}token={token}", body, **more)

        config = NOBODY.get(f"/photo-upload/config?token={token}").json()
        self.assertEqual((True, 65536), (config["available"], config["chunkSize"]))
        self.assertEqual([], call("check", {"deviceId": device, "items": [{"deviceAssetId": item, "sha256": digest}]}).json()["done"])
        wish = {"fileName": "IMG_20250601_080000.jpg", "size": len(photo), "sha256": digest, "deviceId": device, "deviceAssetId": item,
                "takenAtEpochMs": 1748764800000}
        upload = call("files", wish).json()
        self.assertEqual(0, upload["receivedBytes"])
        piece = photo[:65536]
        self.assertEqual(65536, call(f"files/{upload['id']}/chunk?offset=0", piece).json()["receivedBytes"])
        wrong = call(f"files/{upload['id']}/chunk?offset=200000", piece)
        self.assertEqual((409, 65536), (wrong.status, wrong.json()["receivedBytes"]))
        self.assertEqual(404, BOB.get(f"/photo-upload/files/{upload['id']}").status)
        self.assertEqual([], ANNA.post("/photo-upload/verify", {"deviceId": device, "deviceAssetIds": [item]}).json()["safe"])
        for offset in range(65536, len(photo), 65536):
            self.assertEqual(200, call(f"files/{upload['id']}/chunk?offset={offset}", photo[offset:offset + 65536]).status)
        done = call(f"files/{upload['id']}/complete")
        self.assertEqual(200, done.status, done)
        eventually(settled)
        # Only now the phone may throw its own away.
        self.assertEqual([item], ANNA.post("/photo-upload/verify", {"deviceId": device, "deviceAssetIds": [item]}).json()["safe"])
        self.assertEqual([item], call("check", {"deviceId": device, "items": [{"deviceAssetId": item, "sha256": digest}]}).json()["done"])
        self.assertTrue(call("files", wish | {"deviceAssetId": "asset-2"}).json()["duplicate"])
        asset = done.json()["assetId"]
        self.assertEqual(photo, ANNA.get(f"/photo/{asset}/original").body)
        self.assertEqual(404, BOB.get(f"/photo/{asset}/original").status)
        self.assertEqual(404, ADMIN.get(f"/photo/{asset}/original").status)

        # Thrown away for good: gone for everybody, and the phone is no longer told that it is safe.
        self.assertEqual([asset], ANNA.ask("trashPhotos", ids=[asset]))
        self.assertEqual(1, ANNA.ask("purgePhotos", ids=[asset]))
        self.assertEqual([], ANNA.post("/photo-upload/verify", {"deviceId": device, "deviceAssetIds": [item]}).json()["safe"])

    def test_a_photo_that_arrives_damaged_is_refused(self):
        photo = b"\xff\xd8" + uuid.uuid4().bytes * 10
        wish = {"fileName": "broken.jpg", "size": len(photo), "sha256": "0" * 64, "deviceId": "d", "deviceAssetId": uuid.uuid4().hex}
        upload = ANNA.post("/photo-upload/files", wish).json()["id"]
        answer = ANNA.post(f"/photo-upload/files/{upload}/content", photo)
        self.assertIn(answer.status, (400, 409, 422), answer)
        self.assertEqual([], ANNA.post("/photo-upload/verify", {"deviceId": "d", "deviceAssetIds": [wish["deviceAssetId"]]}).json()["safe"])
        photo = (stack.WORK / "feed" / "cover.jpg").read_bytes() + uuid.uuid4().bytes
        wish |= {"sha256": hashlib.sha256(photo).hexdigest(), "size": len(photo), "deviceAssetId": uuid.uuid4().hex}
        whole = ANNA.post("/photo-upload/files", wish).json()["id"]
        self.assertEqual(200, ANNA.get(f"/photo-upload/files/{whole}").status)
        self.assertEqual(200, ANNA.post(f"/photo-upload/files/{whole}/content", photo).status)
        eventually(settled)
        self.assertEqual([wish["deviceAssetId"]], ANNA.post("/photo-upload/verify", {"deviceId": "d", "deviceAssetIds": [wish["deviceAssetId"]]}).json()["safe"])
        right = ANNA.post("/photo-upload/files", wish | {"sha256": "1" * 64, "deviceAssetId": "other"}).json()["id"]
        self.assertEqual(204, ANNA.post(f"/photo-upload/files/{right}/abort").status)
