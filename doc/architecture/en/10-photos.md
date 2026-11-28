---
description: "How photo libraries work inside the Ister server: per-photo access instead of per-library, the scan and the PHOTO_FILE_FOUND pipeline with exiftool and libvips, the bucketed timeline query, user uploads with hash verification, albums, the trash and the optional geocoder."
---

# Photos

`LibraryType.PHOTO` (V55) is the first library type whose content is **owned per user**. That one
property is why it has its own tables, its own access check and its own upload path instead of
riding on the movie/episode/track machinery.

## Data model

| Table | What |
| --- | --- |
| `photo_root_entity` | a top-level folder of a PHOTO directory (`anna`, `albums/Summer 2024`, `""` for loose files) and who it belongs to: `owner_user_entity_id`, `visible_to_all`, or `photo_album_entity_id`. None set = unassigned. |
| `photo_asset_entity` | one photo or video (`FileFromPathEntity`): root, folder, kind (`IMAGE`/`VIDEO`/`LIVE`), `taken_at` (local wall-clock time, what EXIF records), size, `sha256`, camera fields, coordinates, place, blur-hash, the stored preview, live-photo links, trash state. |
| `photo_album_entity`, `photo_album_member_entity`, `photo_album_asset_entity` | albums, their members (`VIEWER`/`CONTRIBUTOR`/`MANAGER`; the owner has no row) and their contents. |
| `photo_favorite_entity` | per-user favourites. |
| `photo_place_entity` | reverse-geocoded localities, one row per distinct place. |
| `photo_device_asset_entity`, `photo_upload_entity` | the phone backup's bookkeeping and running uploads. |

A video additionally has a `media_file_entity` row (`photo_asset_entity_id`), which is all the
ffprobe analysis and the HLS pipeline need: `/hls/{mediaFileId}` neither knows nor cares what the
parent is. Photos take no part in play queues, watch status, continue-watching, ratings or the
Typesense index — the search index filters on library ids and has no notion of an owner.

## Access: per photo, no admin bypass

`PhotoAccessService` (database module) decides. A photo is visible to

1. the owner of its root,
2. everybody with library access, when the root is `visible_to_all`,
3. the owner and members of every album it is in.

There is deliberately **no** `isAdmin` shortcut. The list queries carry the same three rules in
their SQL (`PhotoQueryService`), so a query can only return what the scope lets the caller see;
nothing is filtered afterwards.

On the REST side `MediaAccessEnforcementFilter` gained two branches: `/photo/{assetId}/…` asks
`PhotoAccessService.canView`, and a media-file path (`/hls/…`) first checks whether the file
belongs to a photo asset. The second one matters: `MediaLibraryResolver.ofMediaFile` resolves no
library for such a file, and an unresolved resource passes the filter — without the branch every
signed-in user could stream every photo-library video.

Deny looks like not-found everywhere: null, an empty list, a mutation that changed nothing, a 404.

## Scan and processing

`PhotoPaths` (database module, `app.ister.core.photos`) is the whole path grammar: the kind by
extension, the root by the first folder level (`albums/<name>` counts as one), the shot date a
camera wrote into a file name. `DirectoryPruner` descends into every non-dot folder of a PHOTO
directory, and `Scanners.forLibrary(PHOTO)` is the photo scanner alone — a jpg there is a photo,
never artwork, and a video is never a movie.

```mermaid
flowchart LR
    scan[FILE_SCAN_REQUESTED] --> PS[PhotoScanner.register]
    upload[upload complete] --> PS
    PS -->|row + root| DB[(photo_asset)]
    PS -->|video| MFF[MEDIA_FILE_FOUND]
    PS --> PFF[PHOTO_FILE_FOUND]
    PFF --> H[HandlePhotoFileFound]
    H -->|exiftool| M[metadata]
    H -->|sha256| M
    H -->|vipsthumbnail / ffmpeg frame| P[preview in the cache store]
    H --> PL[PHOTO_PLACE_LOOKUP]
    PL --> G[HandlePhotoPlaceLookup → Photon]
```

`PhotoScanner.register` creates the row from the path and the file attributes only (the
file-name date or the mtime as a provisional `taken_at`) and queues `PHOTO_FILE_FOUND`.
`HandlePhotoFileFound` (disk, directory-scoped) then reads the file outside any transaction and
persists in one short one:

- **metadata** with `exiftool -j -n` (`ExifToolReader`): one process per file, JSON out;
- **hash** — SHA-256 of the bytes;
- **preview** (`PhotoPreviewService`): `vipsthumbnail` decodes every format to an upright sRGB
  JPEG of at most `preview-size`, EXIF stripped; for a video ffmpeg grabs a frame first. It is
  written through `CacheStore` (`photos/<id>.jpg`) and referenced from the row, so the cache
  cleanup keeps it;
- **blur-hash** from a 32 px rendition of the preview;
- **live photos**: the still and its clip find each other by Apple's content identifier, or by
  base name when the clip is at most 10 s. Whichever half is read last does the pairing, so scan
  order is irrelevant. The clip gets `live_parent_id` and no longer lists on its own. A Google
  motion photo is one file: `motion_offset`/`motion_length` mark the embedded mp4.

Both tools run **out of process** on purpose. The production artifact is a native image, where
ImageIO works only through hand-kept JNI hints and has no HEIC, RAW or EXIF support at all.

A file that cannot be decoded still ends `processed` (without a preview) — it is a fact about the
file, and retrying on every rescan would never end. Only a tool that cannot be started fails the
event.

`ScannedCache` is keyed by path now. The zombie sweep used to look every walked file up in a
list, which is quadratic and fine for 5 000 episodes but not for 100 000 photos. A photo counts
as "already scanned" only once it is `processed`, so a rescan retries what a lost event left
unread.

## Serving

`PhotoResourceController` (disk), on the node that serves the directory:

| Endpoint | What |
| --- | --- |
| `/photo/{id}/thumb?width=` | cut from the preview through `ImageThumbnailCache`, snapped to a width bucket (the artwork buckets plus 1920); without a width the preview itself |
| `/photo/{id}/full` | full resolution in a format every client decodes: the file itself for JPEG/PNG/WebP/GIF, a rendered JPEG (cached next to the thumbnails, idle-swept) for HEIC, RAW, TIFF |
| `/photo/{id}/original` | the untouched file, as a download, with Range |
| `/photo/{id}/motion` | the clip of a live photo, with Range |

Everything is immutable by id, so responses carry `immutable` and an ETag built from the hash.

## Timeline

A library of 100 000 photos cannot be paged by offset: every scroll would cost a COUNT and a
growing OFFSET. `photoTimelineBuckets` returns a count per month — enough for a client to lay out
the whole scrollbar before it has loaded a single photo — and `photoTimeline(month)` returns the
photos of one month. Folders, albums, places, favourites and the trash are the same two queries
with another `PhotoFilterInput`; the map uses `photoMapClusters`, which groups coordinates on a
grid that shrinks with the zoom level.

## Uploads by users

`PhotoUploadService` / `PhotoUploadController` (`/photo-upload/**`, `hasRole('user')`) share the
staging and the atomic move with the admin upload (`LibraryWriteStore`) and none of its session
model: one file per upload, identified by its SHA-256, and the server decides where it lands
(`<root>/<yyyy>/<mm>/<name>`, or `albums/<album>/<name>`).

- `POST /files` answers `duplicate` when the uploader already has that content.
- `chunk?offset=` continues; a chunk at the wrong offset is a 409 with the offset to continue at.
  `content` takes the whole file in one request and completes — a phone's background transfer is
  a single request the OS runs from a file.
- `complete` moves the file, **hashes it and compares**, and only then registers it through
  `PhotoScanner.register`. A mismatch deletes the file again (422).
- `check` and `verify` are the phone's bookkeeping (`photo_device_asset_entity`): what needs no
  upload, and what is safe to delete from the device.

A background backup cannot use the login's JWT. `POST /photo-upload/token` issues a **backup
token**: a `StreamTokenEntity` with `backup = true` and a device id. `StreamTokenAuthenticationFilter`
accepts it on `/photo-upload/` only, and accepts ordinary stream tokens there never — a leaked
backup token reads nothing, and a stream token uploads nothing.

Photo uploads stage in the same `.ister-upload/` folder as admin sessions, under the upload's id;
`UploadCleanupScheduler` knows both so its orphan sweep leaves a running photo upload alone.

## Trash and purge

Trashing sets `trashed_at`; nothing is deleted. `PhotoMaintenanceScheduler` (disk, every
`purge-interval`, on every node for the directories it can write) is the only code that removes a
photo's file: after the retention, or at once when `purge_requested` (the user emptied the
trash). A GraphQL mutation cannot do it directly because it may be answered by a node that does
not hold the file.

The same scheduler expires idle uploads, queues the optional periodic rescan and the daily place
backfill (both claimed once per cluster through `ScheduledJobClaimService`).

## Places

`HandlePhotoPlaceLookup` (worker, global queue) gives a photo with coordinates its
`photo_place_entity`. A photo within ~50 m of one that already has a place takes that place
without a request. The geocoder (`PhotonReverseGeocoder`, `app.ister.photos.geocoder.url`) is
optional and external, so its absence is never an error: without a URL the event is consumed and
dropped (a runtime check — a conditional bean would be frozen out of the native image), and when
it is unreachable the photo keeps `place_lookup_at = NULL` for the daily backfill rather than
being retried into the dead-letter queue.

## Tests

`PhotoLibraryIntegrationTest` runs the whole flow against PostgreSQL, RabbitMQ and the real tools
(scan → metadata → HEIC → live and motion photos → access → upload → shared album → trash →
backup token). It is skipped where `exiftool` or `vipsthumbnail` is missing; CI installs both.
