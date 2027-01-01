# ister-api: what was ported, and where it differs

The GraphQL schema is the Java server's own SDL file, compiled in; resolvers are attached by
`Type.field` name (`src/resolvers/`, a module per Java controller). REST is under `src/rest/`.
`Engine::unresolved` lists the root fields of the schema without a resolver; the server logs
them at startup.

## Not ported yet

| Schema / path | Why |
|---|---|
| `imageCandidates`, `selectImage`, `selectRemoteImage`, `selectVideoFrame`, `clearSelectedImage`, `deleteImage` | `ArtworkAdminService` and the remote artwork providers (disk and worker modules) |
| `restoreGameSave`, `deleteGameSave` | `GameSaveService` (disk module: save zips in the cache store) |
| `transcodeState` | `TranscodeStateService` (transcoder module) |
| REST of the disk module (`/images`, `/mediaFile`, `/epub`, `/comic`, `/game`, `/photo`, `/library-upload`, `/photo-upload`, `/artwork`, `/admin/diagnostics`) and `/hls` | belong to the passes of those modules |

## Deviations

- **Roles.** `hasRole('user')` is exactly the user role: a principal with only the admin or
  node role is refused (`FORBIDDEN`), as Spring does.
- **A per-user field asked without a login** (`watchStatus`, `rating`, `Library.sorting`, the
  discover lists, …) answers `UNAUTHORIZED`; the Java server failed on the missing
  authentication with `INTERNAL_ERROR`.
- **Lists the Java server left unordered** (heap order) have a fixed order: metadata lists
  and image lists by `date_created`/`id`, streams of a media file by index, segments by
  start, attached nodes by name, libraries by creation, cast with an `id` tie-break.
- **`Float` fields** (`sizeBytes`, byte counts, durations typed Float) are always JSON
  floats.
- **`date_updated` moves only when a row really changes**, as the JPA dirty check did.
- **`POST /reading-progress`** runs in one transaction; the chapter the reader is in is
  always stamped last, so that listening resumes there.
- **`/admin/config`**: the `source` of a property names the Rust configuration source
  (`default (core.yaml)`, a file path, `systemEnvironment`), not a Spring property source.
- **Dead letters**: the stack trace header holds the Rust error chain.
- **`persons(sorting: RELEASE_YEAR)` and `series(sorting: RELEASE_YEAR)`** without a filter
  answer `INTERNAL_ERROR`, as the Java server does (there is no such property).
- **`subscribePodcast`** with several podcast libraries takes the oldest; the Java server's
  choice had no order.
- **Filter names** (field, operator) unknown to the engine are refused by the engine
  (`Unknown filter field X`), not at argument parsing.
- **Photos**: an unreadable `from`/`to` of a photo filter answers `BAD_REQUEST` (the Java
  server: `INTERNAL_ERROR`); `Photo.canDelete` and `Photo.albums` are loaded for a whole page
  at once; of several media files of one video the oldest is `Photo.mediaFileId`; album
  covers and the counts of `photoRoots` come from one query each.
- **Playback**: `Playlist.items` has a resolver of its own (batched, by `position, id`);
  allowlists come back sorted by id; `sendDeviceCommand.positionInMilliseconds` is whole
  milliseconds on the wire; `progressLabel` is cut to 80 UTF-16 units.
- **The library-access cache** is invalidated by `setLibraryVisibleToAll` and
  `setUserLibraryAccess` on the node that ran them; another node keeps its answer for the
  15 seconds the cache lives, as the Java server did.

## Not verified

- The black-box suite in `contract/` has not been run against this implementation yet.
- Stream-token principals on GraphQL fields.
