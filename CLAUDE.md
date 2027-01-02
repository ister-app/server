# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

**Ister Server** is a media server application (similar to Plex/Jellyfin) built with Spring Boot 4.2.1 and Java 25. It scans media libraries (movies, TV shows, music, books, comics, games, photos, **and podcasts**), fetches metadata from TMDB, and streams HLS-transcoded media to clients via REST and GraphQL APIs. It supports a **multi-node** deployment where one node transcodes media owned by another.

## Documentation (`doc/`)

Structured documentation lives under `doc/`, like the chart and Girens repos' setup: `doc/admin/{en,nl}/`
(operator guide, numbered chapters) and `doc/architecture/{en,nl}/` (developer docs, 10 numbered
chapters), plus `doc/architecture/diagrams/` (hand-authored mermaid, English only, shared by both
locales). Root `EVENT_FLOWS.md` is only a pointer stub to it now.

Rules when touching `doc/`:
- **EN/NL parity is CI-enforced**: `en/` and `nl/` must carry the same filenames, and any content
  change must be applied to both languages (the NL chapters are adaptations, not machine output).
- `ci/build-docs.sh --check` validates parity, relative links and mermaid fences (the `docs` job in
  `build.yml` runs it on every PR); without `--check` it packages `server-docs-<version>.zip`, which
  `release.yml` attaches to each GitHub release. The zip is gitignored.
- Plain markdown, relative links only; chapters are `NN-name.md`. The only front-matter is a YAML
  block with a one-line `description:` per chapter (SEO for the published site).
- A behavior change in the server that is described in `doc/` should update the affected chapters
  in the same PR.

## Commits & Releases

Commit subjects **must** be [Conventional Commits](https://www.conventionalcommits.org/)
(`feat(scope): …`, `fix: …`, `chore(deps): …`, `!` or `BREAKING CHANGE:` for breaking). A
`commit-lint` job fails the PR otherwise, and `.github/workflows/release.yml` derives both the
version bump and the release notes from them. See `CONTRIBUTING.md`.

Releases are cut nightly and automatically. **Never bump `version` in `build.gradle` by hand**:
`main` always carries a `-SNAPSHOT`, and only the tagged release commit carries a clean version.

## Build & Run Commands

```bash
# Build all modules
./gradlew build

# Run tests (ffmpeg must be on PATH — the transcoder tests shell out to it, as CI does)
./gradlew test

# Run a single test class
./gradlew :worker:test --tests "app.ister.worker.events.subtitlefilefound.SubtitleFilePathParserTest"

# Run tests in a specific module
./gradlew :core:test

# What CI actually runs (build.yml, "Build and analyze")
./gradlew build check jacocoTestReport sonar

# Start required services (PostgreSQL + RabbitMQ) before running locally
podman-compose -f docker-compose-local.yml up database rabbitMQ

# Run the application
./gradlew bootRun

# Build Docker image / GraalVM native image (Dockerfile.native)
./gradlew bootBuildImage
./gradlew nativeCompile
```

There is no separate formatter/linter: quality gating is SonarCloud (`org.sonarqube`) + Jacoco, run
as part of `check`. Integration tests are not a separate source set or task — they run under `test`
and pull PostgreSQL via Testcontainers.

Schema is Flyway, `database/src/main/resources/db/migration/V<n>__<name>.sql` (latest: see
`ls database/src/main/resources/db/migration | sort -V | tail -1`).
Migrations are forward-only and also shipped as `Dockerfile.migrations`; never edit an applied one.

## Module Structure

```
server/       - Spring Boot entry point (@SpringBootApplication, scanBasePackages="app.ister")
core/         - Shared infra: Handle<T> interface, MessageQueue base names, MessageSender, eventdata DTOs, Jaffree utils
database/     - JPA entities, repositories, and the EventType enum (NB: same package "app.ister.core.*" as core — split package)
api/          - REST controllers + GraphQL schema/resolvers
disk/         - File system scanning, startup tasks, media-file/image/subtitle/nfo/audio/epub/comic event handlers
worker/       - Async job handlers: metadata fetch — TMDB (movie/show/episode), MusicBrainz (person/album), Open Library (book), Wikipedia/Wikidata (bios, comic series), podcast feeds
search/       - Optional Typesense full-text search: index event handlers + query service (package app.ister.search)
transcoder/   - FFmpeg-based HLS transcoding via Jaffree library
```

**Dependency flow:** `server` → `{api, disk, worker, search, transcoder}` → `core` → `database`.
`core` declares `api project(':database')`, so entities/repositories/enums come along **transitively** — that
is the direction, and it is easy to get backwards: `database` depends on nothing internal, and nothing may
make it depend on `core`. `api` additionally depends on `search` and `transcoder` directly.

Note: `core/` and `database/` both contribute to package `app.ister.core.*` (a split package); entities and
repositories live in `database/`, the `Handle`/`MessageQueue`/status/config infra in `core/`.

## Architecture: Event-Driven via RabbitMQ

All significant work is done asynchronously through RabbitMQ message queues. The central interface is `Handle<T extends MessageData>` (core module) which all event handlers implement.

**Event flow:**
1. Trigger (API call, startup, scan request) → `MessageSender.send()` → RabbitMQ queue
2. `Handle<T>` implementation in `disk/`, `worker/`, or `transcoder/` receives message → processes → may send further events

**Failure handling** (`RabbitReliabilityConfig`, `HandlerPatience`): 3 attempts in ~6 s, then the
dead-letter queue. A handler failing on an unreachable database is first re-run in place for up
to 2.5 minutes, and so is one whose metadata provider says it is busy (`ProviderBusyException`,
MusicBrainz 503/429; then dead-lettered, never "nothing found"; such a handler opens its
transaction inside `handle`, not with `@Transactional` on the class). An unreachable external
service is not waited for; a failed periodic event
(`PRE_TRANSCODE_RECENTLY_WATCHED`) is dropped; a failure no retry or replay can cure (a podcast
enclosure that answers 404) must be handled in the handler, not dead-lettered. A failed
`@Scheduled` method is recorded in `maintenance_run` (`ScheduledFailureRecorder`, job
`SCHEDULED_TASK`).

**Two transaction rules that prod taught the hard way** (2026-12-27): (1) never write inside a
read-only transaction, not even with the exception swallowed — PostgreSQL refuses the statement
and Spring marks the outer transaction rollback-only, so the caller fails at commit; a helper
that may be called from one (a cache store, a job claim) runs in its own `REQUIRES_NEW`
transaction or is called outside it. (2) No ffprobe/ffmpeg inside a transaction: a packet scan of
a large film takes minutes and holds a Hikari connection all that time (`HlsService` reads the
keyframe grid before it opens the transaction a pass is started in).

**Two enums, do not confuse them:**
- `EventType` (in `database/.../enums/EventType.java`) is the logical message type. `Handle.handles()` returns an `EventType`, and `listener()` rejects a message whose `eventType` doesn't match. This is the source of truth for "what kinds of events exist" (35 values).
- `MessageQueue` (in `core/.../MessageQueue.java`) holds the queue **base names** (`app.ister.server.<event>`). `MessageSender` maps an event to its queue.

**Event categories** (see `doc/architecture/diagrams/` and `doc/architecture/en/01-event-system.md` for the per-flow mermaid diagrams and the full handler reference — keep those as the canonical reference; any change to `doc/` must be applied to both the `en/` and `nl/` chapters, CI checks the parity):
- `FILE_SCAN_REQUESTED`, `NEW_DIRECTORIES_SCAN_REQUEST` — disk scanning
- `MEDIA_FILE_FOUND`, `AUDIO_FILE_FOUND`, `IMAGE_FOUND`, `SUBTITLE_FILE_FOUND`, `NFO_FILE_FOUND` — file-type-specific processing
- `MOVIE_FOUND`, `SHOW_FOUND`, `EPISODE_FOUND`, `PERSON_FOUND`, `ALBUM_FOUND`, `BOOK_FOUND`, `EPUB_FILE_FOUND` — metadata fetching from TMDB (incl. cast credits) / MusicBrainz / Open Library (books) / tag or OPF parsing. `TRACK_FOUND`, `CHAPTER_FOUND`, `PODCAST_FOUND` and `PODCAST_EPISODE_FOUND` still exist in `EventType` for persisted rows but are no longer published: they never had a queue or consumer. TMDB details are fetched **once per configured language** (movie/show/episode handlers loop over `LanguageProperties.tags()`), producing one `MetadataEntity` row per language (`MetadataEntity.language` stored as ISO-639-3). A `PersonEntity` is both a music artist and an actor; TMDB cast members are deduplicated on exact name + birth year. A `CreditEntity` links a person to exactly one of movie/show/episode; the GraphQL `Credit` type exposes those back-references (`movie`/`show`/`episode`, batch-resolved in `CreditController`) so a person's filmography is queryable via `personById { credits { movie/show/episode } }`. **Books** (`LibraryType.BOOK`, structure `Author/Book.epub` + `Author/Book/NNN_Chapter.mp3`): one `BookEntity` per logical book (author = `PersonEntity`), formats are attachments — epubs link via `MediaFileEntity.bookEntity`, audiobook mp3s via `ChapterEntity` (streams over the same audio-only HLS path as tracks). `MediaFileEntity.mediaOverlays` marks EPUB 3 read-aloud epubs, detected from the epub CONTENTS (SMIL in the OPF manifest, parsed by `disk/.../epub/EpubParser`), never from the filename. Epubs are read lazily by the client's epub reader through `GET /epub/{mediaFileId}/resource/{entry}` (Range/ETag support, stream-token or cookie auth); reading position is a `WatchStatusEntity` with `readingLocation` (epubcfi) + `readingProgress`, synced via the `updateReadingProgress` mutation or `POST /reading-progress`. **Podcasts** (`LibraryType.PODCAST`) are the first FEED-based library type: no library directory; `subscribePodcast(feedUrl)` + an hourly `PodcastRefreshScheduler` drive `PODCAST_REFRESH_REQUESTED` → worker `RssFeedParser` (conditional GET, guid dedup, max 500 items) → episode rows; the newest N (`app.ister.worker.podcast.auto-download-count`, default 3) are downloaded to `{cache}/podcasts/` via `PODCAST_EPISODE_DOWNLOAD_REQUESTED` (cache-directory-scoped queue) and then flow through the normal `AUDIO_FILE_FOUND` → HLS pipeline; older episodes download on demand (`downloadPodcastEpisode` mutation). The daily cache cleanup also expires podcast downloads (`podcast-retention-days`, default 30) unless someone is mid-episode. Directory search uses the free iTunes Search API (`ItunesSearchService`, api module).
- `GAME_FOUND` — **Games** (`LibraryType.GAME`, V53) are played on the **client**: the desktop player downloads the files, starts a local emulator (RetroArch core per `GamePlatform`, RPCS3) or the game itself / Steam, and syncs the user's saves back. Layout is platform-first (`<dir>/<platform>/<Title (Year)>/…`, `GamePathObject`); forms (`GameForm`): `ROM` (+ cue/bin companions), `PS3_FOLDER` (marker `PS3_GAME/PARAM.SFO`), `PC_PORTABLE_ZIP`, `PC_LINUX_INSTALLER`/`PC_LINUX_PORTABLE`, `STEAM` (marker `appmanifest_<appid>.acf` + the `installdir` tree). Single-file forms attach `MediaFileEntity.gameEntity` rows; **folder forms are ONE `game_entity` row with `rootPath` and no per-file rows** (a PS3/Steam game is up to 100k files) — `GameTreeLister` lists them live and `GameResourceController` (`/game/{id}/manifest`, `/game/{id}/file/{*relative}` with Range) serves them. `GameScanner` only reacts to the game file / the marker (other tree files are not scannable, the upload preview accepts them through the marker and `UploadedFilePublisher` defers the marker's scan to session completion). `HandleGameFound` (worker) reads `PARAM.SFO` (title, title id, `ICON0.PNG` cover) and resolves save locations from the **Ludusavi manifest** (`LudusaviManifestService`, cached in the cache dir under `ludusavi/`, Steam app id or exact normalized title, `GameSavePaths` JSON); `GameMetadataProvider` is the seam for external metadata: `SteamGameMetadataProvider` fetches a Steam game's cover (`library_600x900.jpg`) and background (`library_hero.jpg`) from Steam's public CDN by app id (`steam://` sourceUri → `MetadataSource.STEAM`), only when the game has no artwork yet (`GameArtwork`: achievement icons — `ImageType.ICON` rows on the game — do not count, or a first play session would block the cover for good), downloaded *after* the GAME_FOUND transaction commits with a 15 s timeout so a slow CDN never holds the save paths or a DB connection (a scan never re-enriches an unchanged game, so `refreshMetadata(MISSING)` re-dispatches `GAME_FOUND` for games without artwork); IGDB could slot in later. Saves: `GameSaveService` keeps per-user zip snapshots in the cache store (`saves/<userId>/<gameId>/<version>.zip`, `game_save_entity`, retention `app.ister.games.save-retention`), `POST /game/{id}/saves?baseVersion=` answers 409 on a newer head, `/restore` copies an old version as the new head. Achievements come from the client (`POST /game/{id}/achievements`, `GameAchievementService`: RPCS3 trophy files, Steam's local stats cache). Watch status for games = one row per user per game (`playTimeMs`, `recordGamePlayed` mutation → `ContinueWatchingService` GAME entry). GraphQL: `games`, `gameById`, `gamePlatforms`, `recentAchievements`, `updateGameSavePaths` (admin override).
- `PHOTO_FILE_FOUND`, `PHOTO_PLACE_LOOKUP` — **Photos** (`LibraryType.PHOTO`, V55) are the one library type whose content is **owned per user**: see "Architecture: Photos" below.
- `DETECT_SEGMENTS`, `SUBTITLE_EXTRACT_REQUESTED` — intro/outro detection per season and embedded **text**-subtitle extraction to SRT per stream (bitmap subtitles get no event, see HLS below); both split out of `MEDIA_FILE_FOUND` (published after commit) because they run for minutes
- `ANALYZE_DATA`, `ANALYZE_LIBRARY_REQUEST`, `UPDATE_IMAGES_REQUESTED` — analysis & image refresh
- `CONTINUE_WATCHING_REBUILD_REQUESTED` — nightly rebuild of the continue-watching cache (see below)
- `TRANSCODE_REQUESTED`, `TRANSCODE_PASS_REQUESTED`, `PRE_TRANSCODE_RECENTLY_WATCHED` — HLS transcoding (see below)
- `SEARCH_INDEX_REQUESTED`, `SEARCH_REINDEX_REQUESTED` — Typesense indexing (search module). The enabled flag (`app.ister.typesense.enabled`) is checked at **runtime** inside the handlers (disabled → events consumed and discarded), NOT via `@ConditionalOnProperty` — bean conditions are frozen at GraalVM native-image build time, so conditional beans would be baked out of the prod image. Module YAML config files imported via `spring.config.import` need a `META-INF/native-image/resource-config.json` in their module (see `search/src/main/resources/META-INF/native-image/`). Creation events come free via `ServerEventService.createXFoundEvent`; enrichment handlers emit after metadata saves; any code deleting a searchable entity must call `createSearchDeleteEvent`. GraphQL: `search(term)` returns a `SearchResult` union hydrated from PostgreSQL; `rebuildSearchIndex` rebuilds into a fresh collection + alias swap. **Multilingual:** the collection schema and `query_by` are generated from `LanguageProperties.tags()` — each configured language gets `title_<tag>`/`description_<tag>`/`genre_<tag>` fields with the matching Typesense `locale`; `SearchDocument` is a `Map<String,Object>` (not a fixed record) so the localized keys stay dynamic. Adding a language needs a re-scan (to create the new `MetadataEntity` rows) followed by `rebuildSearchIndex` (schema is fixed at collection creation). See [Languages](README.md#languages).

**The messages are an interface between nodes** (`contract/golden/wire/`, kept true by the worker's `EventWireFormatTest`; `CONTRACT_WRITE_GOLDEN=1` rewrites it): JSON of the class in `core/.../eventdata`, class name in the `__TypeId__` header, nulls written, unknown fields ignored. `app.ister.events.disabled` (`EventType` names) keeps this node from consuming those events (`DisabledEventsConfig`; queues stay declared, messages wait), so another implementation can take an event over. `MessageQueue.baseName(EventType)` is the event → queue mapping; a new event needs an entry there.

**`rust/`** is the Rust implementation that is to replace the Java server in a running cluster (same PostgreSQL schema, same queues, same config keys and HTTP surface; Flyway stays the owner of the schema). It is a whole server (`ister-server`, image `Dockerfile.rust`, which runs behind `Dockerfile.migrations` like the native image) and is held against `contract/` like the Java one; `rust/README.md` has the crates, the rules of the port and how to run its tests (`eval "$(rust/dev/test-services.sh)" && cd rust && cargo test`), each crate's `PORTING.md` what it knowingly does differently. Until the Java modules are gone, a change in behaviour is made in both, and a message class that changes changes `rust/crates/ister-wire/src/messages.rs` in the same commit.

Three things exist **only in the Rust server**, and the Java modules know nothing of them beyond the tables in the shared schema: `app.ister.mode=standalone` (`ister-standalone`: one computer, its own PostgreSQL child process, the Flyway files applied by the server itself, queues inside the process, settings from `settings.json`; what the Girens desktop app starts), the server's own sign-in (`ister-idp`, `app.ister.idp.enabled`: an OIDC issuer with accounts in `local_account`), and computers that join a cluster to transcode (`ister-agent`: `/computers`, `/agent/`, `app.ister.mode=agent`; the node hands a desktop its FFmpeg runs). See `doc/admin/en/14-standalone.md` and the part on joined computers in `doc/admin/en/05-multi-node.md`.

**Directory/node-scoped queues:** transcode queues are not global. All directory-scoped queue names come from `core/.../config/DirectoryQueueNames`: `queues(base)` = own directories + cache dir (owner-only events), `queues(base, HelperJob)` additionally includes `app.ister.helper.disks` entries for that job and drops the own directories when the owner lists the job in `app.ister.helper.offload-jobs`. Three job families are helper-capable (`TRANSCODE`, `DETECT_SEGMENTS`, `SUBTITLES`): a helper node competes on the owner's queues, reads the source via `MediaFileInputResolver` (local path or the owner's tokenized, range-capable `/mediaFile/{id}/download`) and uploads results (`POST /cache/upload/{fileName}` for SRTs, `POST /transcode/upload/...` for segments). `NodeTokenManager`/`RemoteNodeClient` live in `core/.../node/`. The legacy `app.ister.transcoder.disks` maps to helper disks with the `TRANSCODE` job. See `doc/admin/en/05-multi-node.md`.

## Architecture: Storage (`core/.../storage/`)

A `DirectoryEntity` is `StorageKind.LOCAL` (absolute path, exactly one owning `nodeEntity`) or `S3`
(`s3://bucket/prefix`, `nodeEntity == null`, N attached nodes in `directory_node` / `attachedNodes`).
Rows of an S3 directory keep `s3://bucket/key` in the same `path` column, so the string-based path
parsers and `(directory, path)` uniqueness are unchanged. Rules:

- **Never `Path.of(entity.getPath())` in a handler.** Go through the seams: `ObjectStoreRegistry`
  (one `S3ObjectStore` per `app.ister.s3.connections[n]`), `FileAccess` (stat/open/delete by
  directory + path), `LocalCopy` (LRU-cached download for anything that needs a real file: zip,
  PDFBox), `MediaFileInputResolver.resolve(mf)` for every ffmpeg/ffprobe input.
- **Every derived-file writer uses `CacheDirectoryResolver.store()`/`storeFor(dir)`** (`CacheStore`):
  with `app.ister.server.cache-s3-connection` set that is the cluster-shared `<cluster>-s3-cache`
  directory, otherwise the node's `<node>-cache-directory`. Stored paths are always
  `directory.path + "/" + key` for both kinds.
- **Writing INTO a library directory goes through `LibraryWriteStore`** (`LibraryWriteStoreResolver`,
  the write counterpart of `FileAccess`): LOCAL stages chunks in `<root>/.ister-upload/<session>/`
  (dot-prefixed, so both scan walkers skip it) and completes with an atomic move; S3 is one
  multipart upload per file, a part per chunk. Only the node that owns the directory (LOCAL) or
  has its connection (S3) gets a store; `servingNode(dir)` names the node a client must talk to.
  Client-supplied library paths go through `LibraryPathValidator`, never `SafeFilename` (which
  rejects spaces and parentheses).
- Queue subscription stays **config-derived** (`OwnDirectoriesProperties` names): listing an S3
  directory in `app.ister.disk.directories[n]` (with `s3-connection` + `prefix`, no `path`) is
  what attaches a node. `StartupTasks` creates the directory or attaches to it; a mismatching
  bucket/prefix for the same name is fatal. `HandleNewDirectoriesScanRequested` guards a scan with
  `DirectoryRepository.tryLockDirectoryScan` (advisory lock).
- `MediaFileInputResolver.remoteNode(mf)`: the owner of a LOCAL directory, or any attached node of an
  S3 directory this node has no connection for; an attached node reads S3 files through its own
  `/mediaFile/{id}/download` over `app.ister.server.self-url` (loopback; its default includes
  `server.servlet.context-path`, without which every ffprobe of an S3 file is a 404), or presigned URLs with
  `app.ister.s3.ffmpeg-direct`. `FileController` proxies S3 objects with `Range`; the body must be
  an `InputStreamResource` with the 206 set by us (Spring's own range handling skips the stream).
- Shared HLS tmp (`app.ister.server.tmp-s3-connection`, `TmpStoreProvider`/`S3TmpStore`): encoding
  stays local; `HlsService` publishes stable segments/playlists/done markers to `tmp/{mediaFileId}/`
  and reads them through into the local tmp dir on a miss. Transcode DTOs carry `requestingNodeUrl`
  for the no-shared-tmp case (S3 file requested on node A, transcoded on node B → pushed to A).
- Tests: `FakeObjectStore` + `CacheStoreMocks` (disk tests); Garage via Testcontainers
  (`GarageContainer`, a core `testFixtures` class; MinIO no longer publishes public images) in
  `S3ObjectStoreIntegrationTest` and `S3LibraryScanIntegrationTest`. Any S3 client talking to it
  needs checksums `WHEN_REQUIRED`, as `S3ObjectStore` has. `TmpStoreProvider` has two constructors: the Spring one is
  `@Autowired` (AOT needs that). See `doc/admin/en/10-object-storage.md`.

## Architecture: HLS Transcoding (transcoder module)

Streaming is HLS. `HlsService` + `HlsTranscodeService` coordinate playlist building and FFmpeg.

- **Playlists are generated up-front; segments are produced lazily.** A `GET .../master.m3u8` cache-miss sends `TRANSCODE_REQUESTED`; `HandleTranscodeRequested` → `generateAllPlaylists` writes master + per-stream `.m3u8` to `tmpDir/{mediaFileId}/`, and the HTTP thread polls until they exist.
- **Continuous FFmpeg passes, never one process per segment** (`-f segment -segment_times`, so the encoder never resets PTS), **and a pass may begin at any segment** ("range pass", key `<rendition>@<startSegment>`). `SeekRecipe` holds the arguments that make a pass from segment `k` write exactly the segments a pass from zero would (packet-for-packet, proven by `HlsSeekPassFfmpegTest` on the real ffmpeg): `-segment_times` relative to the first written packet, `-ss`/`-initial_offset`, `avoid_negative_ts=disabled` on BOTH muxers, and for AAC a decode start on the encoder's 1024-sample grid with a throwaway warm-up segment. Never change those arguments without that test. Three guards: **ffmpeg >= 9** (`Jaffree.ffmpegMajorVersion`; `FfmpegVersionGuard` in core makes the server **refuse to start** on an older or unidentifiable one, with a message naming the version — both Dockerfiles are Fedora for that reason. `FFMPEG_VERSION_CHECK=false` starts it anyway with every pass from zero; the Ubuntu CI build job sets that for its Spring context tests, and the job `transcoder-ffmpeg` runs the seek tests on Fedora's ffmpeg with `ISTER_REQUIRE_SEEK_TESTS`), **`isSeekable`** (mkv/webm/mp4 starting at zero, audio starting in the first segment; the verdict travels in the stream playlist as `#EXT-X-ISTER-SEEK:1`), and **self-verification** of each pass's first segment (mismatch → `legacy_timing` marker, segments wiped, from-zero passes). Config: `seek-start` = `all|video|off`, `seek-wait-seconds`.
- **An ffprobe that seeks (`-read_intervals` halfway a file) must not carry `-select_streams`**: ffprobe discards the deselected video stream and a Matroska file can then not be seeked in, so the probe reads the whole file (the 503 storm of 2026-12-22). `FfprobeService.executeSeeking` reads every stream, filters on `stream_index` and stops after `seek-probe-timeout-ms`. A duplicate `TRANSCODE_REQUESTED` for a master playlist that is being generated is dropped (`mastersInGeneration`), never queued behind it.
- **A pass writes into its own `.pass-<uuid>/` work dir** (`PassWorkDir`) and a segment is moved into the cache dir atomically once ffmpeg opened the next one: **a file in the cache dir is always whole** (there is no stability window any more; `/transcode/upload` and the shared-tmp read-through also write via temp + move). A segment is never overwritten; a pass stops at an existing segment, at the start of another running pass, or at the end of its range. A rendition gets its `done_` marker when every segment its playlist lists exists, whichever passes wrote them; only a pass that ran to the end of the file may trim a playlist.
- **The requester decides** (`HlsService.segmentOrWait` + `RangePlanner`, one per rendition): serve if present, wait if the nearest pass below will be there within `seek-wait-seconds` (speed measured from arriving segments, so it works the same for local, helper and other-node passes), else request `[k, next existing)`. `HlsTranscodeService.touchDemand` + `ABANDON_MS` stop an interactive pass whose viewer moved to another part of the file. `ViewerDemand` stops one whose viewer left (`idle-stop-seconds`; the player's `endPlayback` mutation or the 60 s heartbeat timeout ends the session), paused too long (`pause-stop-seconds`) or is `max-lead-seconds` behind it, and one of a rendition a player only opened (no more than two segments next to each other asked for: mpv reads segment 0 of every rendition of the master and already asks for segment 1) 30 s of media on; `HlsService.lookAhead` has the next stretch started before the viewer reaches the end of what is there. Evidence of a viewer = a playback session for the media file (`PlaybackSessionRegistry.viewersOf`, every node) or a local segment request; a node with neither leaves the pass alone. Only seekable, non-background passes are stopped this way. Pre-transcode starts at the viewer's resume position (`PreTranscodeTarget.resumeMilliseconds`) and fills the part before it afterwards.
- The grid of a local Matroska file comes from its **Cues** (`FfprobeService.cueVideoTiming`: `mkvextract` + one FFprobe that spot-checks them and reads the head and tail), not from reading every video packet (nine minutes for 74 GB); anything that does not hold up falls back to the packet scan (`scanVideoTiming`). The two can give different grids, so a file whose stream playlists are already out without a stored grid keeps the packet scan. The result is persisted (`media_file_keyframe_grid`, V56, `KeyframeGridStore`, keyed by media file + file size). Bumping `HlsPlaylistBuilder.GRID_TAG` makes `HlsService.retireOlderGeneration` delete the old generation's segments before the new playlist is written.
- **Concurrency is bounded:** `transcodeExecutor` (fixed 4 threads) + `concurrentFileSlots` semaphore (`max-concurrent-files`, default 2). An interactive pass that copies its stream runs on the unbounded `copyExecutor` instead (`HlsTranscodeService.copiesItsStream`), so the copied video never queues behind encodes. A pass holds a thread for the whole file duration. Pre-transcoding (`startAllPasses`, triggered by `PRE_TRANSCODE_RECENTLY_WATCHED`) competes for the same pool — beware of starving interactive playback.
- **Burned-in subtitles are a last resort, never a default** (`BurnIn`, `master.m3u8?burnSubtitle=<streamId>`): for a player that can show neither the WebVTT/SRT renditions nor the sprite sheets. A full encode per subtitle and quality, 720p/480p only (COPY cannot be filtered), never pre-transcoded or prefetched; no property (runtime check of the FFmpeg filters, `BurnInSupport`). The rendition is an ordinary re-encoded one under the label `720p-burn-<streamId>` — **no underscore in a label**, segment names are split on those. Text goes through libass from `burn_{streamId}.mkv` (stream + font attachments copied out once, so ASS styling survives; both images ship fontconfig + Noto Sans), bitmap is an `overlay` of the source's own stream; both filter in system memory (`HardwareAccel.softwareScaleFilter`). A range pass corrects the clock around libass with `setpts ± round(seek/TB)`; never change those filters without `HlsBurnInFfmpegTest`. Do not make Ister's own players depend on it, and keep the docs saying so (`doc/architecture/en/04-transcoding.md`).
- **Sound for a television** (`MasterRequest`, `HlsPlaylistBuilder.AudioGroup`): `convertAudio=true&convertAudioTo=ac3` gives the group `audio-ac3`, in which AAC/MP3/AC-3 stay a copy and the rest becomes AC-3 with its channels; `fmp4Audio=true` serves copied E-AC-3 as `stream_audio_<n>_fmp4` (needs `delay_moov`: the MP4 muxer cannot describe E-AC-3 before its first packet); `defaultAudio=<streamId>` picks the `DEFAULT=YES` track and the `CODECS`. The app recognises an older server by the group and playlist names, so those are an interface. `AudioQuality.BESIDE_VIDEO` is what pairs with `VideoQuality`, never `values()`.
- **Bitmap subtitles (PGS/VobSub) are never OCR'd, and burned in only on that explicit request:** `HlsBitmapSubtitleService` copies the packets out (one ffmpeg run for all streams, nothing decoded) and the pure-Java parsers in `transcoder/.../bitmapsub/` turn them into `bsub_{streamId}.json` + PNG sprite sheets in the tmp dir, lazily (`GET /hls/{id}/bsub_…`, warmed at playlist pre-generation). The player draws them in its own overlay. Cue times are raw (no `SUBTITLE_OFFSET_MS`). `PngEncoder` is hand-written on purpose: no AWT/ImageIO in the native image.
- **Multi-node:** for a remote file the transcode runs on the owner node; a watcher thread uploads each stable segment to the requesting node via `POST /transcode/upload/{id}/{fileName}` (`FileController`). `resolveInputPath` feeds FFmpeg a tokenized `…/download` URL when the file is remote.
- **Pre-transcoding is narrowed by the users' settings** (`PassFilter`): only audio streams in a preferred language (`user_settings.preferred_audio_languages`, merged over the users that pulled the file in; falls back to `app.ister.languages`) and only video variants up to `max_video_height`. It never produces the 64k audio bitrate — `HlsPlaylistBuilder` folds that group into 192k, so no master playlist ever references it. Interactive playback is unfiltered (`PassFilter.none()`): it must be able to serve any track a player asks for, and starts passes lazily anyway. A finished background pass pulls in the next pending pass of the same file, otherwise a dropped (budget-exhausted) pass would wait for the next pre-transcode cycle.

## Architecture: Photos (`PHOTO` libraries)

Full reference: `doc/architecture/en/10-photos.md`, operator view `doc/admin/en/12-photos.md`.

- **Access is per photo, not per library, and admins get no bypass** (`PhotoAccessService`): a
  photo is visible to the owner of its `PhotoRootEntity` (a top-level folder; `albums/<name>`
  counts as one level), to everybody with library access when the root is `visibleToAll`, and to
  the members of every album it is in. `PhotoQueryService` carries the same rules **in its SQL**
  — never filter a photo list afterwards. `MediaAccessEnforcementFilter` has a branch for
  `/photo/{id}` and one for photo-library videos on `/hls/{mediaFileId}`: without the latter such
  a media file resolves no library and would pass the filter for every user.
- **Nothing photo-related goes through ImageIO for the original**: `exiftool` (metadata) and
  `vipsthumbnail` (decode to the stored preview JPEG) run as separate processes
  (`disk/.../photos/`), because the native image has no HEIC/RAW/EXIF support. Thumbnails are cut
  from the preview by the existing `ImageThumbnailCache`. Both tools are in both Dockerfiles and
  in the CI build job; a test that needs them must `assumeTrue` they exist.
- `PhotoScanner.register` is the single way a photo row comes to be (scan *and* finished upload);
  it creates the row from the path only and queues `PHOTO_FILE_FOUND`. A video also gets a
  `MediaFileEntity` (`photoAssetEntityId`) + `MEDIA_FILE_FOUND`, which is all HLS needs.
- **The timeline is month buckets** (`photoTimelineBuckets` + `photoTimeline(month)`), not
  page/size: do not add offset pagination over photo lists.
- **User uploads** (`/photo-upload/**`, `PhotoUploadService`) are one file per upload, keyed by
  SHA-256, verified against that hash at `complete` before the photo is registered; the phone's
  "free up space" trusts only `verify`. They authenticate with the login or with a per-device
  **backup token** (`StreamTokenEntity.backup`), which `StreamTokenAuthenticationFilter` accepts
  on `/photo-upload/` only. They stage in `.ister-upload/<uploadId>/` next to admin sessions;
  `UploadCleanupScheduler` must keep knowing both.
- **A photo file is deleted in exactly one place**: `PhotoMaintenanceScheduler.purge`, on the
  node that can write the directory. Trash and "empty trash" only set `trashedAt` /
  `purgeRequested`.
- The geocoder (`app.ister.photos.geocoder.url`, Photon/HomeMaps) and the map tile URL are
  optional; an unreachable geocoder must never dead-letter (`placeLookupAt` stays null and the
  daily backfill retries).

## Architecture: Continue Watching (the `recentlyWatched` query)

The continue-watching list is **precomputed**, not derived on read. `continue_watching` (V20) holds one row
per user per container — show / movie / book / podcast episode (`group_id`) — pointing at the item to resume
with. `ContinueWatchingService` (database module) owns it:

- **Incremental:** `onWatchStatusChanged(watchStatus)` is called *inside the transaction* of every watch-status
  write (`PlayQueueService.updateWatchStatus`, `BookController.updateReadingProgress`,
  `ReadingProgressController`). An unfinished item resumes itself; a finished one hands over to the next
  unwatched episode/chapter, found with a single indexed query (`EpisodeRepository.findNextUnwatchedEpisodeId`,
  `ChapterRepository.findNextUnfinishedChapterId`) — never by loading a whole show. **Any new code path that
  writes a `WatchStatusEntity` must call this**, or the list goes stale until the nightly rebuild.
- **All target columns NULL** means "nothing left to continue with". The row deliberately survives: when the
  scanner later adds an episode, `recomputeForShow` (called from `ScannerHelperService.getOrCreateEpisode`)
  makes that new episode the target and the show reappears in the list.
- **Self-healing:** `ContinueWatchingRebuildScheduler` (worker) queues `CONTINUE_WATCHING_REBUILD_REQUESTED`
  per user nightly, and once at startup while the table is empty (the backfill after V20). `rebuildForUser`
  throws the user's rows away and recomputes them from `watch_status_entity`, which also prunes entries whose
  media is gone.
- Writes go through a native `INSERT … ON CONFLICT DO UPDATE` upsert (`ContinueWatchingRepository.upsert`):
  two concurrent heartbeats of one user must not fail on a unique-constraint race. `last_watched` only moves
  forward (`GREATEST`).
- `PreTranscodeService` reads the same table — the entries *are* the "what will they play next" set — instead
  of walking the watch history itself.

## Architecture: Live Status & Remote Playback (`core/.../status/`)

Separate from the work queues, every node publishes its state to a **fanout exchange** (`StatusExchangeConfig`)
that each node consumes on its own anonymous queue (`StatusEventListener`), so cluster state converges
everywhere and any node can answer a subscription. Producers: `NodeActivityPublisher` (heartbeat),
`QueueDepthPoller` (RabbitMQ queue depths), `ProcessingActivityAdvice` (an AOP advice reporting which handler
is busy), `RecentFailuresBuffer`, and `PlaybackStatusService` (client heartbeats → `PlaybackSessionRegistry`,
expired by `PlaybackSessionSweeper`).

`ServerStatusBroadcaster` bridges the registries to GraphQL websocket subscriptions:
`serverActivity` and `nowPlaying` (`ServerStatusController`) and `playbackCommands(playQueueId)`
(`PlaybackCommandController` — party-mode remote control: PLAY/PAUSE/NEXT/SEEK/SKIP_TO_ITEM/QUEUE_CHANGED).

Two invariants worth knowing before touching this: the activity and now-playing sinks are **replay-latest**
(a new subscriber must get current state at once, and an emit from a RabbitMQ listener thread must never
block), while the command sink is deliberately **best-effort, non-replaying** — a re-subscriber replaying the
last command would re-execute it. Handlers here do **no database access**: RabbitMQ listener threads have no
Hibernate session.

## Scheduled Jobs

Roughly a dozen `@Scheduled` beans; the ones with operational consequences:

- `CacheCleanupScheduler` (disk) + `TmpTranscodeCleanupScheduler` (transcoder) — daily zombie sweep of the
  image cache and transcode tmp dirs, deleting files no DB row references (and expiring podcast downloads).
  **`app.ister.server.cache-cleanup.dry-run` defaults to `true`**, so it only logs until switched off.
- `MissingFilesCheck` (disk, weekly, `app.ister.server.missing-files-check.cron`) — reports rows
  of a library directory whose file is gone into `maintenance_run`; it deletes nothing.
- `UploadCleanupScheduler` (disk, hourly) — expires admin uploads that received nothing for
  `app.ister.upload.session-idle-timeout` (24h) and removes their staged bytes / multipart uploads.
- `PreTranscodeScheduler` (every 15 min) and `ContinueWatchingRebuildScheduler` (nightly) — see above.
- `PodcastRefreshScheduler` (hourly), `StreamTokenService` (expiry sweep), `NodeTokenManager` (multi-node
  token refresh).

A job that fans work out for the whole cluster (the continue-watching rebuild, the podcast refresh) must
not queue it once per node: it claims a run with `ScheduledJobClaimService.claim(name, interval)` (core;
one upsert on `scheduled_job_run`, V52) and skips when another node already did. Per-node sweeps use the
transaction-scoped advisory locks (`tryLockDirectoryScan`) instead.

## Startup Initialization

`disk/.../StartupTasks` handles `ContextRefreshedEvent` to:
- Create/update `NodeEntity`, `LibraryEntity`, `DirectoryEntity` from config properties
- Create cache directories on disk
- Validate multi-node configuration

Libraries and directories are configured in `disk/src/main/resources/disk.yaml` (or via env vars).

## Key Configuration

**Config is YAML**, one file per module, imported by `server/src/main/resources/application.yaml` in this
order (later imports win): `git.properties` (generated, stays `.properties`), `core.yaml`, `disk.yaml`,
`transcoder.yaml`, `search.yaml`. Conventions (also in the header of `core.yaml`): quote every value that
contains `${...}`; an intentionally empty value is `""`; dotted map keys (logger names) go in `[brackets]`;
Hibernate/springdoc key segments stay verbatim; the env-var names inside the placeholders
(`CACHE_DIR`, `DB_HOST`, `OIDC_URL`, …) are an interface used by the Helm chart and docker-compose — never
rename them. `@TestPropertySource(locations=…)` cannot read YAML: tests that need a key set it inline with
`properties = "…"`. The Helm chart (`../chart`, `server.config` in `values.yaml`) pins a copy of the tunable
defaults. Its `ci/config-sync.py` mirrors a changed default of an already pinned key automatically
(nightly, after Renovate bumps the server tag) and CI there blocks on a key the server dropped; a
**new** key is only reported there, so when you add a property decide in the chart whether it is a
tunable (add to `server.config`) or chart-derived (env var in the templates + `CHART_MANAGED`).

Essential runtime config:
- PostgreSQL: `spring.datasource.url` (default: localhost/ister)
- RabbitMQ: `spring.rabbitmq.*` (default: localhost, user/password)
- FFmpeg binary paths, cache/temp directories
- TMDB API key: `app.ister.server.tmdb.api-key`
- Supported languages (app-wide): `app.ister.languages` / `ISTER_LANGUAGES` (ISO-639-1 tags, default `en,nl`) — drives TMDB fetch + search indexing, see README "Languages"
- OAuth2/OIDC: `OIDC_URL` env var
- External metadata endpoints: every base URL the workers call (TMDB api + image host, MusicBrainz,
  Cover Art Archive, Commons, Open Library + covers, Wikidata, the Wikipedia summary template,
  iTunes) is a property with the real service as default — see README "Configuration". Keep new
  external calls behind such a property: the chart's e2e serves them all from one WireMock pod and
  fails on any dead-lettered event, so a hardcoded URL breaks that CI.
- Docker images: `docker-publish.yml` tags every main push with the gradle project version
  (e.g. `1.1.1-SNAPSHOT`, greppable from build.gradle) next to `main`; server and migrations get
  the same tag so downstream pins stay in lockstep. Releases get clean semver tags via release.yml.

Config is bound through `@ConfigurationProperties` classes, not scattered `@Value`s: `LanguageProperties`,
`AppIsterServerConfig` (disk), `WorkerDiskConfig`, `OwnDirectoriesProperties`/`HelperProperties`/`TranscoderDisksConfig` (core, deprecated alias),
`TypesenseProperties`. Machine-local overrides go in gitignored `*-local.yaml` (e.g.
`core/src/main/resources/core-local.yaml`); `bootRun` forces `spring.profiles.active=local`. Spring only picks
up the profile variant with the same extension as the import, so a leftover `core-local.properties` is
silently ignored — convert it to `core-local.yaml` (it holds a real TMDB token; never track it).

**Local dev credentials** (docker-compose-local.yml): DB = ister/ister, RabbitMQ = user/password

Game-specific storage rules: save snapshots and achievement icons live in the cache store and are
referenced by `game_save_entity` / `image_entity` rows (the cache cleanup keeps them); the one
unreferenced cache file is the Ludusavi manifest, whitelisted by path in `CacheCleanupScheduler`.

**GraalVM native image is the production artifact**, which constrains how you write code:
- Never use `@ConditionalOnProperty` for a runtime-toggleable feature — bean conditions are frozen at
  native-image build time, so the bean is baked out of the prod image. Check the flag inside the bean instead
  (see the Typesense note above).
- Reflection/resource hints are hand-maintained per module under `src/main/resources/META-INF/native-image/`.
  A YAML config file imported via `spring.config.import` needs an entry in its module's `resource-config.json`
  (pattern `<module>.*\\.yaml`).
- `hibernate.ddl-auto=validate` in prod: an entity change without a matching Flyway migration fails startup.
- Never read a socket on a virtual thread: GraalVM's virtual-thread poller can leave such a read parked for
  its whole timeout (oracle/graal #13787), and Tomcat, the RabbitMQ listeners and the schedulers all run on
  virtual threads. Outgoing HTTP goes through `core/.../http/JdkHttpClients` (java.net.http; also the JWKS
  fetch via `JwkSetHttpClientConfig`, the TMDB HTTP service client via `TmdbClientConfig`, Boot's `RestClient.Builder` via
  `spring.http.clients.imperative.factory=jdk`), never `SimpleClientHttpRequestFactory`, `URLConnection` or a
  bare `RestClient.builder()` (which picks Apache HttpClient, on the classpath through the AWS SDK).

## API Surface

- **REST**: controllers under `api/` for movies, shows, episodes, seasons, music (person/album/track), books,
  podcasts, credits, scanner, libraries/directories, play queue, watch status, reading progress, per-user
  ratings (`RatingController`), user settings, stream tokens, server info/status. Errors are mapped centrally
  in `api/.../error/` (`RestExceptionHandler`, `GraphQlExceptionResolver`).
- **Admin upload** (`disk/.../upload/`, REST `/library-upload/**`): directory picker → preview →
  resumable chunked session. It is REST in `disk` on purpose: the path parsers live there, `api` does
  not depend on `disk`, and no module but `api` hosts GraphQL. The preview asks the REAL scanners
  (`Scanners.analyzableBy`, shared with `ScanEntryDispatcher` and `FileScanRequestedHandle`) plus
  `DirectoryPruner`, so it cannot drift from the scan. Chunks are "short tx → stream → short tx",
  never a transaction across the transfer. LOCAL chunks are not fsynced (one `force` at `complete`,
  before the atomic move): the page cache survives a JVM restart, and after a power loss
  `UploadSessionService.reconcileStaged` lowers `receivedBytes` to the last whole chunk really on
  disk (`LibraryWriteStore.stagedBytes`) — on the chunk grid, because the client resumes on it and
  an off-grid `receivedBytes` would 409 forever. A finished new file is one `FILE_SCAN_REQUESTED`; a
  REPLACED file gets its `*_FILE_FOUND` event published directly (`UploadedFilePublisher`), because
  the scanners stop at an existing row. Bearer JWT + `hasRole('admin')` only, never stream tokens;
  GET/POST only (`MvcConfig` CORS allows nothing else, the web player is cross-origin). See
  `doc/admin/en/11-uploading-media.md`.
- **Admin diagnostics** (all `hasRole('admin')`, operator view `doc/admin/en/13-diagnostics.md`):
  dead letters (`DeadLetterService`: `deadLetters`, `replayDeadLetters(filter)`,
  `discardDeadLetters(filter)` — they stay in RabbitMQ, identified by the
  `x-ister-dead-letter-id` header the recoverer stamps), path diagnosis (`GET
  /admin/diagnostics/path`, REST in `disk` because it asks the real scanners), `transcodeState`
  plus pass progress/capacity/ended passes in `serverActivity`, `republishEvent`
  (`EventRepublishService.Kind` is the whitelist), node facts (version, ffmpeg, Hikari pool) +
  `GET /admin/config` (`EffectiveConfigService`, **every new secret-like key must match its
  mask**) + `scheduledJobRuns`, and `consistencyReport` / `maintenanceRuns`
  (`maintenance_run`, V57: `CacheCleanupScheduler` and the report-only `MissingFilesCheck`
  record their outcome through `MaintenanceRunService`). Two rules: a status DTO only ever
  **gains fields** (no new status message type: `StatusEventListener` has no default handler,
  so an older node would dead-letter it during a rolling upgrade), and a diagnostic never
  repairs by itself — it reports, the admin decides.
- **GraphQL**: Schema at `api/src/main/resources/graphql/schema.graphqls`; GraphQL IDE enabled in dev.
  Queries/mutations **and** the websocket subscriptions described above.
- **Auth**: OAuth2 JWT via Spring Security Resource Server (Keycloak-compatible OIDC). HLS segment/playlist
  requests can also authenticate via a short-lived `?token=` stream token (`StreamTokenAuthenticationFilter`),
  which is injected into playlist URIs server-side. The client's epub reader uses the same mechanism (plus a
  cookie fallback for browser-loaded epub subresources).

Metadata providers live in `worker/.../events/`: TMDB (film/tv), MusicBrainz (music), Open Library (books),
and Wikipedia/Wikidata (`WikipediaService` — multilingual person bios + portraits). HTTP clients for them are
centralized in `worker/.../http/MetadataRestClients`.

## Testing Notes

- Unit tests use JUnit 5 + Mockito (Mockito runs as a `-javaagent`, wired in the root `build.gradle`)
- `jimfs` (in-memory filesystem) used in disk/file-path tests
- ffmpeg must be on `PATH` — transcoder tests shell out to it, and CI installs it before `./gradlew build`
- Integration tests are **not** a separate source set or task: they run under `test`, are named
  `*IntegrationTest`, and use Testcontainers PostgreSQL. They are annotated
  `@Testcontainers(disabledWithoutDocker = true)`, so **they silently skip when no container runtime is
  reachable** — a green `./gradlew test` does not mean they ran. Locally:
  ```bash
  systemctl --user start podman.socket
  DOCKER_HOST=unix:///run/user/$UID/podman/podman.sock ./gradlew test
  ```
- `contract/` is a black-box suite (Python, no dependencies; two nodes in containers) that describes the
  server for clients and for a possible rewrite. A new GraphQL operation or REST path needs an entry in
  `contract/access.json` (`contract/run.py check`, no server needed) and a test there; a change in what a
  scan yields changes `contract/golden/scan.json`. Keep the suite free of anything that knows the
  implementation. See `contract/README.md`
- SonarCloud + Jacoco run in CI (`./gradlew build check jacocoTestReport sonar`); there is no separate linter
  or formatter. SonarCloud reads the **aggregated** report of the root `jacocoTestReport`
  (`build/reports/jacoco/test/jacocoTestReport.xml`: all modules' tests over all modules' classes), so
  the server module's integration tests count for the modules they exercise. The build job on Ubuntu
  cannot run the tests that need FFmpeg 9, so the `transcoder-ffmpeg` job (Fedora) uploads its
  `test.exec` and the build job, which runs after it, puts it in `build/jacoco-extra/` for the
  same report
