---
description: "Photo libraries in Ister: personal photos per user, automatic backup from a phone, shared albums, the trash, HEIC and RAW support, and the optional map and place names from a HomeMaps (Photon) server."
---

# Photos

A `PHOTO` library holds the photos and videos people made with a camera or a phone. It differs
from every other library type in one way that shapes everything else: **the content is personal**.
A movie library is the same for everybody who may see it; a photo belongs to one user, and other
users only see it when it is in a folder shared with everybody or in an album they are a member of.

The **admin role is no exception**. An administrator configures the library and decides which
folder belongs to whom, but does not see other people's photos in the player. (Whoever has shell
access to the disk can of course read the files; this is about what the application shows.)

## Setting up

```yaml
app:
  ister:
    disk:
      libraries:
        - name: photos
          type: PHOTO
      directories:
        - name: photo-disk
          path: /media/photos
          library: photos
```

The server process (UID 1000 in both Docker images) must be able to **write** to the directory:
uploads from phones land there. An S3 directory works as well, see
[Object storage](10-object-storage.md).

Two external tools read the files. Both Docker images ship them; on a bare-metal install they must
be on the `PATH` of the node that owns the directory:

| Tool | What for |
| --- | --- |
| `exiftool` | shot date, camera, lens, coordinates, the length of a video, live-photo markers |
| `vipsthumbnail` (libvips) | decodes every format to the JPEG the thumbnails are cut from: JPEG, PNG, WebP, GIF, TIFF, HEIC/AVIF (through libheif) and camera RAW (through LibRaw) |

RAW decoding needs libvips 8.17 or newer. The native image (Fedora) has it; the JVM image
(Ubuntu) ships an older libvips, where RAW files are listed with their metadata but without a
picture.

## Folders and who they belong to

There is no naming scheme to follow: every folder is scanned, and what a file is follows from its
extension. Only the **first folder level** has a meaning — it is the unit of ownership:

```
/media/photos/
  anna/                 → one photo root, belongs to whoever the admin assigns it to
    2024/05/IMG_0001.HEIC
    scans/grandma.tif
  family archive/       → another root, e.g. shared with everybody
  albums/
    Summer 2024/        → the folder of an album (created by Ister, see below)
```

A folder the scan meets for the first time is **unassigned**: nobody sees its photos. In the
player, *Settings → Server → Photo folders* lists every root with its photo count; there an
administrator hands a root to **one user**, to **everybody** (every user who may see the library),
or back to nobody.

Folders a user can browse are therefore exactly the folders on disk, below their own root.

Files that were copied into the library outside Ister show up after a scan. Start one by hand
(*Scan libraries*), or let the server rescan photo directories on a schedule with
`PHOTOS_SCAN_INTERVAL` (off by default).

## Uploads and the phone backup

Every user can add photos: the player's phone backup sends the camera roll by itself, and the
desktop and web players have an *Add photos* button. Uploads go to **the user's own root**, filed
by the month the photo was taken:

```
<root>/<yyyy>/<mm>/<original file name>
```

The root is the folder the admin assigned to that user in the upload directory; a user without
one gets a new folder named after them. The original bytes are stored untouched and the file
keeps its name (`IMG_0001.HEIC`; `IMG_0001 (2).HEIC` when that is taken), so the library stays
usable — and can be backed up — without Ister.

Every upload carries the SHA-256 of the file:

- content the user already has is **not stored twice**, whatever its name;
- a finished upload is **verified** against the hash before it counts; a transfer that arrived
  damaged is thrown away and reported to the client;
- the phone's *Free up space* only offers to delete a photo from the phone when content with
  exactly that hash is on the server right now and not in the trash.

A phone backs up in the background with a **backup token**: a long-lived token tied to one device
that opens the upload endpoints and nothing else (it cannot read a single photo). It expires after
`PHOTOS_BACKUP_TOKEN_TTL` without use and is revoked when the device is removed under *Devices*.

A photo that was deleted on the server is not uploaded again by the device that sent it.

Which directory uploads land in: `PHOTOS_UPLOAD_DIRECTORY` (a directory name), or by default the
first directory of the photo library. The usual `UPLOAD_MIN_FREE_SPACE` reserve applies.

## Albums

An album is a user's own collection. Adding a photo to an album is a **reference**: the file stays
where it is. The album's owner can share it with other users, each with a role:

| Role | May |
| --- | --- |
| Viewer | look |
| Contributor | also add photos, and remove the ones they added |
| Co-manager | also manage members and remove anybody's photos |

Members see every photo in the album, including the referenced ones that live in somebody else's
root — and only for as long as they are a member.

Photos that are **uploaded to an album** (rather than added from one's own library) are stored in
the album's own folder, `albums/<album name>/`, and belong to the album. The folder gets a
filesystem-safe version of the album's name and keeps it when the album is renamed. Deleting an
album moves the photos in its folder to the trash; referenced photos are untouched.

## The trash

Deleting a photo in the player moves it to the trash: the file stays on disk and the photo can be
restored for `PHOTOS_TRASH_RETENTION` (30 days). After that — or when the user empties the trash —
the node that owns the directory deletes the file, its preview, and for a live photo also its
clip. This is the **only** place Ister ever deletes a photo file.

A file that is removed from the disk outside Ister simply disappears from the library at the next
scan.

## Videos and live photos

Videos in a photo library appear in the timeline and stream through the same HLS pipeline as
movies; they are not movies and never show up in a movie library.

A live photo is shown as one item with a motion clip:

- **Apple**: the still (`IMG_0001.HEIC`) and its clip (`IMG_0001.MOV`) are paired by their content
  identifier, or by sharing a name when the clip is short (10 seconds at most);
- **Google motion photo**: the clip embedded in the JPEG is served on its own.

## Map and place names (optional)

Photos with GPS coordinates always keep them. Two optional settings turn those into something to
browse; both can point at a [HomeMaps](https://github.com/tijder/homemaps) server, and neither is
needed for anything else.

| Setting | What it does |
| --- | --- |
| `PHOTOS_GEOCODER_URL` | base URL of a Photon-compatible geocoder, e.g. `https://maps.example.org/geocode`. The server asks it once per spot (photos within ~50 m share the answer) for the name of the town, and the player gets a *Places* list. |
| `PHOTOS_MAP_TILE_URL` | raster tile URL template, e.g. `https://maps.example.org/tiles/styles/basic/{z}/{x}/{y}.png`. Handed to the players, which then show a map; the server never fetches tiles. Set `PHOTOS_MAP_ATTRIBUTION` to the credit line the tiles require. |

Without a geocoder no coordinate ever leaves the server. When one is configured later, or was
unreachable for a while, a daily run asks for the photos that have no answer yet.

## Settings

| Setting | Default | Notes |
| --- | --- | --- |
| `PHOTOS_EXIFTOOL` | `exiftool` | the exiftool binary |
| `PHOTOS_VIPSTHUMBNAIL` | `vipsthumbnail` | the libvips thumbnailer |
| `PHOTOS_PREVIEW_SIZE` | `2048` | long edge of the stored preview |
| `PHOTOS_TRASH_RETENTION` | `30d` | how long a trashed photo can be restored |
| `PHOTOS_PURGE_INTERVAL` | `PT10M` | how often a node deletes what is due |
| `PHOTOS_UPLOAD_DIRECTORY` | first photo directory | where uploads land |
| `PHOTOS_UPLOAD_MAX_BYTES` | `20GB` | largest single photo or video |
| `PHOTOS_UPLOAD_CHUNK_SIZE` | `8MB` | chunk size the clients are told to use |
| `PHOTOS_UPLOAD_IDLE_TIMEOUT` | `24h` | an upload that received nothing this long is dropped |
| `PHOTOS_BACKUP_TOKEN_TTL` | `365d` | lifetime of an unused backup token |
| `PHOTOS_SCAN_INTERVAL` | `PT0S` (off) | periodic rescan of photo directories |
| `PHOTOS_GEOCODER_URL` / `PHOTOS_GEOCODER_LANGUAGE` | empty | place names, see above |
| `PHOTOS_MAP_TILE_URL` / `PHOTOS_MAP_ATTRIBUTION` | empty | the map, see above |

A reverse proxy in front of the server must let request bodies of at least the chunk size through
on `/photo-upload/`, as for the admin upload ([Uploading media](11-uploading-media.md)); the
phone's background backup sends a whole file in one request, so for that path the limit is the
size of the largest video.

## Troubleshooting

- **A photo shows without a picture.** The file could not be decoded (damaged, or a format this
  libvips has no loader for); the server log names it (`No preview for …`). Its metadata and the
  original download still work.
- **Events for `PHOTO_FILE_FOUND` dead-letter with "Cannot run program".** `exiftool` or
  `vipsthumbnail` is not installed on that node.
- **Uploads fail with "has no permission to write".** The folder is owned by another user than
  the server runs as; fix the ownership on the server.
- **A user sees no photos after the first scan.** Their folder is still unassigned.
