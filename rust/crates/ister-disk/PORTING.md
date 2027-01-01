# ister-disk: what was ported

Java source: `disk/src/main/java/app/ister/disk/` (plus three helpers it leans on from `core` and
`database`). Tests: `disk/src/test/java/app/ister/disk/`.

Two passes. The first holds everything that decides **what a path or a file is** without the
database or RabbitMQ (the tables under "Ported: paths and files"). The second writes the rows,
consumes and sends the events, runs the outside processes and keeps the cache clean (under
"Ported: rows, events and upkeep"). Serving HTTP, the upload sessions and `StartupTasks` are not here.
750 tests, `cargo test -p ister-disk` (with the test services of `dev/test-services.sh`; without
them the database tests return early).

## Ported: paths and files

| Java | Rust |
|---|---|
| `scanner/PathObject` (movie/show/season/episode, multi-episode files) | `scanner::PathObject` (`scanner/path_object.rs`) |
| `scanner/MusicPathObject` | `scanner::MusicPathObject` (`scanner/music_path.rs`) |
| `scanner/BookPathObject` | `scanner::BookPathObject` (`scanner/book_path.rs`) |
| `scanner/ComicPathObject` | `scanner::ComicPathObject` (`scanner/comic_path.rs`) |
| `scanner/ComicFileNameParser` (+ `ComicName`) | `scanner::comic_file_name::{parse, ComicName}` |
| `scanner/GamePathObject` | `scanner::GamePathObject` (`scanner/game_path.rs`) |
| `scanner/ArtistTagParser` (+ `Credits`) | `scanner::artist_tag` |
| `scanner/steam/VdfParser` | `scanner::vdf` |
| `scanner/DirectoryPruner` | `scanner::should_descend` (`scanner/pruner.rs`) |
| `scanner/ScanEntry` | `scanner::ScanEntry` |
| `scanner/AnalyzerSimpleFileVisitor` + `LibraryScanner`: the walk itself (symlinks followed, pruning, unreadable entries skipped) | `scanner::walk_local` |
| `scanner/Scanners` (`forLibrary`, `directoryScoped`, `analyzableBy`) | `scanner::scanners::{for_library, directory_scoped, analyzable_by}` |
| `scanner/scanners/Scanner` + the `analyzable` overloads of all nine scanners | `ScannerKind::{analyzable, analyzable_by_path, analyzable_in}` |
| `scanner/scanners/{MediaFile,Image,Nfo,Subtitle,Audio,Epub,Comic,Game,Photo}Scanner.analyze`: the parsing half | `ScannerKind::find` → `Found` |
| `ImageScanner.getImageType`, its sibling-audio extension list | `scanners::{image_type, is_sibling_audio, SIBLING_AUDIO_EXTENSIONS}` |
| `GameScanner`: reading the Steam manifest | `games::{steam_manifest, SteamManifest}` |
| `scanner/enums/{DirType,FileType}` | `types::{DirType, FileType}` |
| `events/subtitlefilefound/SubtitleFilePathParser` | `subtitle_path` |
| `nfo/Parser`, `ShowNfo`, `EpisodeNfo`, `MovieNfo`, `ArtistNfo`, `AlbumNfo`, `DateAdapter` (reading) | `nfo::{parse_show, parse_episode, parse_movie, parse_artist, parse_album, parse_file}` + the structs |
| `nfo/SeriesIndexParser` | `nfo::series_index` |
| `epub/EpubParser`, `EpubInfo` | `epub::{parse, read_entry, parse_opf, normalize_isbn, parse_clock_value, EpubInfo}` |
| `events/comicfilefound/CbzParser` | `comic::{pages, pages_of, comic_info, read_entry, natural_compare}` |
| `events/comicfilefound/ComicInfoXml` | `comic::ComicInfoXml` |
| `HandleComicFileFound`: cover = first page, `extensionOf` | `comic::{cover_page, cover_extension}` |
| `games/GameTreeLister` (`TreeFile`, `TreeStats`, local listing, the filtering/sorting of an S3 listing, `stats`, local `isNonEmptyDirectory`) | `games::{TreeFile, TreeStats, list_local, tree_from_objects, stats, is_local_directory}` |
| `photos/ExifToolReader` (arguments + `parse`, `parseDate`, `parseOffset`, `exposure`), `PhotoMetadata` | `photos::exif` |
| `upload/UploadPreviewService` (placing, scanner verdicts, game trees through their marker, recognition, roots and levels, totals) | `upload::{plan, PreviewPlan::finish, require_uploadable, base_path, will_upload, recognise, first_pruned_ancestor, is_game_tree_file, relative_to}` |
| `upload/UploadDtos`: `Entry`, `PlanRequest`, `PreviewStatus`, `IgnoreReason`, `Recognition`, `PreviewEntry`, `PreviewRoot`, `PreviewResponse` | `upload::*` (same JSON: camelCase, nulls left out where Java does) |
| `database`: `photos/PhotoPaths` | `photos::paths` |
| `database`: enums `LibraryType`, `ImageType`, `PathFileType`, `PhotoKind`, `GameForm`, `GamePlatform` (folder names, entry/companion extensions) | `types` |
| `core`: `storage/PathStrings` | `path_strings` |
| `core`: `utils/LibraryPathValidator` | `library_path` |

Tests ported (same inputs, same expected values): `PathObjectTest`, `MusicPathObjectTest`,
`BookPathObjectTest`, `ComicPathObjectTest`, `ComicFileNameParserTest`, `GamePathObjectTest`,
`ArtistTagParserTest`, `VdfParserTest`, `SubtitleFilePathParserTest`, `nfo/ParserTest` (fixtures
copied to `tests/fixtures/nfo/`), `DateAdapterTest` (reading), `SeriesIndexParserTest`,
`EpubParserTest`, `CbzParserTest`, `GameTreeListerTest`, `ExifToolReaderTest`,
`UploadPreviewServiceTest`, `PhotoPathsTest`, `LibraryPathValidatorTest`, `PathStringsTest` (the
functions used here), the pruning tests of `ScannerSimpleFileVisitorTest`, and of
`{Audio,Epub,Nfo,Subtitle,MediaFile,Image,Game,Photo}ScannerTest` every `analyzable` test plus,
for each `analyze` test, the lookups it expects (`getOrCreate…` arguments → the identities in
`Found`). The Steam cases of `GameScannerTest` are tests of `games::steam_manifest`.
`tests/contract_tree.rs` runs the scanners over the tree of `contract/harness/media.py` and
checks what `contract/golden/scan.json` shows.

## Ported: rows, events and upkeep

Wiring: `ister_disk::listeners(&DiskDeps) -> Vec<Listener>` and
`ister_disk::schedule(&DiskDeps, &mut Scheduler) -> Result<(), String>`;
`DiskDeps::from_config(config, pool, sender, registry, tokens)` builds what they need.

| Java | Rust |
|---|---|
| `scanner/ScannedCache` | `scan::ScannedCache` (`scan/cache.rs`) |
| `scanner/LibraryScanner`, `S3LibraryScanner`, `ScanEntryDispatcher`, `AnalyzerSimpleFileVisitor` (the cache decisions, `FILE_SCAN_REQUESTED`) | `scan::library::scan_directory` |
| `scanner/DirectoryFileLister` | `scan::library::list_shallow` |
| `scanner/AlbumFolderNames` | `scan::album_folder_names::correct` |
| `scanner/UnfinishedAnalysis` | `scan::unfinished::request_again` |
| `scanner/ScannersConfig` | nothing to port: the scanners are one enum |
| the nine scanners' `analyze`: rows, backfills, events after commit; `PhotoScanner.register`/`rootFor`; `GameTreeLister` on S3, the Steam install-dir check | `scan::persist` (`analyze`, `register_photo`, `photo_root`, `tree_stats`) |
| `events/newdirectoriesscanrequested/HandleNewDirectoriesScanRequested` | `scan::NewDirectoriesScanRequestedHandler` |
| `events/filescanrequested/FileScanRequestedHandle` | `scan::FileScanRequestedHandler` |
| `events/mediafilefound/HandleMediaFileFound` | `media/found.rs` (`MediaFileFoundHandler`, `Analysis`) |
| `events/mediafilefound/MediaFileFoundCheckForStreams` | `media/streams.rs` (and the part audio needs in `audio/probe.rs`) |
| `events/mediafilefound/MediaFileFoundGetDuration` | `media/duration.rs`, `audio::probe::duration_by_decoding` |
| `events/mediafilefound/MediaFileFoundDetectCrop` | `media/crop.rs` |
| `events/mediafilefound/MediaFileFoundCreateBackground` | `media/background.rs` |
| `events/mediafilefound/MediaFileFoundEpisodeBoundaries` | `media/boundaries.rs` |
| `events/subtitlefilefound/HandleSubtitleFileFound`, `SidecarSubtitleLinker` | `media/subtitle.rs`, `media/sidecar.rs` |
| `events/analyzedata/HandleAnalyzeDataDisk` | `media/analyze.rs` (`AnalyzeDataHandler`) |
| `events/pretranscode/HandlePreTranscodeRecentlyWatched` | `media/pre_transcode.rs` |
| `events/audiofilefound/HandleAudioFileFound` | `audio/file_found.rs`, `audio/track.rs`, `audio/tags.rs` |
| `events/audiofilefound/AudioFileFoundExtractCoverArt` | `audio::file_found::extract_cover` |
| `events/albumfound/HandleAlbumFound`, `events/personfound/HandlePersonFound` | `audio/folder.rs` |
| `events/imagefound/HandleImageFound` | `found/image.rs` |
| `events/updateimagesrequested/HandleUpdateImagesRequested`, `BlurHashChunkProcessor` | `found/update_images.rs`; the encoder (`io.trbl.blurhash`, 4x4) and the downscale are `blurhash.rs` |
| `events/nfofilefound/HandleNfoFileFound` | `found/nfo.rs`, `found/metadata.rs` |
| `events/epubfilefound/HandleEpubFileFound` | `found/epub.rs`, `found/cover.rs` |
| `events/comicfilefound/HandleComicFileFound`, `PdfParser` | `found/comic.rs`, `found/pdf.rs` |
| `photos/ProcessRunner` | `photo_library/process.rs` |
| `photos/ExifToolReader.read`, `PhotoPreviewService`, the keys of `PhotoProperties` | `photo_library/tools.rs` (`ExifTool`, `PhotoPreviews`, `PhotoSettings`, the seam `PhotoTools`) |
| `photos/HandlePhotoFileFound` | `photo_library/file_found.rs` |
| `photos/PhotoMaintenanceScheduler` (+ `PhotoUploadService.expireIdle`/`discard`) | `photo_library/maintenance.rs` |
| `events/detectsegments/{HandleDetectSegments, SegmentDetectionChunkProcessor, AudioPcmReader, ChromaFingerprinter, SegmentMatcher}` | `segments/{handler, chunk, pcm, fingerprint, matcher}.rs` |
| `events/subtitleextract/{HandleSubtitleExtractRequested, SubtitleExtractionProcessor, SubtitleExtractor}` | `subtitle_extract/{mod, processor, extractor}.rs` |
| `events/podcastepisodedownloadrequested/HandlePodcastEpisodeDownloadRequested` | `upkeep/podcast_download.rs` |
| `cleanup/CacheCleanupScheduler`, `CacheCleanupService` | `upkeep/cache_cleanup.rs` |
| `cleanup/ImageThumbnailCleanupScheduler`, `ImageThumbnailCleanupService` | `upkeep/thumbnails.rs` |
| `diagnostics/MissingFilesCheck` | `upkeep/missing_files.rs` |
| `upload/UploadCleanupScheduler` (+ the part of `UploadSessionService.end` it needs) | `upkeep/uploads.rs` |
| `config/DiskQueueConfig`, `DiskQueueNamingConfig` | `wiring.rs` and the `listeners` of each module |
| `ActivitySubjects` (core) | `activity.rs` |

### Consumers

Queues as Java's `@RabbitListener` + `DiskQueueNamingConfig`; "own" = one queue per own directory
plus the cache directory (`DirectoryQueueNames::queues`), "simple" = `spring.rabbitmq.listener.simple.concurrency`.

| Event | Handler | Queues | Concurrency |
|---|---|---|---|
| NEW_DIRECTORIES_SCAN_REQUEST | `scan::NewDirectoriesScanRequestedHandler` | own | simple |
| FILE_SCAN_REQUESTED | `scan::FileScanRequestedHandler` | own | simple |
| MEDIA_FILE_FOUND | `media::MediaFileFoundHandler` | own | simple |
| SUBTITLE_FILE_FOUND | `media::SubtitleFileFoundHandler` | own | simple |
| ANALYZE_DATA | `media::AnalyzeDataHandler` | own | simple |
| PRE_TRANSCODE_RECENTLY_WATCHED | `media::PreTranscodeRecentlyWatchedHandler` | own | simple |
| AUDIO_FILE_FOUND | `audio::AudioFileFoundHandler` | own | 10 |
| ALBUM_FOUND | `audio::AlbumFoundHandler` | `AlbumFound.<node>` | simple |
| PERSON_FOUND | `audio::PersonFoundHandler` | `PersonFound.<node>` | simple |
| IMAGE_FOUND | `found::ImageFoundHandler` | own | simple |
| UPDATE_IMAGES_REQUESTED | `found::UpdateImagesRequestedHandler` | own | simple |
| NFO_FILE_FOUND | `found::NfoFileFoundHandler` | own | simple |
| EPUB_FILE_FOUND | `found::EpubFileFoundHandler` | own | simple |
| COMIC_FILE_FOUND | `found::ComicFileFoundHandler` | own | simple |
| PHOTO_FILE_FOUND | `photo_library::PhotoFileFoundHandler` | own | simple |
| DETECT_SEGMENTS | `segments::DetectSegmentsHandler` | `queues_for(base, HelperJob::DetectSegments)` | `app.ister.server.segment-detect.concurrency` (1) |
| SUBTITLE_EXTRACT_REQUESTED | `subtitle_extract::SubtitleExtractRequestedHandler` | `queues_for(base, HelperJob::Subtitles)` | `app.ister.helper.concurrency` (simple) |
| PODCAST_EPISODE_DOWNLOAD_REQUESTED | `upkeep::PodcastEpisodeDownloadRequestedHandler` | `….<cache directory name>` | simple |

### Jobs

| Job | Trigger | Rust |
|---|---|---|
| cache cleanup (dry-run by default) | cron `app.ister.server.cache-cleanup.cron` (`0 30 4 * * *`) | `upkeep::cache_cleanup::CacheCleanup` |
| thumbnail cleanup | the same cron key | `upkeep::thumbnails::ThumbnailCleanup` |
| missing files check (reports only) | cron `app.ister.server.missing-files-check.cron` (`0 0 5 * * SUN`) | `upkeep::missing_files::MissingFilesCheck` |
| upload cleanup | every `app.ister.upload.cleanup-interval` (PT1H), first after 5 min | `upkeep::uploads::UploadCleanup` |
| photo maintenance (purge: the one place a photo file is deleted; idle uploads; rescan; place backfill) | every `app.ister.photos.purge-interval` (PT10M), first after 2 min | `photo_library::PhotoMaintenance` |

### Tests of this pass

Against the migrated schema (`tests/common/world.rs`: a database per test, a temp dir per test, an
in-memory bucket behind connection `fake`, a publisher that records), with the real ffmpeg/ffprobe
on files made in the test where Java mocks Jaffree.

- Scan: the row halves of `{MediaFile,Image,Nfo,Subtitle,Audio,Epub,Game,Photo}ScannerTest`
  (`tests/scan_video.rs`, `scan_audio_books.rs`, `scan_games_photos.rs`), `ScannedCacheTest`,
  `S3LibraryScannerTest`, `LibraryScannerTest`, `ScannerSimpleFileVisitorTest` (the dispatch),
  `UnfinishedAnalysisTest`, `HandleNewDirectoriesScanRequestedTest`, `FileScanRequestedHandleTest`,
  `AlbumFolderNamesIntegrationTest` (`tests/scan_orchestration.rs`, `scan_pipeline.rs`).
- `tests/contract_scan.rs` makes the tree of `contract/harness/media.py` (with that script), scans it
  into a database, lets the handlers of this crate read every file, and compares with
  `contract/golden/scan.json`; a second scan must change no row count. Not compared: a game's
  `title`/`titleId` (the worker reads them) and `launcher` (worked out by the API).
- Handlers and jobs: `HandleMediaFileFoundTest`, `MediaFileFound{CheckForStreams,CreateBackground,DetectCrop,EpisodeBoundaries,GetDuration}Test`,
  `HandleSubtitleFileFoundTest`, `SidecarSubtitleLinkerTest`, `HandleAnalyzeDataDiskTest`,
  `HandlePreTranscodeRecentlyWatchedTest` (`tests/media_*.rs`); `HandleAudioFileFoundTest`,
  `HandleAlbumFoundTest`, `HandlePersonFoundTest` (`tests/audio_*.rs`); `HandleImageFoundTest`,
  `HandleUpdateImagesRequestedTest`, `BlurHashChunkProcessorTest`, `HandleNfoFileFoundTest`,
  `HandleEpubFileFoundTest`, `HandleComicFileFoundTest`, `PdfParserTest` (`tests/found_*.rs`);
  `ProcessRunnerTest`, `PhotoPreviewServiceTest`, `HandlePhotoFileFoundTest`,
  `PhotoMaintenanceSchedulerTest` (`tests/photo_library_*.rs`); `ChromaFingerprinterTest`,
  `SegmentMatcherTest`, `AudioPcmReaderIntegrationTest`, `HandleDetectSegmentsTest`,
  `SubtitleExtractorTest`, `SubtitleExtractionProcessorTest` (`tests/segments_*.rs`,
  `subtitle_extract_*.rs`); `CacheCleanupSchedulerTest`, `CacheCleanupServiceTest`,
  `ImageThumbnailCleanup{Scheduler,Service}Test`, `MissingFilesCheckTest`,
  `UploadCleanupSchedulerTest`, `HandlePodcastEpisodeDownloadRequestedTest` (`tests/upkeep_*.rs`).
- `tests/wiring.rs`: every consumer on its queues, five jobs.
- Not ported: the `listenerThrowsOnWrongEventType` tests (that refusal is `ister-core`'s consumer,
  for every handler); the server module's `{Book,Comic,Game,Photo,S3}LibraryScanIntegrationTest`
  as such (Spring context tests; their ground is covered by the scan tests and `contract_scan`).
- exiftool and vipsthumbnail were not on the machine this was written on: the one test that runs
  them returns early without them; the row logic runs against scripted `PhotoTools`.

## Not ported yet (disk module)

- `StartupTasks`, `config/{AppIsterServerConfig, DirectoryConfigClass, LibraryConfigClass}`
- HTTP: `FileController`, `EpubResourceController`, `ComicResourceController`, `http/ByteRanges`,
  `games/GameResourceController`, `photos/{PhotoResourceController, PhotoUploadController}`,
  `upload/LibraryUploadController`, `diagnostics/{PathDiagnosticsController, PathDiagnosticsService, PathDiagnosis}`,
  `artwork/{ArtworkAdminServiceImpl, ArtworkUploadController}`
- Upload sessions: `upload/{UploadSessionService, UploadedFilePublisher, UploadException, UploadProperties}`,
  `photos/PhotoUploadService` (all but `expireIdle`/`discard`), the lookups of
  `UploadPreviewService` between `plan` and `finish`, `UploadDtos` `DirectoryOption`, `FileState`,
  `SessionResponse`, `ChunkResponse`. `UploadedFilePublisher` is also what holds `DETECT_SEGMENTS`
  back until an upload session completes and publishes the `*_FILE_FOUND` of a replaced file.
- Games: `GameSaveService`, `GameAchievementService`
- Images: `ImageScaler`, `ImageThumbnailCache`, `PdfPageCache`, `RasterImageDecoder` (its CMYK/YCCK
  raster fallback: decoding here is the `image` crate)
- `nfo/DateAdapter.marshal` (nothing writes an NFO)

There is no path parser for podcasts in Java: a podcast library has no directory (feed-based).

## Knowing deviations of the second pass

Across all handlers:

- **Order of work.** Read, then the outside process or file work with no transaction open, then one
  short transaction, commit, publish. Java often has all of it in one `@Transactional` method
  (ffprobe of the `album_artist` tag, the Steam manifest and tree sizing in the scanners, the NFO
  read, cover writes, the folder listing of album/person). A derived file can therefore be left in
  the cache when the transaction after it fails; the retry overwrites it.
- **Events after commit, always.** `Events` collects them (the domain outbox and the scoped sends in
  one list) and `Publisher::publish` sends after the commit; Java mixes transaction synchronizations
  with sends inside the transaction (IMAGE_FOUND for a cover, ANALYZE_DATA's follow-ups).
- **Rows are written only when something changed**, column by column; Hibernate merges whole
  entities (and can write stale columns back: the media file after analysis, the blur-hash sweep).
- **A message that lacks what the handler needs** (directory id, path, ids) is a permanent error;
  Java throws a NullPointerException, retries and dead-letters.
- **Config problems in a handler** (`tmp-dir`, a wrong `tmp-s3-connection`, photo keys) are logged
  by `listeners` and the handler falls back or fails its messages, because `listeners` cannot fail;
  `schedule` does fail the start. Java does not start.
- **Errors of ffprobe/ffmpeg carry no `?token=`** of the input.

Scan:

- The scan's transaction holds the advisory lock and does the final sweep; `FILE_SCAN_REQUESTED`
  is sent while walking (as Java), the local walk runs on a blocking thread and hands its entries
  over a channel, an S3 directory is walked prefix by prefix with a stack.
- `AudioScanner`/`ImageScanner` probe the `album_artist` tag of an S3 file through a presigned URL
  (Java hands ffprobe the `s3://` uri, which cannot be read).
- A single-file game's media file row is written only when game, entry flag or size changed.
- `Found::find` giving nothing where Java's `analyze` would throw on an unparsable path: nothing is written.
- `ScannedCache::remove_not_scanned` deletes the streams of a media file before the file (JPA's
  cascade; the foreign key has none), in chunks of 500.

Media (`media/`):

- A still is not announced when ffmpeg exits 0 without writing a frame (Java stores an empty jpg).
- A stream without `codec_type` becomes `UNKNOWN`, a `DURATION` tag that is no time of day is
  ignored (Java: exception, dead letter).
- ffprobe of a URL gets the reconnect options; reading the duration by decoding uses
  `-progress pipe:1` instead of Jaffree's TCP listener.
- ANALYZE_DATA takes the first NFO row per metadata row (Java throws on two).
- The activity subject comes from the media file's row, not from the ids in the message.

Audio (`audio/`):

- One ffprobe run (`-show_streams -show_format`) instead of two.
- A track left without files after a renumbering goes through `ister_domain::orphans::replace`
  (watch status, ratings, queue and playlist items move along) instead of a bare delete.
- `findAttachedTo` is ordered by directory name, so the events have a fixed order.
- The extracted cover's temp file is removed when ffmpeg or the cache write fails.

Images, NFO, epub, comics (`found/`):

- **PDF.** Page count from `lopdf`, the cover from a `pdftoppm` child process (poppler-utils; 120 s
  limit). Without `pdftoppm` there is no cover. Java renders with PDFBox. The images need
  poppler-utils for PDF covers.
- The blur-hash sweep updates `blur_hash` and the two file times only; a sweep message without a
  directory name or id is a permanent error (Java publishes the successor to a queue ending in "null").
- An NFO that names a film/show/episode in a directory without a library is a permanent error.

Photos (`photo_library/`):

- "Tool not installed" is an error kind (`ProcessError::NotStarted`), not a message prefix.
- The frame grab of a video has a 3-minute limit and runs at normal priority.
- "File gone" is a not-found from the local copy or from opening the file for hashing.
- The partner queries of a live photo are ordered by path.

Segments and subtitle extraction:

- **The season claim is a session advisory lock** (`pg_try_advisory_lock`, same key as Java's
  transaction lock, so the two conflict) on a connection of its own, because no transaction is
  open around ffmpeg. One write transaction per chunk, after all audio work; the retry of missed
  intros works on an in-memory view of the season as it will be and is committed with the chunk.
- PCM comes over `pipe:1` (Jaffree: a TCP socket).
- `iso-639-3.tab` is not shipped: only the 20 languages whose 639-2/B code differs are in a table.
- The fingerprint follows Java operation by operation; it was not compared bit for bit with the
  JVM's output (`hypot`/`sin`/`cos`/`ln` may differ in the last bit; the matcher tolerates 6 bits).

Upkeep (`upkeep/`):

- The cache is swept through `CacheStore::list` (streamed); subtitle paths and expired podcast
  downloads are selected in SQL instead of filtered in memory.
- The advisory lock of the shared-cache sweep is held by a transaction that does nothing else;
  Java runs the whole sweep, S3 calls included, inside it.
- Ending an idle upload session: the storage aborts first, with no transaction open.
- `MissingFilesCheck` reads without a read-only transaction and orders by path; `start` spawns a task.
- The clock is a parameter (`run_at(now)`).

Java behaviour kept although it looks like a bug (second pass):

- `HandleNfoFileFound` writes `sourceUri = "file://" + path` for an `s3://` path too.
- `HandleImageFound` overwrites every owner id of an existing row with the message's (also with
  null) and does not take `language` for a new row.
- A comic cover that is webp or gif is stored with content type `image/jpeg`.
- A sidecar subtitle with an unknown two-letter tag fails the MEDIA_FILE_FOUND of its video.
- `HandleAlbumFound` sends `regularFile=true` for whatever the folder lists.
- A decode that fails still stamps `segment_detector_version`.
- `UploadCleanupScheduler` does not expire idle photo uploads (the photo maintenance does).
- The missing-files check does not look at `photo_asset_entity` rows; the thumbnail sweep records
  nothing in `maintenance_run`; the enclosure download has no timeout.
- A live photo's clip is deleted through the still's directory; `findPurgeable` has no order.
- A new folder game is announced twice (`GAME_FOUND` at creation and for the "changed" tree).

## Knowing deviations of the first pass

Structure:

- **Scanners are one enum, not nine beans.** `ScannerKind` with `analyzable*` and `find`; `find`
  returns a value (`Found`) where Java calls `ScannerHelperService` and the repositories.
- **Own copies of shared things.** `types` (the enums), `path_strings`, `library_path` and
  `photos::paths` live in `core`/`database` in Java. When this crate was written `ister-storage`
  and `ister-domain` did not have them; they now have `path_strings`/`library_path` and `enums`
  of their own. This crate now depends on both and still keeps its copies (the scanners convert
  where they call `ister-domain`: `scan::persist::game_row`); they are to be folded together.
  The enums here keep the stored names (`as_str`/`FromStr`).
- **The upload preview is two steps** (`plan`, `finish`), with the database and storage lookups
  between them left to the caller. Java does all three passes in one method.
- `GameTreeLister` on S3 and the Steam install-dir check are split the same way:
  `tree_from_objects` takes the listing, `steam_manifest` leaves "does the folder exist" to the caller.
- `lang_code_to_iso3` returns `Result<Option<String>, UnknownLanguage>`: `Err` where Java's
  `Locale.getISO3Language` throws `MissingResourceException` (a 2-letter code that is no
  language, a 4–8 letter subtag), `Ok(None)` where Java returns null, `Ok(Some(""))` for what is
  no language tag. The 2-letter table is the JDK's. Grandfathered BCP 47 tags are not known.
- `nfo::parse_file` returns `io::Result<Option<T>>`: the `Err` is Java's `FileNotFoundException`.
- A null input stream (`getResourceAsStream("404")`) has no counterpart; empty input is the test.

Behaviour that differs at the edges:

- **Regexes without lookaround**: the `regex` crate has none, so the lookbehind/lookahead of
  `ComicFileNameParser` and `ArtistTagParser` are written out by hand. Java's `\d`, `\s`, `\b`
  are ASCII and so are the classes used here. `$` does not match before a final line terminator
  as Java's does (a path ending in `\n`).
- **Numbers that do not fit**: a track/disc number or Steam app id too long for the integer is
  "no number" here; Java throws `NumberFormatException` (and the scan of that file fails).
- **Unicode**: lengths and orders are in code points/bytes where Java counts UTF-16 units
  (`safe_name`'s 120, the overlong-segment check keeps Java's UTF-8 byte rule; `natural_compare`
  and sorted listings order by code point, which differs from Java only for characters outside
  the BMP). `Character.isDigit` and case-insensitive matching (`equalsIgnoreCase`,
  `CASE_INSENSITIVE` without `UNICODE_CASE`) are approximated: `ArtistTagParser`'s separator
  words match case-insensitively by Unicode rules here, by ASCII rules in Java.
- **XML**: `roxmltree` instead of JAXB/DOM. NFO: wrong root element → nothing, a repeated element
  → the last one, an unreadable number → 0, an unreadable date → none, strings untrimmed, DTD
  allowed; decoded as UTF-8 (BOM or not), UTF-16 with BOM, or a declared latin1/windows-1252 —
  other encodings the JDK knows are not read. OPF/container and ComicInfo.xml refuse a DTD, as
  Java's `disallow-doctype-decl` does.
- **Numbers in text** (`parse_double`): plain decimal/exponent notation only; Java's
  `Double.parseDouble` also takes `NaN`, `Infinity`, hex floats and a `d`/`f` suffix.
- **Zip entry names** are read as UTF-8 first (Java: UTF-8, or the flag in the entry).
- **exiftool JSON**: read with `serde_json`; where Jackson would throw on a container inside the
  `DirectoryItemSemantic` array, that item is skipped. `PhotoMetadata::default()` is Java's `EMPTY`.
- **`walk_local`**: a symlink loop is detected by canonical path of the ancestors (Java:
  `FileSystemLoopException` from file keys); either way the loop is not entered.

Java behaviour kept although it looks like a bug:

- `ImageScanner.getImageType` is case-sensitive while the grammars that accept the file are not:
  `Cover.jpg` is accepted and then dropped as `UNKNOWN` (`scanners::image_type`).
- `MusicPathObject`: a file directly in an artist folder (`Wolves (2001)/artist.jpg`,
  `artist.nfo`) gets the artist's name but year 0, so the lookup is for the person without a year.
- `PathObject`: a folder below a season (`Season 01/extras`) still parses as the season, so
  `should_descend` walks into it.
- `MediaFileScanner.analyze` returns nothing for a movie although it writes the row; `find`
  returns `Found::Movie` and leaves that return value to the persisting pass.
