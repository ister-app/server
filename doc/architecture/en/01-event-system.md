---
description: "How Ister's RabbitMQ event system works: the Handle contract, EventType versus MessageQueue, directory-scoped queues, retries and dead-lettering."
---

# Event system

Everything significant runs asynchronously through RabbitMQ. A trigger (API call, scheduler, scan)
calls `MessageSender.send()`, which routes the event to its queue; a `Handle<T>` implementation in
`disk/`, `worker/`, `search/` or `transcoder/` consumes it, does its work, and may send further
events. The [full event overview](../diagrams/event-overview.md) shows how the main triggers fan out
through the handlers.

## The `Handle<T>` contract

`Handle<T extends MessageData>` (core module) is the central interface. `handles()` returns the
`EventType` the handler owns; the default `listener()` throws an `IllegalArgumentException` for any
message whose `eventType` field does not match before dispatching to `handle()` — so after the
retries such a message ends up on the dead-letter queue. Handlers are plain Spring beans with a
`@RabbitListener` on their queue.

**No Hibernate session on listener threads.** RabbitMQ listener threads have no open session, so
lazy association navigation throws `LazyInitializationException`. Handlers must load what they need
with explicit repository queries (fetch joins or dedicated finder methods), never by walking entity
graphs.

## Two enums, do not confuse them

- **`EventType`** (`database/.../enums/EventType.java`) is the logical message type — the source of
  truth for what kinds of events exist (35 values). `Handle.handles()` returns one.
- **`MessageQueue`** (`core/.../MessageQueue.java`) holds the queue **base names**. `MessageSender`
  maps an event to its queue.

Queue names follow `app.ister.server.<Event>[.<scope>]`, where the scope is a directory name, node
name, or absent for global queues. The event part is **PascalCase** — the actual queues are named
`app.ister.server.MediaFileFound`, `app.ister.server.TranscodeRequested.<dirName>` and so on (see
`MessageQueue.java`) — worth knowing when grepping the RabbitMQ management UI. Scoping is what
routes work to the node that owns the files: each node declares and listens only on the queues for
its own directories.

## Retries and dead-lettering

Failed listeners retry with exponential backoff (`spring.rabbitmq.listener.simple.retry.*` in
`core.yaml`: 3 attempts, 2s initial interval, multiplier 2). After the final failure a
`RepublishMessageRecoverer` moves the message to the **`app.ister.server.dead-letter`** queue with
the exception preserved in the message headers (`RabbitReliabilityConfig`). Failures that would
look the same on the next attempt (a required column left null, a response the client cannot
parse, a message with the wrong event type) skip the retries and dead-letter at once
(`RabbitReliabilityConfig.isRetryable`); unique-key races between parallel handlers are still
retried, the second attempt finds the row. Two kinds of failure never reach the queue at all. A
handler that fails because the **database cannot be reached** (no connection could be opened, or
the one in use went away) is run again inside the same attempt after 10, 20, 30, 40 and 50
seconds (`HandlerPatience`, called from `Handle.listener`): a database restart or failover
outlasts the six seconds of the retries, and nothing is wrong with the event. A metadata provider that
answers that it is **too busy** (`ProviderBusyException`: a 503 or 429 of MusicBrainz, also after
three quick attempts) is waited for in the same way; when it is still busy after that, the event is
dead-lettered without further retries, so it is seen and can be replayed. A handler that can throw
it opens its transaction inside `handle`, so that no database connection is held during the wait.
An *unreachable* metadata provider or search server is not waited for: it can stay away for hours
and would hold up its queue. And a failed **periodic** event (`PRE_TRANSCODE_RECENTLY_WATCHED`) is
dropped with a warning, because its scheduler sends the next one within minutes. The recoverer
also stamps the message with an id and
a time (`x-ister-dead-letter-id`, `x-ister-dead-lettered-at`). `DeadLetterService` is the admin
side: `deadLetters` lists the queue by fetching the messages unacknowledged and rejecting them
with requeue (nothing is consumed), `replayDeadLetters(filter)` sends all or a selection back to
the original queue, `discardDeadLetters(filter)` drops a selection, and `deadLetterCount` shows
how many are waiting. A selective run receives every waiting message once and re-queues the ones
it was not asked about: the queue stays the only record, there is no table. The admin mutation
`republishEvent(eventType, ids)` (`EventRepublishService`) publishes one of the item events,
`MEDIA_FILE_FOUND` (through `MediaFileAnalysisEvents`, the builder the upload shares, which picks
the audio, epub or comic event for such a file) or `DETECT_SEGMENTS` again for existing rows; an
id without a row is reported back instead of published, because its handler could only
dead-letter. Recent failures also
feed the `RecentFailuresBuffer` for the status subscriptions ([chapter
5](05-continue-watching-and-status.md)). The Helm chart's e2e fails on any dead-lettered event,
which is why every external call must sit behind a configurable base URL.

## Queue scoping

| Scope | Events |
| --- | --- |
| **Node** `.{nodeName}` | `PERSON_FOUND`, `ALBUM_FOUND` — the node-scoped sends (`MessageSender`) that reach the **disk** handlers on the node holding the files (artist/album `.nfo` and folder-artwork re-parse); the maintenance flows dispatch them via `worker/.../FoundEventDispatcher`. The same events also have global sends for the worker's enrichment handlers (see below). |
| **Directory** `.{dirName}` | `NEW_DIRECTORIES_SCAN_REQUEST`, `FILE_SCAN_REQUESTED`, `MEDIA_FILE_FOUND`, `AUDIO_FILE_FOUND`, `EPUB_FILE_FOUND`, `COMIC_FILE_FOUND`, `PHOTO_FILE_FOUND`, `SUBTITLE_FILE_FOUND`, `IMAGE_FOUND`, `NFO_FILE_FOUND`, `UPDATE_IMAGES_REQUESTED`, `ANALYZE_DATA` (disk), `DETECT_SEGMENTS`, `SUBTITLE_EXTRACT_REQUESTED`, `PRE_TRANSCODE_RECENTLY_WATCHED`, `TRANSCODE_REQUESTED`, `TRANSCODE_PASS_REQUESTED`, and `GAME_FOUND` of a PS3 game (sent on from the global queue by a node that cannot read its files) |
| **Global** | `SHOW_FOUND`, `EPISODE_FOUND`, `MOVIE_FOUND`, `PERSON_FOUND` (worker), `ALBUM_FOUND` (worker), `BOOK_FOUND`, `COMIC_SERIES_FOUND`, `GAME_FOUND`, `PHOTO_PLACE_LOOKUP`, `PODCAST_REFRESH_REQUESTED`, `CONTINUE_WATCHING_REBUILD_REQUESTED`, `ANALYZE_DATA` (worker), `METADATA_BACKFILL_REQUESTED`, `SEARCH_INDEX_REQUESTED`, `SEARCH_REINDEX_REQUESTED` |
| **Cache directory** `.{nodeName}-cache-directory` | `PODCAST_EPISODE_DOWNLOAD_REQUESTED` exists **only** with this suffix (the download lands on that node's disk). Beyond that, nearly every directory-scoped queue also gets a cache-directory variant: `DiskQueueNamingConfig` adds one for each of its queues (`FILE_SCAN_REQUESTED`, `MEDIA_FILE_FOUND`, `AUDIO_FILE_FOUND`, `IMAGE_FOUND`, `SUBTITLE_FILE_FOUND`, `NFO_FILE_FOUND`, `EPUB_FILE_FOUND`, `COMIC_FILE_FOUND`, `UPDATE_IMAGES_REQUESTED`, `ANALYZE_DATA`, `DETECT_SEGMENTS`, `SUBTITLE_EXTRACT_REQUESTED`, `PRE_TRANSCODE_RECENTLY_WATCHED`, …), and `TranscoderQueueNamingConfig` does the same for the transcode queues — downloaded podcast episodes live in the cache directory and must flow through the same pipelines. |

`PRE_TRANSCODE_RECENTLY_WATCHED` is suffixed with the **directory name**: `PreTranscodeScheduler`
(worker) sends one event per configured directory (`WorkerDiskConfig`, reading
`app.ister.disk.directories`), and the disk module listens on the matching queues
(`DiskQueueNamingConfig.getPreTranscodeRecentlyWatchedQueues`).

**Helper-capable families.** All directory-scoped names come from one core component,
`DirectoryQueueNames`: `queues(base)` is the node's own directories plus its cache directory
(owner-only events, they need the file on local disk), and `queues(base, HelperJob)` is the same
set minus the own directories when the owner lists the job in `app.ister.helper.offload-jobs`,
plus every `app.ister.helper.disks[n]` entry configured for that job. Three families go through
the second form — `TRANSCODE` (`TRANSCODE_REQUESTED`, `TRANSCODE_PASS_REQUESTED`),
`DETECT_SEGMENTS` and `SUBTITLES` (`SUBTITLE_EXTRACT_REQUESTED`) — so a helper node consumes the
owner's queues as a competing consumer and reads the source through `MediaFileInputResolver`
(local path, or the owner's tokenized `/mediaFile/{id}/download`, which serves byte ranges). The
cache-directory queue is always consumed by its owner, offloaded or not. The deprecated
`app.ister.transcoder.disks` is mapped onto helper disks with the `TRANSCODE` job.

**Leaving an event to another node.** `app.ister.events.disabled` (a list of `EventType` names,
`APP_ISTER_EVENTS_DISABLED`) keeps the listener containers of those events from starting on this
node (`DisabledEventsConfig`, which recognises a container by the base name of its queues,
`MessageQueue.baseName`). The queues are still declared and published to, so the messages wait
for a node that does consume them. It is the general form of `offload-jobs`: any event, not only
the three helper families, and it is how a handler written in another implementation takes an
event over in a running cluster.

**The wire format is an interface.** A message is the JSON of its class in
`app.ister.core.eventdata`, with the class name in the `__TypeId__` header; `null` fields are
written, unknown fields are ignored when read. `contract/golden/wire/` holds every message as the
converter writes it and `EventWireFormatTest` (worker) fails on a difference, because a node of
an older version, or of another implementation, reads the same bytes.

## Handler reference

| Handler | Module | Receives | Sends |
| --- | --- | --- | --- |
| `HandleNewDirectoriesScanRequested` | disk | `NEW_DIRECTORIES_SCAN_REQUEST` | `FILE_SCAN_REQUESTED` |
| `FileScanRequestedHandle` | disk | `FILE_SCAN_REQUESTED` | `MEDIA_FILE_FOUND` / `AUDIO_FILE_FOUND` / `EPUB_FILE_FOUND` / `COMIC_FILE_FOUND` / `PHOTO_FILE_FOUND` / `IMAGE_FOUND` / `NFO_FILE_FOUND` / `SUBTITLE_FILE_FOUND` |
| `HandleMediaFileFound` | disk | `MEDIA_FILE_FOUND` | `IMAGE_FOUND`, `DETECT_SEGMENTS` (season-scoped, after commit; held while an upload session into the directory is active — the session end publishes it), `SUBTITLE_EXTRACT_REQUESTED` (one per embedded subtitle stream, after commit) |
| `HandleDetectSegments` | disk | `DETECT_SEGMENTS` | `DETECT_SEGMENTS` (intro/outro detection per season, processed in chunks — the handler re-queues itself for the next chunk and once more as a final sweep, because an episode analyzed while the season was locked had its own event dropped; helper-capable) |
| `HandleSubtitleExtractRequested` | disk | `SUBTITLE_EXTRACT_REQUESTED` | — (extracts one text subtitle stream to an SRT in the owner's cache directory, uploading it when run on a helper; helper-capable) |
| `HandleAudioFileFound` | disk | `AUDIO_FILE_FOUND` | `IMAGE_FOUND` (track- or chapter-bound, by library type) |
| `HandleEpubFileFound` | disk | `EPUB_FILE_FOUND` | `IMAGE_FOUND` |
| `HandleComicFileFound` | disk | `COMIC_FILE_FOUND` | `IMAGE_FOUND` (extracted cover) |
| `HandleSubtitleFileFound` | disk | `SUBTITLE_FILE_FOUND` | — |
| `HandleImageFound` | disk | `IMAGE_FOUND` | — |
| `HandleNfoFileFound` | disk | `NFO_FILE_FOUND` | — |
| `HandleUpdateImagesRequested` | disk | `UPDATE_IMAGES_REQUESTED` | `UPDATE_IMAGES_REQUESTED` (next chunk) |
| `HandleAnalyzeDataDisk` | disk | `ANALYZE_DATA` | `MEDIA_FILE_FOUND` / `AUDIO_FILE_FOUND` / `NFO_FILE_FOUND` |
| `HandlePreTranscodeRecentlyWatched` | disk | `PRE_TRANSCODE_RECENTLY_WATCHED` | `TRANSCODE_REQUESTED`, `MEDIA_FILE_FOUND` (for files without analyzed streams) |
| `HandlePersonFound` | disk | `PERSON_FOUND` (node-scoped queue) | `NFO_FILE_FOUND` |
| `HandleAlbumFound` | disk | `ALBUM_FOUND` (node-scoped queue) | `NFO_FILE_FOUND`, `FILE_SCAN_REQUESTED` (re-ingest of local album artwork such as `cover.jpg`) |
| `HandlePodcastEpisodeDownloadRequested` | disk | `PODCAST_EPISODE_DOWNLOAD_REQUESTED` | `AUDIO_FILE_FOUND` (on the cache-dir queue → ffprobe + HLS pre-generation) |
| `MetadataBackfillHandle` | worker | `METADATA_BACKFILL_REQUESTED` | `SHOW_FOUND`, `EPISODE_FOUND`, `MOVIE_FOUND`, `PERSON_FOUND`, `ALBUM_FOUND`, `AUDIO_FILE_FOUND`, `BOOK_FOUND`, `COMIC_SERIES_FOUND`, `EPUB_FILE_FOUND`, `COMIC_FILE_FOUND`, `NFO_FILE_FOUND` |
| `AnalyzeDataHandle` | worker | `ANALYZE_DATA` | cascade per entity type |
| `HandleShowFound` | worker | `SHOW_FOUND` | `IMAGE_FOUND` (+ cast credits written directly to the database) |
| `HandleEpisodeFound` | worker | `EPISODE_FOUND` | `IMAGE_FOUND` (+ cast/guest-star credits directly to the database) |
| `MovieFoundHandle` | worker | `MOVIE_FOUND` | `IMAGE_FOUND` (+ cast credits directly to the database) |
| `HandlePersonFound` | worker | `PERSON_FOUND` (global queue) | — |
| `HandleAlbumFound` | worker | `ALBUM_FOUND` (global queue) | `IMAGE_FOUND` |
| `HandleBookFound` | worker | `BOOK_FOUND` | `IMAGE_FOUND` (Open Library cover, only when none exists yet) |
| `HandleGameFound` | worker | `GAME_FOUND` | `IMAGE_FOUND` (PS3 `ICON0.PNG` cover / Steam CDN cover + background, only when none exists yet), `SEARCH_INDEX_REQUESTED` |
| `HandlePhotoFileFound` | disk | `PHOTO_FILE_FOUND` | `PHOTO_PLACE_LOOKUP` (a photo with coordinates, only with a geocoder configured) |
| `HandlePhotoPlaceLookup` | worker | `PHOTO_PLACE_LOOKUP` | — |
| `HandleComicSeriesFound` | worker | `COMIC_SERIES_FOUND` | `IMAGE_FOUND` (Wikipedia thumbnail, only when no local artwork) |
| `HandlePodcastRefreshRequested` | worker | `PODCAST_REFRESH_REQUESTED` | `IMAGE_FOUND` (feed cover), `PODCAST_EPISODE_DOWNLOAD_REQUESTED` (newest N) |
| `HandleContinueWatchingRebuildRequested` | worker | `CONTINUE_WATCHING_REBUILD_REQUESTED` | — |
| `HandleTranscodeRequested` | transcoder | `TRANSCODE_REQUESTED` | `TRANSCODE_PASS_REQUESTED` |
| `HandleTranscodePassRequested` | transcoder | `TRANSCODE_PASS_REQUESTED` | — |
| `HandleSearchIndexRequested` | search | `SEARCH_INDEX_REQUESTED` | — (upsert/delete in Typesense) |
| `HandleSearchReindexRequested` | search | `SEARCH_REINDEX_REQUESTED` | — (full rebuild + alias swap) |

**Publish after commit.** Handlers that delete or write rows and then emit an event pointing at
those rows must publish via `AfterCommitPublisher.publishAfterCommit` (core; `ServerEventService`
uses it for every `create*FoundEvent`): the consumer often runs within milliseconds and would
otherwise read pre-commit state — e.g. an album-found consumer seeing image rows that the analysis
transaction is about to delete, and skipping the cover refetch. The wrap deliberately lives at the
call sites, not inside `MessageSender`: several handlers register their own after-commit callbacks,
and a synchronization registered from within an `afterCommit` callback is never invoked, which would
silently drop messages.

`SEARCH_INDEX_REQUESTED` is emitted from many places: `ServerEventService.createXFoundEvent` (on
creation), `MetadataSave` (TMDB), the MusicBrainz and NFO handlers, audio-tag saves (including
`action=DELETE` on track dedup), and metadata deletes — see [chapter 6](06-search.md).


